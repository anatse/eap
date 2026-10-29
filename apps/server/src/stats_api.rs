//! `stats-dashboard` (REQ-SDB-001, REQ-SDB-002): one read of the statistics of a period for a node of the organization tree
//! (with its subtree) or for one repository.
//!
//! | route | requires |
//! |---|---|
//! | `GET /stats?org_id=&from=&to=` | `read` on the node |
//! | `GET /stats?repo_id=&from=&to=` | `read` on the repository |
//!
//! The numbers come from `metadata::stats`, which counts exactly the repositories it is given. This module decides which ones: the
//! repositories of the scope that the caller may read, and only those. The ones the caller may not read are not counted, and the answer
//! says how many they were, so a total is never taken for the whole subtree when it is not (SDB-D3).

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
use metadata::stats::{self, Breakdown, CostSummary, DurationSummary, Period, PeriodCounters, Throughput};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct StatsQuery {
    pub org_id: Option<Uuid>,
    pub repo_id: Option<Uuid>,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct StatsResponse {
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

pub async fn get_stats(State(state): State<AppState>, headers: HeaderMap, Query(query): Query<StatsQuery>) -> Response {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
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

    // The scope, the check that the caller may read it at all, and the repositories in it.
    let (scope, in_scope, outside_tree) = match (query.org_id, query.repo_id) {
        (Some(org_id), None) => {
            if let Err(e) = state.authorizer.enforce(&claims, Resource::Organization(OrgId::new(org_id)), Action::Read).await {
                return authn::forbidden(e);
            }
            let in_scope = match stats::repositories_in_subtree(&mut conn, org_id).await {
                Ok(ids) => ids,
                Err(e) => return error_response(e),
            };
            let without_org = match stats::repositories_without_org(&mut conn).await {
                Ok(ids) => ids,
                Err(e) => return error_response(e),
            };
            (Scope { kind: "organization", id: org_id }, in_scope, Some(readable(&state, &claims, without_org).await.len()))
        }
        (None, Some(repo_id)) => {
            if let Err(e) = state.authorizer.enforce(&claims, Resource::Repository(RepoId::new(repo_id)), Action::Read).await {
                return authn::forbidden(e);
            }
            (Scope { kind: "repository", id: repo_id }, vec![repo_id], None)
        }
        _ => return error_response(Error::InvalidInput("give exactly one of `org_id` and `repo_id`".to_owned())),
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
