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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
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

/// The spec changes counted as implemented (REQ-SDB-001): archived in `$2..$3`, with a repository change in one of `$1`. Shared by the
/// counter and by [`entities`], so the list of a number is cut by the filter that cut the number.
const SPECS_IMPLEMENTED: &str = "spec_change sc
         WHERE EXISTS (SELECT 1 FROM repository_change rc WHERE rc.spec_change_id = sc.id AND rc.repo_id = ANY($1))
           AND sc.archived_at >= $2 AND sc.archived_at < $3";

/// The merge requests counted as merged, over `$1` repositories and the period `$2..$3`.
const MERGED_MRS: &str = "merge_request mr
         WHERE mr.target_repo_id = ANY($1)
           AND mr.status = 'merged'
           AND mr.merged_at >= $2 AND mr.merged_at < $3";

/// The runs whose duration REQ-SDB-004 summarises: `completed` runs that started and finished in the period.
const COMPLETED_RUNS: &str = "r.repo_id = ANY($1)
           AND r.status = 'completed'
           AND r.started_at IS NOT NULL
           AND r.finished_at >= $2 AND r.finished_at < $3";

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

    let specs_query = format!("SELECT count(*) FROM {SPECS_IMPLEMENTED}");
    let specs_implemented: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(specs_query))
    .bind(repo_ids)
    .bind(period.from)
    .bind(period.to)
    .fetch_one(&mut *conn)
    .await
    .map_err(|e| db("implemented specs", e))?;

    let merged_query = format!("SELECT count(*) FROM {MERGED_MRS}");
    let merge_requests_merged: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(merged_query))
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
#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Serialize)]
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
    let query = format!(
        "SELECT count(*),
                percentile_cont(0.5) WITHIN GROUP (ORDER BY extract(epoch FROM (r.finished_at - r.started_at))),
                percentile_cont(0.9) WITHIN GROUP (ORDER BY extract(epoch FROM (r.finished_at - r.started_at)))
         FROM agent_run r
         WHERE {COMPLETED_RUNS}"
    );
    let (samples, median_seconds, p90_seconds): (i64, Option<f64>, Option<f64>) = sqlx::query_as(sqlx::AssertSqlSafe(query))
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
#[derive(Debug, Clone, Copy, PartialEq, Default, sqlx::FromRow, serde::Serialize)]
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

/// The runs that finished in the period in the repositories of `$1` (SDB-D10): the unit of the per-agent and per-model rows is the run,
/// not the task, because a task can have runs of several agents and models and nothing says which of them it belongs to. Every status
/// counts for the runs and their cost (SDB-D9); only the `completed` ones have a duration.
const RUNS_IN_PERIOD: &str = "r.repo_id = ANY($1)
           AND r.finished_at >= $2 AND r.finished_at < $3";

/// The columns every breakdown row carries, selected the same way for the agent rows and the model rows.
const RUN_STATS: &str = "count(*) AS runs,
                count(*) FILTER (WHERE r.status = 'completed' AND r.started_at IS NOT NULL) AS completed_runs,
                percentile_cont(0.5) WITHIN GROUP (ORDER BY extract(epoch FROM (r.finished_at - r.started_at)))
                    FILTER (WHERE r.status = 'completed' AND r.started_at IS NOT NULL) AS median_seconds,
                percentile_cont(0.9) WITHIN GROUP (ORDER BY extract(epoch FROM (r.finished_at - r.started_at)))
                    FILTER (WHERE r.status = 'completed' AND r.started_at IS NOT NULL) AS p90_seconds,
                count(*) FILTER (WHERE r.input_tokens IS NULL OR r.output_tokens IS NULL) AS runs_without_tokens,
                count(*) FILTER (WHERE r.reported_cost_micros IS NULL) AS runs_without_cost,
                COALESCE(sum(r.input_tokens) FILTER (WHERE r.input_tokens IS NOT NULL AND r.output_tokens IS NOT NULL), 0)::bigint AS input_tokens,
                COALESCE(sum(r.output_tokens) FILTER (WHERE r.input_tokens IS NOT NULL AND r.output_tokens IS NOT NULL), 0)::bigint AS output_tokens,
                COALESCE(sum(r.reported_cost_micros), 0)::bigint AS cost_micros";

/// What the runs of one agent or one model did in the period. Median and p90 are over the completed runs only and `None` without one;
/// a run that reported no usage is counted in `runs_without_*` and adds nothing to the sums, as in [`CostSummary`].
#[derive(Debug, Clone, Copy, PartialEq, Default, sqlx::FromRow, serde::Serialize)]
pub struct RunStats {
    pub runs: i64,
    pub completed_runs: i64,
    pub median_seconds: Option<f64>,
    pub p90_seconds: Option<f64>,
    pub runs_without_tokens: i64,
    pub runs_without_cost: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost_micros: i64,
}

/// One agent: a distinct `subject` of runs opened with an agent token (SDB-D4).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, serde::Serialize)]
pub struct AgentRow {
    pub subject: String,
    #[sqlx(flatten)]
    #[serde(flatten)]
    pub stats: RunStats,
}

/// One model: `provider` and `model_id`, of the runs of any token kind -- the model axis is independent of the agent axis (SDB-D4).
/// A run that named no model is the row where both are `None`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, serde::Serialize)]
pub struct ModelRow {
    pub provider: Option<String>,
    pub model_id: Option<String>,
    #[sqlx(flatten)]
    #[serde(flatten)]
    pub stats: RunStats,
}

/// The runs opened with a human token, per `harness` (SDB-D5, variant C): an external agent such as Claude Code or Codex works under
/// one, so it is not in the agent rows, and this is where its work shows.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow, serde::Serialize)]
pub struct HumanTokenRuns {
    pub harness: String,
    pub runs: i64,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Breakdown {
    /// The agent rows; their number is the number of agents of REQ-SDB-001.
    pub agents: Vec<AgentRow>,
    pub models: Vec<ModelRow>,
    pub human_token_runs: Vec<HumanTokenRuns>,
}

/// REQ-SDB-006: speed per agent and per model, as two independent sets of rows.
pub async fn breakdown(conn: &mut PgConnection, repo_ids: &[Uuid], period: Period) -> Result<Breakdown> {
    let agents_query = format!(
        "SELECT r.subject, {RUN_STATS}
         FROM agent_run r
         WHERE {RUNS_IN_PERIOD}
           AND r.token_kind = 'agent'
         GROUP BY r.subject
         ORDER BY r.subject"
    );
    let agents = sqlx::query_as::<_, AgentRow>(sqlx::AssertSqlSafe(agents_query))
        .bind(repo_ids)
        .bind(period.from)
        .bind(period.to)
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| db("agent rows", e))?;

    let models_query = format!(
        "SELECT r.provider, r.model_id, {RUN_STATS}
         FROM agent_run r
         WHERE {RUNS_IN_PERIOD}
         GROUP BY r.provider, r.model_id
         ORDER BY r.provider NULLS LAST, r.model_id NULLS LAST"
    );
    let models = sqlx::query_as::<_, ModelRow>(sqlx::AssertSqlSafe(models_query))
        .bind(repo_ids)
        .bind(period.from)
        .bind(period.to)
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| db("model rows", e))?;

    let human_query = format!(
        "SELECT r.harness, count(*) AS runs
         FROM agent_run r
         WHERE {RUNS_IN_PERIOD}
           AND r.token_kind = 'human'
         GROUP BY r.harness
         ORDER BY r.harness"
    );
    let human_token_runs = sqlx::query_as::<_, HumanTokenRuns>(sqlx::AssertSqlSafe(human_query))
        .bind(repo_ids)
        .bind(period.from)
        .bind(period.to)
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| db("human token runs", e))?;

    Ok(Breakdown { agents, models, human_token_runs })
}

/// The version of the metric definitions (REQ-SDB-008): the filters above (`DONE_TASKS`, `RUNS_IN_PERIOD`, `COMPLETED_RUNS`, `SPECS_IMPLEMENTED`,
/// `MERGED_MRS`), the leader metrics and the sample threshold. Raise it in the same change that alters any of them, so two answers with one
/// version were counted by one definition.
pub const DEFINITIONS_VERSION: u32 = 1;

/// A number of the answer that can be opened into the entities it is made of (REQ-SDB-008). Each variant names the number it lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Figure {
    /// `counters.tasks_done`, which is also the sample of `cycle_time` and `cost.tasks`.
    TasksDone,
    /// `counters.tasks_done_by_spec`.
    TasksDoneBySpec,
    /// `counters.tasks_done_outside_spec`.
    TasksDoneOutsideSpec,
    /// `counters.specs_implemented`.
    SpecsImplemented,
    /// `counters.merge_requests_merged`.
    MergeRequestsMerged,
    /// The runs of `breakdown`: the sum of `runs` of its model rows.
    Runs,
    /// `run_duration.samples`.
    RunDurationSamples,
    /// `cost.runs`: every run of the done tasks.
    CostRuns,
}

/// One thing a number is made of: a task, a spec change, a merge request or a run.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Entity {
    pub kind: &'static str,
    pub id: Uuid,
    /// `None` for a spec change, which may span repositories.
    pub repo_id: Option<Uuid>,
    pub label: String,
    /// When it counted: completion, archival, merge or the end of the run.
    pub at: DateTime<Utc>,
}

/// REQ-SDB-008: the entities behind `figure`, cut by the same filters as the number, over the same `repo_ids` and period.
pub async fn entities(conn: &mut PgConnection, repo_ids: &[Uuid], period: Period, figure: Figure) -> Result<Vec<Entity>> {
    let (kind, query) = match figure {
        Figure::TasksDone => (
            "task",
            format!("SELECT t.id, t.repo_id, t.title, t.completed_at FROM agent_task t WHERE {DONE_TASKS} ORDER BY t.completed_at, t.id"),
        ),
        Figure::TasksDoneBySpec => (
            "task",
            format!(
                "SELECT t.id, t.repo_id, t.title, t.completed_at FROM agent_task t
                 JOIN repository_change rc ON rc.id = t.repository_change_id
                 WHERE {DONE_TASKS} AND rc.kind = 'spec' ORDER BY t.completed_at, t.id"
            ),
        ),
        Figure::TasksDoneOutsideSpec => (
            "task",
            format!(
                "SELECT t.id, t.repo_id, t.title, t.completed_at FROM agent_task t
                 LEFT JOIN repository_change rc ON rc.id = t.repository_change_id
                 WHERE {DONE_TASKS} AND rc.kind IS DISTINCT FROM 'spec' ORDER BY t.completed_at, t.id"
            ),
        ),
        Figure::SpecsImplemented => (
            "spec_change",
            format!("SELECT sc.id, NULL::uuid, COALESCE(sc.title, sc.slug), sc.archived_at FROM {SPECS_IMPLEMENTED} ORDER BY sc.archived_at, sc.id"),
        ),
        Figure::MergeRequestsMerged => (
            "merge_request",
            format!("SELECT mr.id, mr.target_repo_id, mr.title, mr.merged_at FROM {MERGED_MRS} ORDER BY mr.merged_at, mr.id"),
        ),
        Figure::Runs => (
            "run",
            format!("SELECT r.id, r.repo_id, r.subject || ' / ' || r.harness, r.finished_at FROM agent_run r WHERE {RUNS_IN_PERIOD} ORDER BY r.finished_at, r.id"),
        ),
        Figure::RunDurationSamples => (
            "run",
            format!("SELECT r.id, r.repo_id, r.subject || ' / ' || r.harness, r.finished_at FROM agent_run r WHERE {COMPLETED_RUNS} ORDER BY r.finished_at, r.id"),
        ),
        Figure::CostRuns => (
            "run",
            format!(
                "SELECT r.id, r.repo_id, r.subject || ' / ' || r.harness, COALESCE(r.finished_at, r.created_at)
                 FROM agent_task t JOIN agent_run r ON r.agent_task_id = t.id
                 WHERE {DONE_TASKS} ORDER BY 4, r.id"
            ),
        ),
    };
    let rows: Vec<(Uuid, Option<Uuid>, String, DateTime<Utc>)> = sqlx::query_as(sqlx::AssertSqlSafe(query))
        .bind(repo_ids)
        .bind(period.from)
        .bind(period.to)
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| db("the entities of a figure", e))?;
    Ok(rows.into_iter().map(|(id, repo_id, label, at)| Entity { kind, id, repo_id, label, at }).collect())
}

/// The repositories of the subtree of `org_id`: the node itself and every descendant (SDB-D3). A repository belongs to exactly one node
/// (`repository.org_id`), so no repository is listed twice. Archived repositories are listed: the work done in them in the period was
/// real (SDB-D11). Which of them a caller may read is decided by the caller (REQ-SDB-002).
pub async fn repositories_in_subtree(conn: &mut PgConnection, org_id: Uuid) -> Result<Vec<Uuid>> {
    let rows: Vec<(Uuid,)> = sqlx::query_as(
        "SELECT r.id
         FROM repository r
         JOIN organization o ON o.id = r.org_id
         WHERE o.path <@ (SELECT path FROM organization WHERE id = $1)
         ORDER BY r.id",
    )
    .bind(org_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(|e| db("repositories of the subtree", e))?;
    Ok(rows.into_iter().map(|(id,)| id).collect())
}

/// The repositories that lie in no node of the tree (`repository.org_id IS NULL`, migration 0002): in no node's sums (SDB-D8).
pub async fn repositories_without_org(conn: &mut PgConnection) -> Result<Vec<Uuid>> {
    let rows: Vec<(Uuid,)> = sqlx::query_as("SELECT id FROM repository WHERE org_id IS NULL ORDER BY id")
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| db("repositories without an organization", e))?;
    Ok(rows.into_iter().map(|(id,)| id).collect())
}

/// REQ-SDB-001 / SDB-D1: throughput is the counters over the length of the period. `None` for a period of no length, never infinity.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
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

/// SDB-D6: a node may lead a metric only with at least this many done tasks in the period.
pub const LEADER_MIN_TASKS: i64 = 5;

/// The child nodes of `org_id`, for the comparison of siblings (SDB-D3). The synthetic per-repository nodes that repository-scoped role
/// bindings hang under an organization (`organization.repo_id`, migration 0039) are not nodes of the tree and are left out.
pub async fn child_nodes(conn: &mut PgConnection, org_id: Uuid) -> Result<Vec<(Uuid, String)>> {
    sqlx::query_as("SELECT id, name FROM organization WHERE parent_id = $1 AND repo_id IS NULL ORDER BY name, id")
        .bind(org_id)
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| db("child nodes", e))
}

/// The metrics a leader is named for, each on its own (SDB-D6): there is no summed rating, because one needs weights nobody has accepted.
/// The number of agents and the throughput are not here: the first measures size, not performance, and the second is `tasks_done` over
/// the same period for every node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Metric {
    TasksDone,
    MergeRequestsMerged,
    SpecsImplemented,
    CycleTimeMedian,
    RunDurationMedian,
    CostPerTaskMedian,
}

impl Metric {
    pub const ALL: [Metric; 6] = [
        Metric::TasksDone,
        Metric::MergeRequestsMerged,
        Metric::SpecsImplemented,
        Metric::CycleTimeMedian,
        Metric::RunDurationMedian,
        Metric::CostPerTaskMedian,
    ];

    /// Counts are better higher; times and cost are better lower.
    pub fn lower_is_better(self) -> bool {
        matches!(self, Metric::CycleTimeMedian | Metric::RunDurationMedian | Metric::CostPerTaskMedian)
    }
}

/// One node's value of every metric. A time or cost is `None` where there is no sample: such a node does not compete for that metric,
/// it is never read as zero (which would make it the fastest).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NodeValues {
    pub node: Uuid,
    pub tasks_done: i64,
    pub merge_requests_merged: i64,
    pub specs_implemented: i64,
    pub cycle_time_median: Option<f64>,
    pub run_duration_median: Option<f64>,
    pub cost_per_task_median: Option<f64>,
}

impl NodeValues {
    fn value(&self, metric: Metric) -> Option<f64> {
        match metric {
            Metric::TasksDone => Some(self.tasks_done as f64),
            Metric::MergeRequestsMerged => Some(self.merge_requests_merged as f64),
            Metric::SpecsImplemented => Some(self.specs_implemented as f64),
            Metric::CycleTimeMedian => self.cycle_time_median,
            Metric::RunDurationMedian => self.run_duration_median,
            Metric::CostPerTaskMedian => self.cost_per_task_median,
        }
    }

    /// Whether the node has the sample to be named a leader at all (SDB-D6): the same for every metric.
    pub fn may_lead(&self, min_tasks: i64) -> bool {
        self.tasks_done >= min_tasks
    }
}

/// The leader of one metric among the siblings. More than one node when they tie on the best value; none when no node may lead or has a value.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct MetricLeader {
    pub metric: Metric,
    pub lower_is_better: bool,
    pub value: Option<f64>,
    pub leaders: Vec<Uuid>,
}

/// REQ-SDB-007 / SDB-D6: a leader per metric among the nodes with at least `min_tasks` done tasks and a value of that metric.
pub fn leaders(nodes: &[NodeValues], min_tasks: i64) -> Vec<MetricLeader> {
    Metric::ALL
        .iter()
        .map(|&metric| {
            let lower_is_better = metric.lower_is_better();
            let contenders: Vec<(Uuid, f64)> = nodes
                .iter()
                .filter(|n| n.may_lead(min_tasks))
                .filter_map(|n| n.value(metric).map(|v| (n.node, v)))
                .collect();
            let best = contenders.iter().map(|&(_, v)| v).reduce(|a, b| if lower_is_better { a.min(b) } else { a.max(b) });
            let leaders = best.map(|best| contenders.iter().filter(|&&(_, v)| v == best).map(|&(n, _)| n).collect()).unwrap_or_default();
            MetricLeader { metric, lower_is_better, value: best, leaders }
        })
        .collect()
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
            sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, line_id, slug, created_from_sha, archived_at) VALUES ($1, $2, $2, $3, $4, 'sha', $5)")
                .bind(id).bind(Uuid::new_v4()).bind(Uuid::new_v4()).bind(id.to_string()).bind(when)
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

    /// REQ-SDB-006 / SDB-D4, D5, D10. Two agents share one model and one agent works with two: the agent rows and the model rows are two
    /// sets that do not follow each other, and one agent working through two harnesses is still one row. Runs under a human token stay out of the agent rows, are in the model rows, and show up as
    /// their own row per harness.
    #[tokio::test]
    async fn breakdown_has_a_row_per_agent_and_a_row_per_model_and_keeps_human_token_runs_out_of_the_agents() {
        let pool = test_support::ephemeral_db_pool().await;
        let mut conn = pool.acquire().await.unwrap();
        let schema = format!("sdb_1_3_{}", Uuid::new_v4().simple());
        for statement in [
            format!("CREATE SCHEMA {schema}"),
            format!("CREATE TABLE {schema}.agent_run (LIKE public.agent_run INCLUDING DEFAULTS)"),
            format!("SET search_path TO {schema}, public"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement)).execute(&mut *conn).await.unwrap();
        }

        let (repo_a, repo_b) = (Uuid::new_v4(), Uuid::new_v4());
        let before = at(1) - chrono::Duration::days(40);
        // (repo, subject, token kind, harness, provider, model, status, run seconds, finished, input, output, cost)
        #[allow(clippy::type_complexity)]
        let runs: Vec<(Uuid, &str, &str, &str, Option<&str>, Option<&str>, &str, i64, Option<DateTime<Utc>>, Option<i64>, Option<i64>, Option<i64>)> = vec![
            (repo_a, "agent-a", "agent", "h", Some("anthropic"), Some("m1"), "completed", 60, Some(at(3)), Some(100), Some(50), Some(10)),
            (repo_a, "agent-a", "agent", "h", Some("anthropic"), Some("m1"), "completed", 180, Some(at(3)), Some(200), Some(100), Some(20)),
            (repo_a, "agent-a", "agent", "h2", Some("anthropic"), Some("m1"), "failed", 30, Some(at(3)), Some(10), Some(5), Some(5)),
            (repo_a, "agent-b", "agent", "h", Some("anthropic"), Some("m1"), "completed", 120, Some(at(3)), None, None, None),
            (repo_a, "agent-b", "agent", "h", Some("anthropic"), Some("m2"), "completed", 6000, Some(at(3)), Some(1), Some(1), Some(7)),
            (repo_a, "person", "human", "claude", Some("anthropic"), Some("m2"), "completed", 90, Some(at(3)), None, None, None),
            (repo_a, "person", "human", "codex", None, None, "failed", 30, Some(at(3)), None, None, None),
            (repo_b, "agent-a", "agent", "h", Some("anthropic"), Some("m1"), "completed", 10, Some(at(3)), None, None, None),   // another repository
            (repo_a, "agent-a", "agent", "h", Some("anthropic"), Some("m1"), "completed", 10, Some(before), None, None, None), // finished before the period
            (repo_a, "agent-a", "agent", "h", Some("anthropic"), Some("m1"), "running", 10, None, None, None, None),           // not finished
        ];
        for (repo, subject, kind, harness, provider, model, status, seconds, finished, input, output, cost) in runs {
            let started = finished.map(|f| f - chrono::Duration::seconds(seconds));
            sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness, provider, model_id, status, started_at, finished_at, input_tokens, output_tokens, reported_cost_micros) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)")
                .bind(Uuid::new_v4()).bind(repo).bind(subject).bind(kind).bind(harness).bind(provider).bind(model).bind(status).bind(started).bind(finished).bind(input).bind(output).bind(cost)
                .execute(&mut *conn).await.unwrap();
        }

        let period = Period { from: Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap(), to: Utc.with_ymd_and_hms(2026, 11, 1, 0, 0, 0).unwrap() };
        let rows = breakdown(&mut conn, &[repo_a], period).await;
        sqlx::query("SET search_path TO public").execute(&mut *conn).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE"))).execute(&mut *conn).await.unwrap();
        let rows = rows.unwrap();

        // agent-a: 60s and 180s completed, one failed run that still costs; agent-b: 120s and 6000s, one run reported no usage.
        assert_eq!(rows.agents.iter().map(|a| a.subject.as_str()).collect::<Vec<_>>(), ["agent-a", "agent-b"], "the human token is not an agent");
        let (a, b) = (rows.agents[0].stats, rows.agents[1].stats);
        assert_eq!((a.runs, a.completed_runs, a.median_seconds), (3, 2, Some(120.0)));
        close(a.p90_seconds, 60.0 + 0.9 * 120.0);
        assert_eq!((a.runs_without_tokens, a.runs_without_cost, a.input_tokens, a.output_tokens, a.cost_micros), (0, 0, 310, 155, 35));
        assert_eq!((b.runs, b.completed_runs, b.median_seconds), (2, 2, Some(3060.0)));
        close(b.p90_seconds, 120.0 + 0.9 * 5880.0);
        assert_eq!((b.runs_without_tokens, b.runs_without_cost, b.input_tokens, b.output_tokens, b.cost_micros), (1, 1, 1, 1, 7));

        // Three models: m1 has the runs of both agents, m2 one agent's and the person's, and the run that named none is its own row.
        let key = |m: &ModelRow| (m.provider.clone(), m.model_id.clone());
        assert_eq!(
            rows.models.iter().map(key).collect::<Vec<_>>(),
            [(Some("anthropic".to_owned()), Some("m1".to_owned())), (Some("anthropic".to_owned()), Some("m2".to_owned())), (None, None)]
        );
        let (m1, m2, none) = (rows.models[0].stats, rows.models[1].stats, rows.models[2].stats);
        assert_eq!((m1.runs, m1.completed_runs, m1.median_seconds), (4, 3, Some(120.0)));
        close(m1.p90_seconds, 120.0 + 0.8 * 60.0);
        assert_eq!((m1.runs_without_tokens, m1.runs_without_cost, m1.cost_micros), (1, 1, 35));
        assert_eq!((m2.runs, m2.completed_runs, m2.median_seconds), (2, 2, Some(3045.0)));
        close(m2.p90_seconds, 90.0 + 0.9 * 5910.0);
        assert_eq!((m2.runs_without_tokens, m2.runs_without_cost, m2.input_tokens, m2.cost_micros), (1, 1, 1, 7));
        assert_eq!((none.runs, none.completed_runs, none.median_seconds, none.p90_seconds), (1, 0, None, None));

        // The person's runs, per harness.
        assert_eq!(rows.human_token_runs, [HumanTokenRuns { harness: "claude".into(), runs: 1 }, HumanTokenRuns { harness: "codex".into(), runs: 1 }]);
    }

    #[test]
    fn throughput_is_the_count_over_the_days_of_the_period_and_absent_for_a_period_of_no_length() {
        let period = Period { from: Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap(), to: Utc.with_ymd_and_hms(2026, 11, 1, 0, 0, 0).unwrap() };
        let counters = PeriodCounters { tasks_done: 62, merge_requests_merged: 31, ..PeriodCounters::default() };
        assert_eq!(throughput(&counters, period), Some(Throughput { tasks_done_per_day: 2.0, merge_requests_merged_per_day: 1.0 }));
        assert_eq!(throughput(&counters, Period { from: period.from, to: period.from }), None);
    }

    fn node(n: u128, tasks: i64, mrs: i64, cycle: Option<f64>) -> NodeValues {
        NodeValues {
            node: Uuid::from_u128(n),
            tasks_done: tasks,
            merge_requests_merged: mrs,
            specs_implemented: 0,
            cycle_time_median: cycle,
            run_duration_median: None,
            cost_per_task_median: None,
        }
    }

    fn leader(result: &[MetricLeader], metric: Metric) -> (Option<f64>, Vec<u128>) {
        let found = result.iter().find(|l| l.metric == metric).unwrap();
        (found.value, found.leaders.iter().map(Uuid::as_u128).collect())
    }

    /// REQ-SDB-007 / SDB-D6: a count is led by the highest, a time by the lowest, and a node under the threshold leads nothing even when it has the
    /// best value -- here the fastest node did only four tasks.
    #[test]
    fn the_leader_of_a_metric_is_the_best_node_with_enough_done_tasks() {
        let nodes = [node(1, 5, 1, Some(7200.0)), node(2, 9, 3, Some(3600.0)), node(3, 4, 99, Some(60.0))];

        let result = leaders(&nodes, LEADER_MIN_TASKS);

        assert_eq!(leader(&result, Metric::TasksDone), (Some(9.0), vec![2]), "the most tasks");
        assert_eq!(leader(&result, Metric::MergeRequestsMerged), (Some(3.0), vec![2]), "node 3 merged 99 but did four tasks");
        assert_eq!(leader(&result, Metric::CycleTimeMedian), (Some(3600.0), vec![2]), "the lowest time, not node 3's 60 s");
        assert!(result.iter().find(|l| l.metric == Metric::CycleTimeMedian).unwrap().lower_is_better);
        assert!(!result.iter().find(|l| l.metric == Metric::TasksDone).unwrap().lower_is_better);
    }

    /// The threshold is "at least five": a node with exactly five may lead, a node with four may not.
    #[test]
    fn exactly_the_threshold_may_lead_and_one_task_less_may_not() {
        let at = leaders(&[node(1, 5, 0, None), node(2, 1, 0, None)], 5);
        let under = leaders(&[node(1, 4, 0, None), node(2, 1, 0, None)], 5);

        assert_eq!(leader(&at, Metric::TasksDone), (Some(5.0), vec![1]));
        assert_eq!(leader(&under, Metric::TasksDone), (None, vec![]), "nobody has the sample, so nobody is named");
    }

    /// A node with no sample of a time metric does not compete for it: it is not the fastest for having no time. A tie names every tied node.
    #[test]
    fn a_node_without_a_value_does_not_compete_and_a_tie_names_every_tied_node() {
        let nodes = [node(1, 6, 2, None), node(2, 6, 2, Some(100.0)), node(3, 6, 2, Some(100.0)), node(4, 6, 1, Some(500.0))];

        let result = leaders(&nodes, LEADER_MIN_TASKS);

        assert_eq!(leader(&result, Metric::CycleTimeMedian), (Some(100.0), vec![2, 3]), "node 1 has no cycle time and is not the fastest");
        assert_eq!(leader(&result, Metric::MergeRequestsMerged), (Some(2.0), vec![1, 2, 3]));
        assert_eq!(leader(&result, Metric::RunDurationMedian), (None, vec![]), "no node has a run duration");
    }
}
