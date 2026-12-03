//! `stats-dashboard` (REQ-SDB-001, REQ-SDB-002): one read of the statistics of a period for a node of the organization tree
//! (with its subtree) or for one repository.
//!
//! | route | requires |
//! |---|---|
//! | `GET /stats?org_id=&from=&to=` | `read` on the node |
//! | `GET /stats?repo_id=&from=&to=` | `read` on the repository |
//! | `GET /stats/compare?org_id=&from=&to=` | `read` on the node; the children it may not read are left out and counted |
//! | `GET /stats/entities?org_id\|repo_id&from&to&figure=` | as `GET /stats`; lists what one number of it is made of |
//!
//! The numbers come from `metadata::stats`, which counts exactly the repositories it is given. This module decides which ones: the
//! repositories of the scope that the caller may read, and only those. The ones the caller may not read are not counted, and the answer
//! says how many they were, so a total is never taken for the whole subtree when it is not (SDB-D3).

// The query helpers return `Response` as their error, the same ready-to-send
// error value the handlers use.
#![allow(clippy::result_large_err)]

use crate::authn;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::{DateTime, Utc};
use common::{Error, OrgId, RepoId};
use metadata::stats::{self, Breakdown, CostSummary, DurationSummary, Entity, Figure, MetricLeader, NodeValues, Period, PeriodCounters, Throughput};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

// The handlers parse their own query from an infallible map: extracting
// `Query<StatsQuery>` as an argument would answer 400 before the auth boundary
// ever runs, and `every_gated_route_rejects_an_unauthenticated_request`
// requires 401 first.

fn query_error(message: String) -> Response {
    error_response(Error::InvalidInput(message))
}

fn query_timestamp(params: &std::collections::HashMap<String, String>, key: &str) -> Result<DateTime<Utc>, Response> {
    let value = params.get(key).ok_or_else(|| query_error(format!("`{key}` is required")))?;
    DateTime::parse_from_rfc3339(value)
        .map(|value| value.with_timezone(&Utc))
        .map_err(|_| query_error(format!("`{key}` must be an ISO-8601 timestamp")))
}

fn query_uuid(params: &std::collections::HashMap<String, String>, key: &str) -> Result<Option<Uuid>, Response> {
    match params.get(key) {
        None => Ok(None),
        Some(value) => Uuid::parse_str(value).map(Some).map_err(|_| query_error(format!("`{key}` must be a UUID"))),
    }
}

fn stats_query(params: &std::collections::HashMap<String, String>) -> Result<StatsQuery, Response> {
    Ok(StatsQuery {
        org_id: query_uuid(params, "org_id")?,
        repo_id: query_uuid(params, "repo_id")?,
        from: query_timestamp(params, "from")?,
        to: query_timestamp(params, "to")?,
    })
}

fn compare_query(params: &std::collections::HashMap<String, String>) -> Result<CompareQuery, Response> {
    Ok(CompareQuery {
        org_id: query_uuid(params, "org_id")?.ok_or_else(|| query_error("`org_id` is required".to_owned()))?,
        from: query_timestamp(params, "from")?,
        to: query_timestamp(params, "to")?,
    })
}

fn entities_query(params: &std::collections::HashMap<String, String>) -> Result<EntitiesQuery, Response> {
    let figure = params.get("figure").ok_or_else(|| query_error("`figure` is required".to_owned()))?;
    let figure: Figure = serde_json::from_value(serde_json::Value::String(figure.clone()))
        .map_err(|_| query_error("`figure` is not a known figure".to_owned()))?;
    Ok(EntitiesQuery {
        org_id: query_uuid(params, "org_id")?,
        repo_id: query_uuid(params, "repo_id")?,
        from: query_timestamp(params, "from")?,
        to: query_timestamp(params, "to")?,
        figure,
    })
}

#[derive(Debug, Deserialize)]
pub struct StatsQuery {
    pub org_id: Option<Uuid>,
    pub repo_id: Option<Uuid>,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct StatsResponse {
    /// The version of the metric definitions the numbers were counted by (REQ-SDB-008).
    pub definitions_version: u32,
    pub scope: Scope,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    /// The repositories whose facts are in the numbers below.
    pub repositories_counted: usize,
    /// The repositories of the scope the caller may not read: not in the numbers (REQ-SDB-002).
    pub repositories_skipped: usize,
    /// For a node: the repositories the caller may read that lie in no node of the tree and so are in no node's sums (SDB-D8).
    /// `None` for a repository, which is answered whether or not it has an organization.
    pub repositories_outside_tree: Option<usize>,
    pub counters: PeriodCounters,
    /// The number of agents: the agent rows of `breakdown` (REQ-SDB-001, SDB-D4).
    pub agents: usize,
    pub cycle_time: DurationSummary,
    pub run_duration: DurationSummary,
    pub cost: CostSummary,
    pub throughput: Option<Throughput>,
    pub breakdown: Breakdown,
}

#[derive(Debug, Serialize)]
pub struct Scope {
    pub kind: &'static str,
    pub id: Uuid,
}

fn error_response(e: Error) -> Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "statistics request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

/// The ones of `ids` that `claims` may read.
async fn readable(state: &AppState, claims: &auth::Claims, ids: Vec<Uuid>) -> Vec<Uuid> {
    let mut kept = Vec::with_capacity(ids.len());
    for id in ids {
        if state.authorizer.enforce(claims, Resource::Repository(RepoId::new(id)), Action::Read).await.is_ok() {
            kept.push(id);
        }
    }
    kept
}

/// The scope, the check that the caller may read it at all, and the repositories in it, plus for a node the number of readable
/// repositories that lie in no node. Shared by every route that answers for a scope, so they all cut the scope the same way.
async fn resolve_scope(
    state: &AppState,
    claims: &auth::Claims,
    conn: &mut sqlx::PgConnection,
    org_id: Option<Uuid>,
    repo_id: Option<Uuid>,
) -> Result<(Scope, Vec<Uuid>, Option<usize>), Box<Response>> {
    match (org_id, repo_id) {
        (Some(org_id), None) => {
            if let Err(e) = state.authorizer.enforce(claims, Resource::Organization(OrgId::new(org_id)), Action::Read).await {
                return Err(Box::new(authn::forbidden(e)));
            }
            let in_scope = stats::repositories_in_subtree(conn, org_id).await.map_err(|e| Box::new(error_response(e)))?;
            let without_org = stats::repositories_without_org(conn).await.map_err(|e| Box::new(error_response(e)))?;
            Ok((Scope { kind: "organization", id: org_id }, in_scope, Some(readable(state, claims, without_org).await.len())))
        }
        (None, Some(repo_id)) => {
            if let Err(e) = state.authorizer.enforce(claims, Resource::Repository(RepoId::new(repo_id)), Action::Read).await {
                return Err(Box::new(authn::forbidden(e)));
            }
            Ok((Scope { kind: "repository", id: repo_id }, vec![repo_id], None))
        }
        _ => Err(Box::new(error_response(Error::InvalidInput("give exactly one of `org_id` and `repo_id`".to_owned())))),
    }
}

pub async fn get_stats(State(state): State<AppState>, headers: HeaderMap, Query(params): Query<std::collections::HashMap<String, String>>) -> Response {
    // The auth boundary runs before query parsing: an unauthenticated caller
    // gets 401, never a 400 that describes the expected parameters.
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let query = match stats_query(&params) {
        Ok(query) => query,
        Err(response) => return response,
    };
    if query.from >= query.to {
        return error_response(Error::InvalidInput("`from` must be before `to`".to_owned()));
    }
    let period = Period { from: query.from, to: query.to };

    let mut conn = match state.db_pool.acquire().await {
        Ok(conn) => conn,
        Err(e) => return error_response(Error::Other(format!("failed to acquire a connection: {e}"))),
    };

    let (scope, in_scope, outside_tree) = match resolve_scope(&state, &claims, &mut conn, query.org_id, query.repo_id).await {
        Ok(resolved) => resolved,
        Err(response) => return *response,
    };

    let total = in_scope.len();
    let repo_ids = readable(&state, &claims, in_scope).await;

    let answer = async {
        let counters = stats::period_counters(&mut conn, &repo_ids, period).await?;
        let cycle_time = stats::cycle_time(&mut conn, &repo_ids, period).await?;
        let run_duration = stats::run_duration(&mut conn, &repo_ids, period).await?;
        let cost = stats::cost_per_task(&mut conn, &repo_ids, period).await?;
        let breakdown = stats::breakdown(&mut conn, &repo_ids, period).await?;
        Ok::<_, Error>((counters, cycle_time, run_duration, cost, breakdown))
    }
    .await;
    let (counters, cycle_time, run_duration, cost, breakdown) = match answer {
        Ok(answer) => answer,
        Err(e) => return error_response(e),
    };

    Json(StatsResponse {
        definitions_version: stats::DEFINITIONS_VERSION,
        scope,
        from: query.from,
        to: query.to,
        repositories_counted: repo_ids.len(),
        repositories_skipped: total - repo_ids.len(),
        repositories_outside_tree: outside_tree,
        throughput: stats::throughput(&counters, period),
        counters,
        agents: breakdown.agents.len(),
        cycle_time,
        run_duration,
        cost,
        breakdown,
    })
    .into_response()
}

/// Why a node is shown in the comparison without the right to lead (REQ-SDB-007).
const BELOW_SAMPLE_THRESHOLD: &str = "fewer done tasks in the period than the sample threshold";

#[derive(Debug, Serialize)]
pub struct Leadership {
    pub may_lead: bool,
    /// Set when `may_lead` is false.
    pub reason: Option<&'static str>,
}

#[derive(Debug, Serialize)]
pub struct NodeStats {
    pub org_id: Uuid,
    pub name: String,
    pub repositories_counted: usize,
    pub repositories_skipped: usize,
    pub counters: PeriodCounters,
    pub cycle_time: DurationSummary,
    pub run_duration: DurationSummary,
    pub cost: CostSummary,
    pub leadership: Leadership,
}

#[derive(Debug, Serialize)]
pub struct CompareResponse {
    pub definitions_version: u32,
    pub parent: Uuid,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    /// The done tasks a node needs in the period to be named a leader (SDB-D6).
    pub sample_threshold: i64,
    pub nodes: Vec<NodeStats>,
    /// The children of the parent the caller may not read: not in `nodes` (REQ-SDB-002).
    pub nodes_skipped: usize,
    /// One entry per metric, each on its own; there is no summed rating (SDB-D6).
    pub leaders: Vec<MetricLeader>,
}

#[derive(Debug, Deserialize)]
pub struct CompareQuery {
    pub org_id: Uuid,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
}

/// REQ-SDB-007: the children of one node side by side, each with the numbers of its own subtree, and a leader per metric among those
/// with enough done tasks. Each child is counted over the repositories of its subtree the caller may read, like `get_stats` does.
pub async fn compare_children(State(state): State<AppState>, headers: HeaderMap, Query(params): Query<std::collections::HashMap<String, String>>) -> Response {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let query = match compare_query(&params) {
        Ok(query) => query,
        Err(response) => return response,
    };
    if query.from >= query.to {
        return error_response(Error::InvalidInput("`from` must be before `to`".to_owned()));
    }
    let period = Period { from: query.from, to: query.to };
    if let Err(e) = state.authorizer.enforce(&claims, Resource::Organization(OrgId::new(query.org_id)), Action::Read).await {
        return authn::forbidden(e);
    }
    let mut conn = match state.db_pool.acquire().await {
        Ok(conn) => conn,
        Err(e) => return error_response(Error::Other(format!("failed to acquire a connection: {e}"))),
    };
    let children = match stats::child_nodes(&mut conn, query.org_id).await {
        Ok(children) => children,
        Err(e) => return error_response(e),
    };

    let mut nodes = Vec::with_capacity(children.len());
    let mut nodes_skipped = 0;
    for (org_id, name) in children {
        if state.authorizer.enforce(&claims, Resource::Organization(OrgId::new(org_id)), Action::Read).await.is_err() {
            nodes_skipped += 1;
            continue;
        }
        let in_scope = match stats::repositories_in_subtree(&mut conn, org_id).await {
            Ok(ids) => ids,
            Err(e) => return error_response(e),
        };
        let total = in_scope.len();
        let repo_ids = readable(&state, &claims, in_scope).await;
        let numbers = async {
            let counters = stats::period_counters(&mut conn, &repo_ids, period).await?;
            let cycle_time = stats::cycle_time(&mut conn, &repo_ids, period).await?;
            let run_duration = stats::run_duration(&mut conn, &repo_ids, period).await?;
            let cost = stats::cost_per_task(&mut conn, &repo_ids, period).await?;
            Ok::<_, Error>((counters, cycle_time, run_duration, cost))
        }
        .await;
        let (counters, cycle_time, run_duration, cost) = match numbers {
            Ok(numbers) => numbers,
            Err(e) => return error_response(e),
        };
        nodes.push(NodeStats {
            org_id,
            name,
            repositories_counted: repo_ids.len(),
            repositories_skipped: total - repo_ids.len(),
            counters,
            cycle_time,
            run_duration,
            cost,
            leadership: Leadership { may_lead: false, reason: Some(BELOW_SAMPLE_THRESHOLD) },
        });
    }

    let values: Vec<NodeValues> = nodes
        .iter()
        .map(|n| NodeValues {
            node: n.org_id,
            tasks_done: n.counters.tasks_done,
            merge_requests_merged: n.counters.merge_requests_merged,
            specs_implemented: n.counters.specs_implemented,
            cycle_time_median: n.cycle_time.median_seconds,
            run_duration_median: n.run_duration.median_seconds,
            cost_per_task_median: n.cost.cost_per_task_median_micros,
        })
        .collect();
    for (node, value) in nodes.iter_mut().zip(&values) {
        if value.may_lead(stats::LEADER_MIN_TASKS) {
            node.leadership = Leadership { may_lead: true, reason: None };
        }
    }

    Json(CompareResponse {
        definitions_version: stats::DEFINITIONS_VERSION,
        parent: query.org_id,
        from: query.from,
        to: query.to,
        sample_threshold: stats::LEADER_MIN_TASKS,
        leaders: stats::leaders(&values, stats::LEADER_MIN_TASKS),
        nodes,
        nodes_skipped,
    })
    .into_response()
}

#[derive(Debug, Deserialize)]
pub struct EntitiesQuery {
    pub org_id: Option<Uuid>,
    pub repo_id: Option<Uuid>,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub figure: Figure,
}

#[derive(Debug, Serialize)]
pub struct EntitiesResponse {
    pub definitions_version: u32,
    pub scope: Scope,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub figure: Figure,
    /// Equals the length of `entities`, and the number of the figure in `GET /stats` for the same scope and period.
    pub count: usize,
    pub entities: Vec<Entity>,
}

/// REQ-SDB-008: the entities one number of `GET /stats` is made of. The scope is cut as `get_stats` cuts it (the readable repositories of
/// the node or the repository), so the list has exactly as many entries as the number, never entities of a repository the number leaves out.
pub async fn get_entities(State(state): State<AppState>, headers: HeaderMap, Query(params): Query<std::collections::HashMap<String, String>>) -> Response {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let query = match entities_query(&params) {
        Ok(query) => query,
        Err(response) => return response,
    };
    if query.from >= query.to {
        return error_response(Error::InvalidInput("`from` must be before `to`".to_owned()));
    }
    let period = Period { from: query.from, to: query.to };
    let mut conn = match state.db_pool.acquire().await {
        Ok(conn) => conn,
        Err(e) => return error_response(Error::Other(format!("failed to acquire a connection: {e}"))),
    };
    let (scope, in_scope, _) = match resolve_scope(&state, &claims, &mut conn, query.org_id, query.repo_id).await {
        Ok(resolved) => resolved,
        Err(response) => return *response,
    };
    let repo_ids = readable(&state, &claims, in_scope).await;
    let entities = match stats::entities(&mut conn, &repo_ids, period, query.figure).await {
        Ok(entities) => entities,
        Err(e) => return error_response(e),
    };
    Json(EntitiesResponse {
        definitions_version: stats::DEFINITIONS_VERSION,
        scope,
        from: query.from,
        to: query.to,
        figure: query.figure,
        count: entities.len(),
        entities,
    })
    .into_response()
}
