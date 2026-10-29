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

pub async fn period_counters(conn: &mut PgConnection, repo_ids: &[Uuid], period: Period) -> Result<PeriodCounters> {
    let (tasks_done, tasks_done_by_spec, tasks_done_outside_spec): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*),
                count(*) FILTER (WHERE rc.kind = 'spec'),
                count(*) FILTER (WHERE rc.kind IS DISTINCT FROM 'spec')
         FROM agent_task t
         LEFT JOIN repository_change rc ON rc.id = t.repository_change_id
         WHERE t.repo_id = ANY($1)
           AND t.status = 'done'
           AND t.claimed_at IS NOT NULL
           AND t.completed_at >= $2 AND t.completed_at < $3",
    )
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
}
