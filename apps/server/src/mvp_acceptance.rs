//! `mvp-ai-programming-path` task 1.2 (REQ-AIP-009): the end-to-end
//! acceptance oracle for one AI Programming run, keyed by its
//! `repository_change_id` (AIP4: one repository change/MR per repo is the
//! unit this platform already tracks). Every check here reads a real
//! artifact the platform writes elsewhere -- a durable conversation event,
//! a resolvable git commit, an actual tree diff, a real check run, a real
//! deployed version, a real review-task state, a real archived spec_change
//! -- **never** a terminal Agent Run status by itself. This is the literal
//! trap the task names: a `completed` run with `outcome:
//! "worker_reported_completion"` (`demo/continuity-worker/report-completion.sh`,
//! today's only "done" signal) satisfies none of these checks, and this
//! module's own test observes exactly that, red, against the real script.
//!
//! Most checks below will legitimately stay missing until the change's
//! later tasks land (3.1-3.5 wire the conversation-to-proposal trace,
//! 4.1-4.4 wire execution/verify, 5.3 wires the independent-resolve gate,
//! 6.3 wires archive) -- that is the intended state of this oracle today,
//! not a bug in it. `evaluate` never invents a fact it cannot observe.
//!
//! Not wired into any route yet -- that is task 6.1's own change-витрина,
//! which is this oracle's first real caller. `#[allow(dead_code)]` here is
//! that gap named honestly rather than silenced by a fake caller.
#![allow(dead_code)]

use crate::{events, outbox};
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{extract::{Path, State}, http::{HeaderMap, StatusCode}, response::{IntoResponse, Response}, Json};
use chrono::Utc;
use common::{Error, Oid, RepoId, Result};
use git::{FileMode, FileOp, Signature};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const EXACT_IMPLEMENTATION_PROVENANCE_QUERY: &str = r#"SELECT p.commit_sha
FROM agent_provenance p
WHERE p.repository_change_id = $1 AND p.commit_sha = $2
  AND EXISTS (
      SELECT 1
      FROM agent_provenance mr_provenance
      JOIN merge_request mr ON mr.id = mr_provenance.merge_request_id
      WHERE mr_provenance.repository_change_id = p.repository_change_id
        AND mr_provenance.agent_task_id = p.agent_task_id
        AND mr_provenance.repo_id = p.repo_id
        AND mr.target_repo_id = p.repo_id
        AND mr.source_branch = p.resource_ref
  )
ORDER BY p.created_at DESC, p.id DESC
LIMIT 1"#;

/// One fact REQ-AIP-009's own acceptance scenario requires. Each variant
/// name matches the requirement's own list verbatim so a missing-items
/// report reads the same as the requirement text it enforces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcceptanceItem {
    /// A durable conversation session with at least one real event --
    /// never messages that only ever lived in UI state.
    DurableChat,
    /// The session's `intent_sha` names a commit that really exists in
    /// this repository's own history.
    IntentVersion,
    /// The session's `spec_sha` names a real commit, and the spec_change
    /// this repository_change belongs to carries an actual proposal body
    /// and at least one requirement delta -- not an empty placeholder.
    GeneratedProposal,
    /// At least one commit attributed to this repository_change through
    /// real agent provenance (`propose_file_change`) both exists and has a
    /// non-empty diff against its own parent -- a real code change, not
    /// just a provenance row pointing at nothing.
    RealCodeDiff,
    /// That commit carries at least one check run, and none of them
    /// failed.
    ChecksGreen,
    /// Some deployment unit's own `deployed_version` equals that commit's
    /// sha -- a real Dev deployment observed that exact version, not a
    /// desired one asserted from the build.
    DevEvidence,
    /// At least one review-task comment on this run's own MR reached
    /// `resolved`. `validate_review_task_transition` already forbids an
    /// issue's own author from resolving it, so a resolved row is
    /// structurally an independent resolve already -- this check does not
    /// re-verify that separately.
    ReviewResolved,
    /// The repository scope has reached the merged state.
    MergedScope,
    /// The spec_change this repository_change belongs to has been archived.
    Archived,
    /// Required OpenSpec scenarios passed on the exact implementation SHA.
    ScenarioChecksPassed,
}

impl AcceptanceItem {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::DurableChat => "durable_chat",
            Self::IntentVersion => "intent_version",
            Self::GeneratedProposal => "generated_proposal",
            Self::RealCodeDiff => "real_code_diff",
            Self::ChecksGreen => "checks_green",
            Self::DevEvidence => "dev_evidence",
            Self::ReviewResolved => "review_resolved",
            Self::MergedScope => "merged_scope",
            Self::Archived => "archived",
            Self::ScenarioChecksPassed => "scenario_checks_passed",
        }
    }
}

pub const ALL_ITEMS: [AcceptanceItem; 9] = [
    AcceptanceItem::DurableChat,
    AcceptanceItem::IntentVersion,
    AcceptanceItem::GeneratedProposal,
    AcceptanceItem::RealCodeDiff,
    AcceptanceItem::ChecksGreen,
    AcceptanceItem::DevEvidence,
    AcceptanceItem::ReviewResolved,
    AcceptanceItem::MergedScope,
    AcceptanceItem::Archived,
];

#[derive(Debug, Clone)]
pub struct AcceptanceVerdict {
    pub missing: Vec<AcceptanceItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RequiredScenarioCheck {
    pub requirement_id: String,
    pub requirement_name: String,
    pub scenario_name: String,
    pub context: String,
    pub scenario_key: String,
    pub status: &'static str,
    pub sha: Option<String>,
    pub check_status: Option<String>,
    pub conclusion: Option<String>,
    pub target_url: Option<String>,
}

/// Projects each explicit required verification against one exact candidate SHA.
pub(crate) async fn required_scenario_checks(
    state: &AppState,
    repo_id: RepoId,
    repository_change_id: Uuid,
    candidate_sha: Option<&str>,
) -> Result<Vec<RequiredScenarioCheck>> {
    let deltas: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT d.capability_key, d.requirement_key, d.name, d.text
         FROM spec_change_delta d
         JOIN repository_change rc ON rc.spec_change_id = d.spec_change_id
         WHERE rc.id = $1 AND rc.repo_id = $2
         ORDER BY d.position, d.id",
    )
    .bind(repository_change_id)
    .bind(repo_id.as_uuid())
    .fetch_all(&state.db_pool)
    .await
    .map_err(|e| Error::Other(format!("failed to read required scenarios: {e}")))?;

    let mut required = Vec::new();
    for (capability, requirement_id, requirement_name, text) in deltas {
        let source = format!("## ADDED Requirements\n\n### Requirement: {requirement_name}\n<!-- id: {requirement_id} -->\n{text}");
        let parsed = spec::parse(&capability, &source)
            .map_err(|e| Error::Other(format!("failed to parse stored delta {capability:?}: {e}")))?;
        for requirement in parsed.requirements {
            for scenario in requirement.scenarios {
                let verifications: Vec<_> = spec::scenario_verifications(&scenario.text)
                    .into_iter().filter(|verification| verification.required).collect();
                if verifications.is_empty() { continue; }
                let scenario_key = spec::scenario_key(&requirement_id, &requirement.text, &scenario.name, &scenario.text);
                for verification in verifications {
                    required.push((requirement_id.clone(), requirement_name.clone(), scenario.name.clone(), scenario_key.clone(), format!("acceptance/{scenario_key}/{}", verification.context)));
                }
            }
        }
    }
    if required.is_empty() { return Ok(Vec::new()); }

    let contexts: Vec<String> = required.iter().map(|item| item.4.clone()).collect();
    let checks: Vec<(String, String, String, Option<String>, Option<String>, serde_json::Value)> = sqlx::query_as(
        "SELECT sha, context, status, conclusion, target_url, details_json
         FROM mr_status_check WHERE repo_id = $1 AND context = ANY($2::text[]) ORDER BY updated_at DESC",
    )
    .bind(repo_id.as_uuid()).bind(&contexts).fetch_all(&state.db_pool).await
    .map_err(|e| Error::Other(format!("failed to read required scenario checks: {e}")))?;

    Ok(required.into_iter().map(|(requirement_id, requirement_name, scenario_name, scenario_key, context)| {
        let exact = candidate_sha.and_then(|sha| checks.iter().find(|check| check.0 == sha && check.1 == context));
        let old = checks.iter().find(|check| check.1 == context);
        let (status, row) = match exact {
            Some(row) if row.2 != "completed" => ("pending", Some(row)),
            Some(row) if row.3.as_deref() == Some("success")
                && row.5.get("scenario_key").and_then(serde_json::Value::as_str) == Some(scenario_key.as_str())
                && row.5.get("implementation_sha").and_then(serde_json::Value::as_str) == Some(row.0.as_str()) => ("passed", Some(row)),
            Some(row) => ("failed", Some(row)),
            None if old.is_some() => ("stale", old),
            None => ("missing", None),
        };
        RequiredScenarioCheck {
            requirement_id, requirement_name, scenario_name, context, scenario_key, status,
            sha: row.map(|check| check.0.clone()), check_status: row.map(|check| check.2.clone()),
            conclusion: row.and_then(|check| check.3.clone()), target_url: row.and_then(|check| check.4.clone()),
        }
    }).collect())
}

impl AcceptanceVerdict {
    /// MVP is reached for this run only when every item is present --
    /// REQ-AIP-009's own "MUST считаться достигнутым только после" is an
    /// all-of, not a majority.
    pub fn accepted(&self) -> bool {
        self.missing.is_empty()
    }
}

/// `conversation_session_id` is supplied by the caller because nothing yet
/// links a `repository_change` back to the session that proposed it --
/// that linkage is task 3.4/4.1's own future work, not this oracle's.
/// `None` (every run today, before 3.4/4.1 land) alone fails `DurableChat`,
/// `IntentVersion`, and half of `GeneratedProposal`.
pub async fn evaluate(state: &AppState, repo_id: RepoId, repository_change_id: Uuid, conversation_session_id: Option<Uuid>) -> Result<AcceptanceVerdict> {
    let mut missing = Vec::new();

    let session = match conversation_session_id {
        Some(id) => state.conversations.get_session(id).await.ok(),
        None => None,
    };
    let has_real_event = match &session {
        Some(s) => !state.conversations.list_events(s.id, 0, 1).await.unwrap_or_default().is_empty(),
        None => false,
    };
    if !has_real_event {
        missing.push(AcceptanceItem::DurableChat);
    }

    let intent_commit = resolve_real_commit(state, repo_id, session.as_ref().and_then(|s| s.intent_sha.as_deref())).await;
    if intent_commit.is_none() {
        missing.push(AcceptanceItem::IntentVersion);
    }

    let spec_commit = resolve_real_commit(state, repo_id, session.as_ref().and_then(|s| s.spec_sha.as_deref())).await;
    let proposal_row: Option<(Uuid, String)> = sqlx::query_as("SELECT sc.system_id, sc.slug FROM repository_change rc JOIN spec_change sc ON sc.id = rc.spec_change_id WHERE rc.id = $1")
        .bind(repository_change_id)
        .fetch_optional(&state.db_pool)
        .await
        .map_err(|e| common::Error::Other(e.to_string()))?;
    let stored_change = match &proposal_row {
        Some((system_id, slug)) => state.spec.get_change(*system_id, slug).await.unwrap_or(None),
        None => None,
    };
    let merged_scope = sqlx::query_scalar::<_, bool>("SELECT status = 'MERGED' FROM repository_change WHERE id = $1 AND repo_id = $2")
        .bind(repository_change_id)
        .bind(repo_id.as_uuid())
        .fetch_optional(&state.db_pool)
        .await
        .map_err(|e| common::Error::Other(e.to_string()))?
        .unwrap_or(false);
    if !merged_scope {
        missing.push(AcceptanceItem::MergedScope);
    }

    let has_real_proposal_body = stored_change.as_ref().is_some_and(|c| c.proposal.as_deref().is_some_and(|p| !p.trim().is_empty()) && !c.deltas.is_empty());
    if spec_commit.is_none() || !has_real_proposal_body {
        missing.push(AcceptanceItem::GeneratedProposal);
    }

    // Real code diff: an actual commit, attributed to this repository_change
    // through real agent provenance, whose tree differs from its own
    // parent's -- a provenance row alone (`commit_sha` set, no file ever
    // touched) does not count.
    let provenance_commit: Option<String> = sqlx::query_scalar(
        "SELECT commit_sha FROM agent_provenance WHERE repository_change_id = $1 AND commit_sha IS NOT NULL AND merge_request_id IS NOT NULL ORDER BY created_at DESC LIMIT 1",
    )
    .bind(repository_change_id)
    .fetch_optional(&state.db_pool)
    .await
    .map_err(|e| common::Error::Other(e.to_string()))?;
    let commit_oid = match provenance_commit.as_deref().map(|s| Oid::new(s.to_string())) {
        Some(Ok(oid)) => Some(oid),
        _ => None,
    };
    let mut real_diff = false;
    let mut checks_green = false;
    if let Some(oid) = &commit_oid {
        if let Ok(mut commits) = state.git_backend.commit_log_page(repo_id, oid.clone(), 1).await
            && let Some(commit) = commits.pop()
        {
            real_diff = match commit.parents.first() {
                Some(parent) => state.git_backend.diff_tree(repo_id, parent.clone(), oid.clone(), git::DiffBudget::new(0)).await.map(|d| !d.files.is_empty()).unwrap_or(false),
                // A root commit's own tree, diffed against itself, is
                // never a real change -- against an empty tree it always
                // would be, but this codebase's `diff_tree` takes two real
                // commits, so a rootless real diff is out of this oracle's
                // reach today; treated conservatively as not yet proven.
                None => false,
            };
        }
        if let Ok(runs) = state.check_runs.list_check_runs(repo_id, oid).await {
            checks_green = !runs.is_empty() && !runs.iter().any(|r| r.conclusion == Some(metadata::CheckConclusion::Failure));
        }
    }
    if !real_diff {
        missing.push(AcceptanceItem::RealCodeDiff);
    }
    if !checks_green {
        missing.push(AcceptanceItem::ChecksGreen);
    }

    // Dev evidence: best-effort until task 4.3 wires a specific run to a
    // specific architecture element -- today this can only ask "did *any*
    // deployment unit ever observe this exact commit as deployed," across
    // the whole platform, not scoped to this repo_id (`deployment_unit`
    // has no `repo_id` column; it is scoped to an architecture element).
    let deployed = commit_oid.as_ref().map(|oid| oid.as_str().to_string());
    let dev_evidence = match &deployed {
        Some(sha) => sqlx::query_scalar::<_, i64>("SELECT count(*) FROM deployment_unit WHERE deployed_version = $1")
            .bind(sha)
            .fetch_one(&state.db_pool)
            .await
            .map_err(|e| common::Error::Other(e.to_string()))?
            > 0,
        None => false,
    };
    if !dev_evidence {
        missing.push(AcceptanceItem::DevEvidence);
    }

    // Review resolved: at least one review-task comment, on this run's own
    // MR, that actually reached `resolved`.
    let mr_id: Option<Uuid> =
        sqlx::query_scalar("SELECT merge_request_id FROM agent_provenance WHERE repository_change_id = $1 AND merge_request_id IS NOT NULL ORDER BY created_at DESC LIMIT 1")
            .bind(repository_change_id)
            .fetch_optional(&state.db_pool)
            .await
            .map_err(|e| common::Error::Other(e.to_string()))?;
    let review_resolved = match mr_id {
        Some(mr_id) => sqlx::query_scalar::<_, i64>("SELECT count(*) FROM commit_comment WHERE mr_id = $1 AND category = 'issue' AND review_state = 'resolved'")
            .bind(mr_id)
            .fetch_one(&state.db_pool)
            .await
            .map_err(|e| common::Error::Other(e.to_string()))?
            > 0,
        None => false,
    };
    if !review_resolved {
        missing.push(AcceptanceItem::ReviewResolved);
    }

    let archived = stored_change.as_ref().is_some_and(|c| c.archived_at.is_some());
    if !archived {
        missing.push(AcceptanceItem::Archived);
    }

    Ok(AcceptanceVerdict { missing })
}


/// The commit a person is asked to accept is the one the change's own provenance names (a commit row and
/// an MR row for the same task and branch) and its tree differs from its parent's. `evaluate` cannot answer
/// this: it looks for one provenance row carrying both the commit and the MR, and production writes two.
async fn exact_commit_has_real_diff(state: &AppState, repo_id: RepoId, repository_change_id: Uuid, commit_sha: &str) -> Result<bool> {
    let exact_provenance: Option<String> = sqlx::query_scalar(EXACT_IMPLEMENTATION_PROVENANCE_QUERY)
        .bind(repository_change_id).bind(commit_sha).fetch_optional(&state.db_pool).await
        .map_err(|e| Error::Other(e.to_string()))?;
    let Some(oid) = exact_provenance.as_deref().and_then(|sha| Oid::new(sha.to_string()).ok()) else { return Ok(false) };
    Ok(match state.git_backend.commit_log_page(repo_id, oid.clone(), 1).await {
        Ok(mut commits) => match commits.pop().and_then(|commit| commit.parents.first().cloned()) {
            Some(parent) => state.git_backend.diff_tree(repo_id, parent, oid, git::DiffBudget::new(0)).await
                .map(|diff| !diff.files.is_empty()).unwrap_or(false),
            None => false,
        },
        Err(_) => false,
    })
}

async fn evaluate_spec_human_acceptance(
    state: &AppState,
    repo_id: RepoId,
    repository_change_id: Uuid,
    target: &HumanAcceptanceRequest,
) -> Result<AcceptanceVerdict> {
    let mut missing = Vec::new();
    let commit_sha = target.commit_sha.trim();
    let real_diff = exact_commit_has_real_diff(state, repo_id, repository_change_id, commit_sha).await?;
    if !real_diff { missing.push(AcceptanceItem::RealCodeDiff); }

    let merged_mr = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (
             SELECT 1 FROM agent_provenance p
             JOIN agent_provenance mr_provenance ON mr_provenance.repository_change_id = p.repository_change_id
                AND mr_provenance.agent_task_id = p.agent_task_id AND mr_provenance.repo_id = p.repo_id
             JOIN merge_request mr ON mr.id = mr_provenance.merge_request_id
             WHERE p.repository_change_id = $1 AND p.commit_sha = $2
               AND mr.target_repo_id = p.repo_id AND mr.source_branch = p.resource_ref AND mr.status = 'merged'
         )"
    ).bind(repository_change_id).bind(commit_sha).fetch_one(&state.db_pool).await
        .map_err(|e| Error::Other(e.to_string()))?;
    if !merged_mr { missing.push(AcceptanceItem::MergedScope); }

    let scenario_checks = required_scenario_checks(state, repo_id, repository_change_id, Some(commit_sha)).await?;
    if scenario_checks.iter().any(|check| check.status != "passed") {
        missing.push(AcceptanceItem::ScenarioChecksPassed);
    }
    Ok(AcceptanceVerdict { missing })
}

#[derive(Debug, Clone, Deserialize)]
pub struct HumanAcceptanceRequest {
    pub conversation_session_id: Option<Uuid>,
    pub intent_sha: Option<String>,
    pub spec_sha: Option<String>,
    pub commit_sha: String,
    pub client_event_id: String,
}

#[derive(Debug, Serialize)]
pub struct HumanAcceptanceResponse {
    pub accepted: bool,
    pub missing: Vec<String>,
    pub event_id: Option<Uuid>,
}

pub async fn evaluate_human_acceptance(
    state: &AppState,
    repo_id: RepoId,
    repository_change_id: Uuid,
    target: &HumanAcceptanceRequest,
) -> Result<AcceptanceVerdict> {
    let Some(session_id) = target.conversation_session_id else {
        return evaluate_spec_human_acceptance(state, repo_id, repository_change_id, target).await;
    };
    let mut verdict = evaluate(state, repo_id, repository_change_id, Some(session_id)).await?;
    verdict.missing.retain(|item| !matches!(
        item,
        AcceptanceItem::Archived | AcceptanceItem::DevEvidence | AcceptanceItem::ChecksGreen | AcceptanceItem::ReviewResolved | AcceptanceItem::RealCodeDiff
    ));
    let mut add_missing = |item| {
        if !verdict.missing.contains(&item) {
            verdict.missing.push(item);
        }
    };

    let session = state.conversations.get_session(session_id).await.ok();
    if session.as_ref().is_none_or(|s| s.repo_id != repo_id) {
        add_missing(AcceptanceItem::DurableChat);
    } else if session.as_ref().is_none_or(|s| s.intent_sha.as_deref() != target.intent_sha.as_deref()) {
        add_missing(AcceptanceItem::IntentVersion);
    } else if session.as_ref().is_none_or(|s| s.spec_sha.as_deref() != target.spec_sha.as_deref()) {
        add_missing(AcceptanceItem::GeneratedProposal);
    }

    if !exact_commit_has_real_diff(state, repo_id, repository_change_id, target.commit_sha.trim()).await? {
        add_missing(AcceptanceItem::RealCodeDiff);
    }

    let checks_green = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM mr_status_check WHERE repo_id = $1 AND sha = $2 AND conclusion = 'success'",
    )
    .bind(repo_id.as_uuid())
    .bind(target.commit_sha.trim())
    .fetch_one(&state.db_pool)
    .await
    .map_err(|e| common::Error::Other(e.to_string()))? > 0
        && sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM mr_status_check
             WHERE repo_id = $1 AND sha = $2 AND (conclusion IS NULL OR conclusion <> 'success')",
        )
        .bind(repo_id.as_uuid())
        .bind(target.commit_sha.trim())
        .fetch_one(&state.db_pool)
        .await
        .map_err(|e| common::Error::Other(e.to_string()))? == 0;
    if !checks_green {
        add_missing(AcceptanceItem::ChecksGreen);
    }

    let dev_verified = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM dev_verification_session d
         JOIN spec_execution_plan p ON p.id = d.execution_plan_id
         WHERE p.spec_change_id = (SELECT spec_change_id FROM repository_change WHERE id = $1 AND repo_id = $2)
           AND d.repo_id = $2 AND d.status = 'succeeded'
           AND d.actual_versions IS NOT NULL AND d.actual_versions = d.desired_versions
           AND d.actual_versions::text LIKE '%' || $3 || '%'",
    )
    .bind(repository_change_id)
    .bind(repo_id.as_uuid())
    .bind(target.commit_sha.trim())
    .fetch_one(&state.db_pool)
    .await
    .map_err(|e| common::Error::Other(e.to_string()))? > 0;
    if !dev_verified {
        add_missing(AcceptanceItem::DevEvidence);
    }

    let unresolved_blocking = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM commit_comment c
         WHERE c.category = 'issue' AND c.severity = 'blocking' AND c.review_state <> 'resolved'
           AND c.mr_id IN (SELECT merge_request_id FROM agent_provenance WHERE repository_change_id = $1 AND merge_request_id IS NOT NULL)",
    )
    .bind(repository_change_id)
    .fetch_one(&state.db_pool)
    .await
    .map_err(|e| common::Error::Other(e.to_string()))? > 0;
    if unresolved_blocking {
        add_missing(AcceptanceItem::ReviewResolved);
    }

    let scenario_checks = required_scenario_checks(state, repo_id, repository_change_id, Some(target.commit_sha.trim())).await?;
    if scenario_checks.iter().any(|check| check.status != "passed") {
        add_missing(AcceptanceItem::ScenarioChecksPassed);
    }

    Ok(verdict)
}

/// evidence-human-kinds REQ-EVK-002: a person's acceptance of a change is a statement in Evidence about the accepted commit. The
/// caller has already decided (the gate passed and the person is the principal of the request), so an agent cannot reach this line
/// through a refused request. The statement is written once for one acceptance of one commit: two requests that accept the same
/// commit of the same change are the same acceptance, whatever their `client_event_id`. The lock serializes them, and the
/// existence check makes a replay a no-op, which is also how a replay completes an acceptance whose first attempt stopped between
/// the decision and the statement.
pub(crate) async fn record_human_accepted(conn: &mut sqlx::PgConnection, repo_id: RepoId, repository_change_id: Uuid, commit_sha: &str, accepted_by: &str) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("human.accepted:{repository_change_id}:{commit_sha}"))
        .execute(&mut *conn)
        .await
        .map_err(|e| Error::Other(format!("failed to lock the acceptance statement: {e}")))?;
    let written: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM evidence WHERE repo_id = $1 AND subject_kind = 'commit' AND subject_ref = $2 \
                          AND predicate_type = 'human.accepted' AND repository_change_id = $3)",
    )
    .bind(repo_id.as_uuid())
    .bind(commit_sha)
    .bind(repository_change_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(|e| Error::Other(format!("failed to read the acceptance statement: {e}")))?;
    if written {
        return Ok(());
    }
    metadata::evidence::record(
        &mut *conn,
        &metadata::evidence::NewEvidence {
            repo_id,
            subject_kind: metadata::evidence::SubjectKind::Commit,
            subject_ref: commit_sha.to_owned(),
            predicate_type: "human.accepted".to_owned(),
            predicate: serde_json::json!({ "author_kind": "human", "accepted_by": accepted_by, "repository_change_id": repository_change_id }),
            produced_by_kind: metadata::evidence::ProducerKind::Human,
            produced_by_id: accepted_by.to_owned(),
            repository_change_id: Some(repository_change_id),
            agent_task_id: None,
        },
    )
    .await?;
    Ok(())
}

/// [`record_human_accepted`] in a transaction of its own, for an acceptance whose decision the conversation store writes on its own
/// connection (`append_event`): the statement follows the event, and a replay of the same request writes it if it is missing.
pub(crate) async fn record_human_accepted_after_event(state: &AppState, repo_id: RepoId, repository_change_id: Uuid, commit_sha: &str, accepted_by: &str) -> Result<()> {
    let mut tx = state.db_pool.begin().await.map_err(|e| Error::Other(format!("failed to start the acceptance statement transaction: {e}")))?;
    record_human_accepted(&mut tx, repo_id, repository_change_id, commit_sha, accepted_by).await?;
    tx.commit().await.map_err(|e| Error::Other(format!("failed to commit the acceptance statement: {e}")))?;
    Ok(())
}

pub async fn accept_change(
    State(state): State<AppState>,
    Path((repo_uuid, change_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(request): Json<HumanAcceptanceRequest>,
) -> Response {
    let repo_id = RepoId::new(repo_uuid);
    let claims = match crate::authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Write).await {
        return crate::authn::forbidden(error);
    }
    if request.client_event_id.trim().is_empty() || request.commit_sha.trim().is_empty()
        || (request.conversation_session_id.is_some()
            && (request.intent_sha.as_deref().is_none_or(str::is_empty)
                || request.spec_sha.as_deref().is_none_or(str::is_empty)))
    {
        return (StatusCode::BAD_REQUEST, "acceptance requires a client_event_id and commit_sha; intent/spec SHAs are required when a conversation is supplied").into_response();
    }
    if let Some(session_id) = request.conversation_session_id {
        if let Ok(events) = state.conversations.list_events(session_id, 0, 500).await
            && let Some(existing) = events.into_iter().find(|event| event.client_event_id == request.client_event_id) {
                // The first attempt may have stopped after the event: the replay leaves the statement behind (REQ-EVK-002).
                if existing.payload.get("action").and_then(serde_json::Value::as_str) == Some("acceptance")
                    && let (Some(accepted_change), Some(commit_sha)) = (existing.payload.get("repository_change_id").and_then(serde_json::Value::as_str).and_then(|id| id.parse::<Uuid>().ok()), existing.payload.get("commit_sha").and_then(serde_json::Value::as_str))
                    && let Err(error) = record_human_accepted_after_event(&state, repo_id, accepted_change, commit_sha, &existing.actor_subject).await {
                    return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response();
                }
                return (StatusCode::OK, Json(HumanAcceptanceResponse { accepted: true, missing: Vec::new(), event_id: Some(existing.id) })).into_response();
            }
    } else if let Some(existing_id) = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM repository_change_acceptance WHERE repo_id = $1 AND client_event_id = $2",
    ).bind(repo_id.as_uuid()).bind(&request.client_event_id).fetch_optional(&state.db_pool).await.ok().flatten() {
        return (StatusCode::OK, Json(HumanAcceptanceResponse { accepted: true, missing: Vec::new(), event_id: Some(existing_id) })).into_response();
    }
    let verdict = match evaluate_human_acceptance(&state, repo_id, change_id, &request).await {
        Ok(verdict) => verdict,
        Err(error) => return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    };
    if !verdict.accepted() {
        return (StatusCode::CONFLICT, Json(HumanAcceptanceResponse {
            accepted: false,
            missing: verdict.missing.iter().map(|item| item.as_str().to_string()).collect(),
            event_id: None,
        })).into_response();
    }
    // Archive before recording acceptance so a crash cannot leave a durable
    // acceptance event whose OpenSpec change was never synchronized.
    match sync_and_archive_spec_change(&state, change_id, repo_id).await {
        Ok(_) => {}
        Err(error @ Error::InvalidInput(_)) => return (StatusCode::CONFLICT, error.to_string()).into_response(),
        Err(error) => return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
    let event_id = if let Some(session_id) = request.conversation_session_id {
        let payload = serde_json::json!({
            "action": "acceptance", "repository_change_id": change_id,
            "intent_sha": request.intent_sha, "spec_sha": request.spec_sha,
            "commit_sha": request.commit_sha,
        });
        match state.conversations.append_event(metadata::NewConversationEvent {
            session_id, client_event_id: request.client_event_id,
            kind: "request".to_string(), actor_subject: claims.subject.clone(), payload,
        }).await {
            Ok((event, _)) => {
                if let Err(error) = record_human_accepted_after_event(&state, repo_id, change_id, request.commit_sha.trim(), &claims.subject).await {
                    return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response();
                }
                event.id
            }
            Err(error) => return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
        }
    } else {
        // The record and its statement are one transaction (REQ-EVK-002): an acceptance exists exactly when its statement does.
        let mut tx = match state.db_pool.begin().await {
            Ok(tx) => tx,
            Err(error) => return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
        };
        let inserted: Option<Uuid> = match sqlx::query_scalar(
            "INSERT INTO repository_change_acceptance (repository_change_id, repo_id, commit_sha, accepted_by, client_event_id)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (repository_change_id, commit_sha) DO NOTHING
             RETURNING id",
        ).bind(change_id).bind(repo_id.as_uuid()).bind(request.commit_sha.trim())
         .bind(&claims.subject).bind(&request.client_event_id)
         .fetch_optional(&mut *tx).await {
            Ok(id) => id,
            Err(error) => return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
        };
        if inserted.is_some()
            && let Err(error) = record_human_accepted(&mut tx, repo_id, change_id, request.commit_sha.trim(), &claims.subject).await {
            return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response();
        }
        if let Err(error) = tx.commit().await {
            return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response();
        }
        match inserted {
            Some(id) => id,
            None => match sqlx::query_scalar::<_, Uuid>(
                "SELECT id FROM repository_change_acceptance WHERE repository_change_id = $1 AND commit_sha = $2",
            ).bind(change_id).bind(request.commit_sha.trim()).fetch_one(&state.db_pool).await {
                Ok(id) => id,
                Err(error) => return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
            },
        }
    };
    (StatusCode::CREATED, Json(HumanAcceptanceResponse { accepted: true, missing: Vec::new(), event_id: Some(event_id) })).into_response()
}

/// The `openspec/specs/<capability>/spec.md` write that folds one of the
/// change's delta files into the capability, in the same commit that
/// archives the change: an archive without it loses the accepted
/// requirements. A delta that does not apply is `InvalidInput` -- the
/// change's text must be fixed, and nothing is archived meanwhile.
async fn sync_capability(state: &AppState, spec_repo_id: RepoId, tip: &Oid, slug: &str, capability: &str, delta: &[u8]) -> Result<FileOp> {
    let path = format!("openspec/specs/{capability}/spec.md");
    let as_text = |bytes: Vec<u8>, what: &str| String::from_utf8(bytes).map_err(|_| Error::InvalidInput(format!("{what} is not UTF-8")));
    let delta = as_text(delta.to_vec(), &format!("delta for capability {capability:?}"))?;
    let base = match state.git_backend.read_blob_at_path(spec_repo_id, tip.clone(), &path).await? {
        Some(bytes) => Some(as_text(bytes, &path)?),
        None => None,
    };
    let synced = spec::apply_change_delta(capability, base.as_deref(), &delta, slug)
        .map_err(|e| Error::InvalidInput(format!("OpenSpec change {slug:?} cannot be synced into {path}: {e}")))?;
    Ok(FileOp::Write { path, mode: FileMode::Regular, content: synced.into_bytes() })
}

/// Sync an accepted OpenSpec change into `openspec/specs/` and move it into
/// the archive on the SPEC repository, as one commit.
async fn sync_and_archive_spec_change(state: &AppState, repository_change_id: Uuid, implementation_repo_id: RepoId) -> Result<Oid> {
    let row: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT sc.repo_id, sc.slug
         FROM repository_change rc
         JOIN spec_change sc ON sc.id = rc.spec_change_id
         WHERE rc.id = $1 AND rc.repo_id = $2",
    )
    .bind(repository_change_id)
    .bind(implementation_repo_id.as_uuid())
    .fetch_optional(&state.db_pool)
    .await
    .map_err(|e| Error::Other(format!("failed to resolve the accepted OpenSpec change: {e}")))?;

    let Some((spec_repo_uuid, slug)) = row else {
        return Err(Error::Other("accepted repository change not found".to_string()));
    };
    let spec_repo_id = RepoId::new(spec_repo_uuid);
    let branch = state
        .git_backend
        .resolve_head(spec_repo_id)
        .await?
        .ok_or_else(|| Error::Other("OpenSpec repository has no default branch".to_string()))?;
    let tip = crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), spec_repo_id, &branch)
        .await?;

    let active_prefix = format!("openspec/changes/{slug}");
    let active_prefix_with_slash = format!("{active_prefix}/");
    let active_files: Vec<String> = state
        .git_backend
        .list_files_with_sizes(spec_repo_id, tip.clone())
        .await?
        .into_iter()
        .map(|(path, _)| path)
        .filter(|path| path.starts_with(&active_prefix_with_slash))
        .collect();

    let archive_parent = "openspec/changes/archive";
    let archive_entries = state.git_backend.list_tree(spec_repo_id, tip.clone(), archive_parent).await?.unwrap_or_default();
    let archived_dir = archive_entries.iter().find(|entry| {
        entry.is_dir
            && spec::parse_archived_dir_name(&entry.name).is_some_and(|(_, archived_slug)| archived_slug == slug)
    }).map(|entry| format!("{archive_parent}/{}", entry.name));

    if active_files.is_empty() {
        let Some(archived_dir) = archived_dir else {
            return Err(Error::Other(format!("accepted OpenSpec change {slug:?} has neither active nor archived files")));
        };
        let commit = state.git_backend.commit_log_page(spec_repo_id, tip.clone(), 1).await?
            .into_iter().next().ok_or_else(|| Error::Other("archived OpenSpec tip is not a real commit".to_string()))?;
        let old = commit.parents.first().cloned().unwrap_or_else(|| Oid::new("0".repeat(40)).expect("zero oid is valid"));
        let payload = serde_json::json!(events::RepositoryUpdated {
            repo: spec_repo_id.to_string(),
            r#ref: format!("refs/heads/{branch}"),
            old: old.to_string(),
            new: tip.to_string(),
        });
        outbox::record_event(&state.db_pool, spec_repo_uuid, events::REPOSITORY_UPDATED_TOPIC, &spec_repo_uuid.to_string(), &payload)
            .await
            .map_err(|e| Error::Other(format!("failed to enqueue idempotent OpenSpec sync: {e}")))?;
        tracing::info!(repository_change_id = %repository_change_id, slug = %slug, archive = %archived_dir, "OpenSpec archive already present; sync re-enqueued");
        return Ok(tip);
    }

    if archived_dir.is_some() {
        return Err(Error::Other(format!("OpenSpec change {slug:?} exists both active and archived")));
    }

    let archive_dir = format!("{archive_parent}/{}-{slug}", Utc::now().date_naive().format("%Y-%m-%d"));
    let mut operations = Vec::with_capacity(active_files.len() * 2);
    for path in active_files {
        let content = state.git_backend.read_blob_at_path(spec_repo_id, tip.clone(), &path).await?
            .ok_or_else(|| Error::Other(format!("OpenSpec file disappeared while archiving: {path}")))?;
        let relative = path.strip_prefix(&active_prefix_with_slash)
            .ok_or_else(|| Error::Other(format!("invalid OpenSpec active path: {path}")))?;
        if let Some(capability) = relative.strip_prefix("specs/").and_then(|rest| rest.strip_suffix("/spec.md")).filter(|c| !c.contains('/')) {
            operations.push(sync_capability(state, spec_repo_id, &tip, &slug, capability, &content).await?);
        }
        operations.push(FileOp::Write {
            path: format!("{archive_dir}/{relative}"),
            mode: FileMode::Regular,
            content,
        });
        operations.push(FileOp::Delete { path });
    }

    let archive_tree = state.git_backend.write_tree_with_files(spec_repo_id, tip.clone(), &operations).await?;
    let archive_commit = state.git_backend.create_commit(
        spec_repo_id,
        archive_tree,
        std::slice::from_ref(&tip),
        Signature { name: "Platform".to_string(), email: "platform@platform.invalid".to_string() },
        &format!("archive OpenSpec change {slug}"),
    ).await?;
    state.git_backend.update_ref(
        spec_repo_id,
        &format!("refs/heads/{branch}"),
        tip.clone(),
        archive_commit.clone(),
    ).await?;

    let payload = serde_json::json!(events::RepositoryUpdated {
        repo: spec_repo_id.to_string(),
        r#ref: format!("refs/heads/{branch}"),
        old: tip.to_string(),
        new: archive_commit.to_string(),
    });
    outbox::record_event(&state.db_pool, spec_repo_uuid, events::REPOSITORY_UPDATED_TOPIC, &spec_repo_uuid.to_string(), &payload)
        .await
        .map_err(|e| Error::Other(format!("failed to enqueue OpenSpec archive sync: {e}")))?;
    tracing::info!(repository_change_id = %repository_change_id, slug = %slug, commit = %archive_commit, "OpenSpec change archived");
    Ok(archive_commit)
}

/// `sha` names a commit that really resolves in `repo_id`'s own history --
/// a stored SHA string is not itself proof; only a successful
/// `commit_log_page` lookup is.
async fn resolve_real_commit(state: &AppState, repo_id: RepoId, sha: Option<&str>) -> Option<git::CommitInfo> {
    let oid = Oid::new(sha?.to_string()).ok()?;
    state.git_backend.commit_log_page(repo_id, oid, 1).await.ok()?.into_iter().next()
}


#[cfg(test)]
// Test fixtures deliberately assert by panicking and index their known response shape.
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::events::EventProducer;
    use crate::{build_app, build_state};
    use auth::{KeycloakJwtVerifier, PlatformIdentityProvider};
    use std::sync::Arc;

    /// A self-contained fixture builder, deliberately **not** shared with
    /// `main.rs`'s own `mod tests` -- those helpers are module-private to
    /// that block and this module cannot reach them, but duplicating this
    /// one small builder (rather than widening their visibility) keeps
    /// this file's own edits from colliding with concurrent work on
    /// `main.rs`'s much larger, actively-changing test module.
    async fn mvp_test_state(repo_root: &std::path::Path) -> AppState {
        let pool = test_support::ephemeral_db_pool().await;
        build_state(
            repo_root,
            &repo_root.join(".search-index"),
            pool.clone(),
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").expect("failed to construct event producer"),
            "http://127.0.0.1:0".to_string(),
            crate::internal_tls::HookClientPaths::unused(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool)),
            secrets::VaultTransitConfig {
                addr: "http://127.0.0.1:8200".to_string(),
                token: "platform-dev-root-token".to_string(),
                key_name: "platform-secrets-kek".to_string(),
            },
            "http://127.0.0.1:9300".to_string(),
        )
        .await
    }

    async fn create_test_repo(state: &AppState, path: &str) -> RepoId {
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.expect("failed to create repo fixture on disk");
        let disk_path = state.storage.repo_dir(repo_id);
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(path).unwrap(), None, &disk_path.to_string_lossy())
            .await
            .expect("failed to register repo fixture in metadata");
        repo_id
    }

    /// Pushes one commit of `files` as the empty bare repository's `main`
    /// through a real git client, returning the new tip.
    async fn push_files(state: &AppState, repo_id: RepoId, files: &[(&str, &str)]) -> Oid {
        let work = tempfile::tempdir().unwrap();
        let bare = state.storage.repo_dir(repo_id);
        let git = |args: Vec<String>| {
            let dir = work.path().to_path_buf();
            async move {
                let out = tokio::process::Command::new("git").args(&args).current_dir(dir).output().await.unwrap();
                assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            }
        };
        let s = |v: &[&str]| v.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        git(s(&["init", "-q", "--initial-branch=main"])).await;
        for (path, content) in files {
            let full = work.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, content).unwrap();
        }
        git(s(&["add", "-A"])).await;
        git(s(&["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-q", "-m", "seed"])).await;
        git(vec!["push".into(), "-q".into(), bare.to_string_lossy().into_owned(), "main".into()]).await;
        crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, "main").await.unwrap()
    }

    async fn read(state: &AppState, repo_id: RepoId, at: &Oid, path: &str) -> Option<String> {
        state.git_backend.read_blob_at_path(repo_id, at.clone(), path).await.unwrap().map(|b| String::from_utf8(b).unwrap())
    }

    /// REQ-AIP-007, task 6.3's own trap: "каталог перенесён, а принятая
    /// spec потеряна". Archiving an accepted change on a real repository
    /// must land its deltas in `openspec/specs/` in the same commit -- an
    /// existing capability gains its ADDED requirement, a new capability
    /// is created -- and a repeat must not archive or sync twice. A delta
    /// that does not apply refuses the archive and leaves the branch alone.
    #[tokio::test]
    async fn archiving_an_accepted_change_syncs_its_deltas_into_the_specs() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = mvp_test_state(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let repo_id = create_test_repo(&state, &format!("archive-sync-{}", Uuid::new_v4().simple())).await;
        let system_id = Uuid::new_v4();
        state
            .organizations
            .create_organization(common::OrgId::new(system_id), None, "Archive Sync Org", common::OrgSlug::new(format!("archive_sync_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'deadbeef')")
            .bind(repo_id.as_uuid()).bind(system_id).execute(&pool).await.unwrap();
        let mut changes = Vec::new();
        for slug in ["ship-widgets", "fold-widgets"] {
            let spec_change_id = Uuid::new_v4();
            sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, $4, 'deadbeef')")
                .bind(spec_change_id).bind(system_id).bind(repo_id.as_uuid()).bind(slug).execute(&pool).await.unwrap();
            let change_id = Uuid::new_v4();
            sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'IN_PROGRESS')")
                .bind(change_id).bind(spec_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
            changes.push(change_id);
        }

        let widgets = "# widgets Specification\n\n## Purpose\n\nWidgets exist.\n\n## Requirements\n\n### Requirement: Make widgets\n<!-- id: REQ-WID-001 -->\nThe system SHALL make widgets.\n";
        let ship = "## ADDED Requirements\n\n### Requirement: Ship widgets\n<!-- id: REQ-WID-002 -->\nThe system SHALL ship widgets.\n\n#### Scenario: Shipped\n<!-- acceptance: required -->\n<!-- verify: context=ci/wid/ship -->\n- **THEN** it ships\n";
        let gadgets = "## Purpose\n\nGadgets exist.\n\n## ADDED Requirements\n\n### Requirement: Make gadgets\n<!-- id: REQ-GAD-001 -->\nThe system SHALL make gadgets.\n";
        let fold = "## MODIFIED Requirements\n\n### Requirement: Fold widgets\n<!-- id: REQ-WID-009 -->\nThe system SHALL fold widgets.\n";
        let seeded = push_files(&state, repo_id, &[
            ("openspec/specs/widgets/spec.md", widgets),
            ("openspec/changes/ship-widgets/proposal.md", "## Why\nShip.\n"),
            ("openspec/changes/ship-widgets/specs/widgets/spec.md", ship),
            ("openspec/changes/ship-widgets/specs/gadgets/spec.md", gadgets),
            ("openspec/changes/fold-widgets/proposal.md", "## Why\nFold.\n"),
            ("openspec/changes/fold-widgets/specs/widgets/spec.md", fold),
        ]).await;

        let archived = sync_and_archive_spec_change(&state, changes[0], repo_id).await.expect("an applicable change archives");
        let synced_widgets = read(&state, repo_id, &archived, "openspec/specs/widgets/spec.md").await.unwrap();
        assert_eq!(synced_widgets, format!("{widgets}\n{}", ship.trim_start_matches("## ADDED Requirements\n\n")), "the ADDED requirement lands verbatim after the existing ones");
        let synced_gadgets = read(&state, repo_id, &archived, "openspec/specs/gadgets/spec.md").await.expect("a capability the change introduces is created");
        assert!(synced_gadgets.starts_with("# gadgets Specification\n\n## Purpose\n\nGadgets exist.\n"), "{synced_gadgets}");
        assert!(synced_gadgets.contains("<!-- id: REQ-GAD-001 -->"));
        assert!(read(&state, repo_id, &archived, "openspec/changes/ship-widgets/specs/widgets/spec.md").await.is_none(), "the change leaves the active set");
        let archive_dir = format!("openspec/changes/archive/{}-ship-widgets", Utc::now().date_naive().format("%Y-%m-%d"));
        assert_eq!(read(&state, repo_id, &archived, &format!("{archive_dir}/specs/widgets/spec.md")).await.as_deref(), Some(ship), "the archive keeps the delta as written");
        let parents = state.git_backend.commit_log_page(repo_id, archived.clone(), 1).await.unwrap().remove(0).parents;
        assert_eq!(parents, vec![seeded.clone()], "sync and archive are one commit on top of the accepted tip");

        let again = sync_and_archive_spec_change(&state, changes[0], repo_id).await.expect("a repeated acceptance is idempotent");
        assert_eq!(again, archived, "a repeat neither archives nor syncs twice");

        let error = sync_and_archive_spec_change(&state, changes[1], repo_id).await.expect_err("modifying a requirement the spec lacks must refuse");
        assert!(matches!(error, Error::InvalidInput(ref m) if m.contains("Fold widgets")), "{error}");
        let tip = crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, "main").await.unwrap();
        assert_eq!(tip, archived, "a refused sync writes nothing");
        assert!(read(&state, repo_id, &tip, "openspec/changes/fold-widgets/specs/widgets/spec.md").await.is_some(), "the refused change stays active for its author to fix");
    }

    #[tokio::test]
    async fn change_view_links_the_proposal_conversation_and_split_commit_mr_provenance() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = mvp_test_state(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let repo_id = create_test_repo(&state, &format!("acceptance-links-{}", Uuid::new_v4().simple())).await;
        let system_id = Uuid::new_v4();
        state
            .organizations
            .create_organization(common::OrgId::new(system_id), None, "Acceptance Links Org", common::OrgSlug::new(format!("accept_links_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'deadbeef')")
            .bind(repo_id.as_uuid()).bind(system_id).execute(&pool).await.unwrap();
        let spec_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'acceptance-links', 'deadbeef')")
            .bind(spec_change_id).bind(system_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        let change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'IN_PROGRESS')")
            .bind(change_id).bind(spec_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();

        let proposal_mr = Uuid::new_v4();
        let source_branch = "agent/acceptance-links";
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject) VALUES ($1, $2, $2, 'main', $3, 'Approved proposal', 'alice')")
            .bind(proposal_mr).bind(repo_id.as_uuid()).bind("agent/acceptance-links-proposal").execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_execution_plan (spec_change_id, proposal_merge_request_id, approved_intent_sha, approved_spec_sha, approved_proposal_commit_sha) VALUES ($1, $2, 'intent-sha', 'spec-sha', 'proposal-sha')")
            .bind(spec_change_id).bind(proposal_mr).execute(&pool).await.unwrap();
        let session_id = Uuid::new_v4();
        sqlx::query("INSERT INTO conversation_session (id, repo_id, subject, title) VALUES ($1, $2, 'alice', 'Proposal conversation')")
            .bind(session_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO conversation_event (session_id, sequence, client_event_id, kind, actor_subject, payload) VALUES ($1, 1, 'proposal-created', 'provenance', 'alice', $2)")
            .bind(session_id).bind(serde_json::json!({"action":"proposal_created", "merge_request_id":proposal_mr.to_string()})).execute(&pool).await.unwrap();

        let task_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, status, repository_change_id) VALUES ($1, $2, 'implementation', 'alice', 'done', $3)")
            .bind(task_id).bind(repo_id.as_uuid()).bind(change_id).execute(&pool).await.unwrap();
        let commit_sha = "0123456789abcdef0123456789abcdef01234567";
        let implementation_mr = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject) VALUES ($1, $2, $2, 'main', $3, 'Implementation', 'alice')")
            .bind(implementation_mr).bind(repo_id.as_uuid()).bind(source_branch).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, commit_sha) VALUES ($1, 'alice', 'agent', 'propose_file_change', $2, $3, $4, $5)")
            .bind(repo_id.as_uuid()).bind(source_branch).bind(change_id).bind(task_id).bind(commit_sha).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'alice', 'agent', 'open_merge_request', $2, $3, $4, $5)")
            .bind(repo_id.as_uuid()).bind(implementation_mr.to_string()).bind(change_id).bind(task_id).bind(implementation_mr).execute(&pool).await.unwrap();

        type ChangeViewArtifactRow = (Uuid, Option<Uuid>, Option<String>, Option<String>, String);
        let artifacts: Vec<ChangeViewArtifactRow> = sqlx::query_as(crate::change_view::CHANGE_VIEW_ARTIFACTS_QUERY)
            .bind(change_id).fetch_all(&pool).await.unwrap();
        assert!(artifacts.iter().any(|(_, linked_task, sha, mr, _)| {
            *linked_task == Some(task_id) && sha.as_deref() == Some(commit_sha) && mr.as_deref() == Some(implementation_mr.to_string().as_str())
        }), "the change view must project the MR beside its matching branch commit");

        let conversations: Vec<(Uuid, Option<String>, String, String)> = sqlx::query_as(crate::change_view::CHANGE_VIEW_CONVERSATIONS_QUERY)
            .bind(repo_id.as_uuid()).bind(change_id).bind("alice").fetch_all(&pool).await.unwrap();
        assert!(conversations.iter().any(|(id, ..)| *id == session_id), "the adopted proposal MR must resolve its source conversation");

        let accepted_commit: Option<String> = sqlx::query_scalar(EXACT_IMPLEMENTATION_PROVENANCE_QUERY)
            .bind(change_id).bind(commit_sha).fetch_optional(&pool).await.unwrap();
        assert_eq!(accepted_commit.as_deref(), Some(commit_sha), "acceptance must recognize the same paired commit and MR");
    }

    /// A change that has every fact the human acceptance gate asks for, built the way production writes it (the commit and the MR
    /// are two provenance rows). `human_acceptance_needs_every_fact_and_names_the_one_that_is_missing` and the Evidence tests of
    /// `evidence-human-kinds` start from it.
    struct AcceptableChange {
        _repo_root: tempfile::TempDir,
        state: AppState,
        pool: sqlx::PgPool,
        repo_id: RepoId,
        sha: String,
        commit_sha: String,
        change_id: Uuid,
        task_id: Uuid,
        implementation_mr: Uuid,
        dev_id: Uuid,
        versions: serde_json::Value,
    }

    async fn acceptable_change() -> AcceptableChange {
        let repo_root = tempfile::tempdir().unwrap();
        let state = mvp_test_state(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let system_id = Uuid::new_v4();
        state.organizations.create_organization(common::OrgId::new(system_id), None, "Acceptance Gate Org", common::OrgSlug::new(format!("accept_gate_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        // The repository belongs to the System, so a person bound there can use the acceptance route (`Action::Write`).
        let repo_id = crate::tests::create_repo_in_org(&state, common::OrgId::new(system_id), &format!("acceptance-gate-{}", Uuid::new_v4().simple())).await;
        crate::tests::bind_and_invalidate(&state, common::OrgId::new(system_id), "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        let seed = push_files(&state, repo_id, &[("README.md", "seed\n"), ("openspec/processes/ai-product-lifecycle.yaml", &crate::tests::observation_variant_of(include_str!("../../../openspec/processes/ai-product-lifecycle.yaml")))]).await;
        let sha = seed.to_string();

        let tree = state.git_backend.write_tree_with_files(repo_id, seed.clone(), &[FileOp::Write { path: "src/lib.rs".to_string(), mode: FileMode::Regular, content: b"pub fn done() {}\n".to_vec() }]).await.unwrap();
        let commit = state.git_backend.create_commit(repo_id, tree, std::slice::from_ref(&seed), Signature { name: "alice".to_string(), email: "alice@platform.invalid".to_string() }, "implement").await.unwrap();
        let branch = "agent/acceptance-gate";
        state.git_backend.update_ref(repo_id, &format!("refs/heads/{branch}"), Oid::new("0".repeat(40)).unwrap(), commit.clone()).await.unwrap();
        let commit_sha = commit.to_string();

        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)").bind(repo_id.as_uuid()).bind(system_id).bind(&sha).execute(&pool).await.unwrap();
        let head = tokio::process::Command::new("git").arg("--git-dir").arg(state.storage.repo_dir(repo_id))
            .args(["symbolic-ref", "HEAD", "refs/heads/main"]).output().await.unwrap();
        assert!(head.status.success());
        sqlx::query("UPDATE spec_source SET source_sha = $2 WHERE repo_id = $1")
            .bind(repo_id.as_uuid()).bind("0".repeat(40)).execute(&pool).await.unwrap();
        let importer = crate::spec_import::SpecImportDeps {
            git_backend: state.git_backend.clone(), system_repositories: state.system_repositories.clone(),
            metadata: state.metadata.clone(), model_catalog: state.model_catalog.clone(), store: (*state.spec).clone(),
        };
        let import = serde_json::to_vec(&crate::events::RepositoryUpdated {
            repo: repo_id.to_string(), r#ref: "refs/heads/main".into(), old: "0".repeat(40), new: sha.clone(),
        }).unwrap();
        assert!(matches!(crate::spec_import::import(&importer, &import).await, crate::dlq::HandlerOutcome::Handled));
        let spec_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, proposal, created_from_sha) VALUES ($1, $2, $3, 'acceptance-gate', 'A real proposal body', $4)").bind(spec_change_id).bind(system_id).bind(repo_id.as_uuid()).bind(&sha).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change_delta (id, spec_change_id, capability_key, requirement_key, operation, name, text, position) VALUES ($1, $2, 'gate', 'REQ-GATE-001', 'ADDED', 'A requirement', 'The system MUST do it.', 0)").bind(Uuid::new_v4()).bind(spec_change_id).execute(&pool).await.unwrap();
        let change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'MERGED')").bind(change_id).bind(spec_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        let task_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, status, repository_change_id) VALUES ($1, $2, 'implementation', 'alice', 'done', $3)").bind(task_id).bind(repo_id.as_uuid()).bind(change_id).execute(&pool).await.unwrap();
        let implementation_mr = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject, status, merge_commit_oid) VALUES ($1, $2, $2, 'main', $3, 'Implementation', 'alice', 'merged', $4)").bind(implementation_mr).bind(repo_id.as_uuid()).bind(branch).bind(&commit_sha).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, commit_sha) VALUES ($1, 'alice', 'agent', 'propose_file_change', $2, $3, $4, $5)").bind(repo_id.as_uuid()).bind(branch).bind(change_id).bind(task_id).bind(&commit_sha).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'alice', 'agent', 'open_merge_request', $2, $3, $4, $5)").bind(repo_id.as_uuid()).bind(implementation_mr.to_string()).bind(change_id).bind(task_id).bind(implementation_mr).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO mr_status_check (repo_id, sha, context, status, conclusion) VALUES ($1, $2, 'ci/build', 'completed', 'success')").bind(repo_id.as_uuid()).bind(&commit_sha).execute(&pool).await.unwrap();

        let proposal_mr = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject, status) VALUES ($1, $2, $2, 'main', 'agent/acceptance-gate-proposal', 'Proposal', 'alice', 'merged')").bind(proposal_mr).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        let plan_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_execution_plan (id, spec_change_id, proposal_merge_request_id, approved_intent_sha, approved_spec_sha, approved_proposal_commit_sha) VALUES ($1, $2, $3, $4, $4, $4)").bind(plan_id).bind(spec_change_id).bind(proposal_mr).bind(&sha).execute(&pool).await.unwrap();
        let lease_id = Uuid::new_v4();
        sqlx::query("INSERT INTO environment_verification_lease (id, repo_id, scope_key, holder_change, fencing_epoch, status, deadline_at) VALUES ($1, $2, 'dev', 'acceptance-gate', 1, 'released', now() + interval '1 hour')").bind(lease_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        let dev_id = Uuid::new_v4();
        let versions = serde_json::json!({ "service_sha": commit_sha });
        sqlx::query("INSERT INTO dev_verification_session (id, execution_plan_id, repo_id, environment, lease_id, operation_id, desired_parameters, desired_versions, actual_versions, status) VALUES ($1, $2, $3, 'dev', $4, 'op-1', '{}'::jsonb, $5, $5, 'succeeded')").bind(dev_id).bind(plan_id).bind(repo_id.as_uuid()).bind(lease_id).bind(&versions).execute(&pool).await.unwrap();

        AcceptableChange { _repo_root: repo_root, state, pool, repo_id, sha, commit_sha, change_id, task_id, implementation_mr, dev_id, versions }
    }

    /// REQ-AIP-007 / REQ-AIP-010, task 6.2: human acceptance of a change is allowed only when every fact
    /// is there. A complete change (durable chat, the approved intent and spec versions, a merged scope
    /// with a real code diff, a green check on the exact commit, a Dev deployment that observed that
    /// commit, no unresolved blocking review item) is accepted; when one fact is taken away, acceptance
    /// names exactly that fact. The change is built the way production writes it: the commit and the MR
    /// are two provenance rows.
    #[tokio::test]
    async fn human_acceptance_needs_every_fact_and_names_the_one_that_is_missing() {
        let AcceptableChange { _repo_root, state, pool, repo_id, sha, commit_sha, change_id, task_id, implementation_mr, dev_id, versions } = acceptable_change().await;
        let new_session = |intent: &str, spec: &str| metadata::NewConversationSession { repo_id, subject: "alice".to_string(), title: Some("acceptance gate".to_string()), mode: metadata::ConversationMode::Intent, intent_sha: Some(intent.to_string()), spec_sha: Some(spec.to_string()) };
        let session = state.conversations.create_session(new_session(&sha, &sha)).await.unwrap();
        state.conversations.append_event(metadata::NewConversationEvent { session_id: session.id, client_event_id: "first".to_string(), kind: "message".to_string(), actor_subject: "alice".to_string(), payload: serde_json::json!({ "text": "build it" }) }).await.unwrap();
        let silent_session = state.conversations.create_session(new_session(&sha, &sha)).await.unwrap();

        let target = |session_id: Uuid, intent: &str, spec: &str| HumanAcceptanceRequest { conversation_session_id: Some(session_id), intent_sha: Some(intent.to_string()), spec_sha: Some(spec.to_string()), commit_sha: commit_sha.clone(), client_event_id: "accept".to_string() };
        let missing = |verdict: AcceptanceVerdict| verdict.missing;

        let complete = evaluate_human_acceptance(&state, repo_id, change_id, &target(session.id, &sha, &sha)).await.unwrap();
        assert!(complete.accepted(), "a change with every fact must be accepted: missing = {:?}", complete.missing);

        // Drive the existing human action route, then read the same durable process projection.
        let (execution, _) = state.spec.start_product_process_execution(repo_id, change_id, "ai-product-lifecycle", "acceptance-projection", "alice").await.unwrap();
        sqlx::query("UPDATE agent_task SET product_process_execution_id = $2 WHERE id = $1")
            .bind(task_id).bind(execution.id).execute(&pool).await.unwrap();
        let human_pat = auth::pat::create(&pool, "alice", "acceptance projection test", None).await.unwrap();
        use base64::Engine as _;
        use tower::ServiceExt as _;
        let authorization = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", human_pat.token)));
        let action = serde_json::json!({"action":"acceptance", "client_event_id":"acceptance-projection", "intent_sha":sha,"spec_sha":sha,
            "payload":{"repository_change_id":change_id,"commit_sha":commit_sha}});
        let response = build_app(state.clone()).oneshot(axum::http::Request::builder()
            .method("POST").uri(format!("/repos/{}/conversations/{}/actions", repo_id.as_uuid(), session.id))
            .header("Authorization", authorization).header("Content-Type", "application/json")
            .body(axum::body::Body::from(serde_json::to_vec(&action).unwrap())).unwrap()).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(status, axum::http::StatusCode::CREATED, "{}", String::from_utf8_lossy(&body));
        let projected = state.spec.list_product_process_executions(repo_id, change_id).await.unwrap();
        let acceptance = projected[0].delivery_stages.iter().find(|stage| stage.adapter == "human_acceptance_archive").unwrap();
        assert_eq!(acceptance.state, "succeeded", "a real accepted action must synchronize the process stage");
        assert!(acceptance.visits.iter().any(|visit| visit.source_kind == "human_acceptance"));

        // One fact taken away at a time; each case must name exactly that fact.
        assert_eq!(missing(evaluate_human_acceptance(&state, repo_id, change_id, &target(silent_session.id, &sha, &sha)).await.unwrap()), vec![AcceptanceItem::DurableChat], "a conversation with no events is no durable chat");
        assert_eq!(missing(evaluate_human_acceptance(&state, repo_id, change_id, &target(session.id, "another-intent", &sha)).await.unwrap()), vec![AcceptanceItem::IntentVersion], "an intent version other than the session's");
        assert_eq!(missing(evaluate_human_acceptance(&state, repo_id, change_id, &target(session.id, &sha, "another-spec")).await.unwrap()), vec![AcceptanceItem::GeneratedProposal], "a spec version other than the session's");

        sqlx::query("UPDATE mr_status_check SET conclusion = 'failure' WHERE repo_id = $1 AND sha = $2").bind(repo_id.as_uuid()).bind(&commit_sha).execute(&pool).await.unwrap();
        assert_eq!(missing(evaluate_human_acceptance(&state, repo_id, change_id, &target(session.id, &sha, &sha)).await.unwrap()), vec![AcceptanceItem::ChecksGreen], "a failed check on the commit");
        sqlx::query("UPDATE mr_status_check SET conclusion = 'success' WHERE repo_id = $1 AND sha = $2").bind(repo_id.as_uuid()).bind(&commit_sha).execute(&pool).await.unwrap();

        sqlx::query("UPDATE dev_verification_session SET actual_versions = $2 WHERE id = $1").bind(dev_id).bind(serde_json::json!({ "service_sha": sha })).execute(&pool).await.unwrap();
        assert_eq!(missing(evaluate_human_acceptance(&state, repo_id, change_id, &target(session.id, &sha, &sha)).await.unwrap()), vec![AcceptanceItem::DevEvidence], "a Dev deployment that observed another version");
        sqlx::query("UPDATE dev_verification_session SET actual_versions = $2 WHERE id = $1").bind(dev_id).bind(&versions).execute(&pool).await.unwrap();

        sqlx::query("INSERT INTO commit_comment (repo_id, sha, author_subject, body, mr_id, category, severity, review_state) VALUES ($1, NULL, 'bob', 'this is wrong', $2, 'issue', 'blocking', 'open')").bind(repo_id.as_uuid()).bind(implementation_mr).execute(&pool).await.unwrap();
        assert_eq!(missing(evaluate_human_acceptance(&state, repo_id, change_id, &target(session.id, &sha, &sha)).await.unwrap()), vec![AcceptanceItem::ReviewResolved], "an unresolved blocking review item");
        sqlx::query("UPDATE commit_comment SET review_state = 'resolved' WHERE mr_id = $1").bind(implementation_mr).execute(&pool).await.unwrap();

        sqlx::query("UPDATE repository_change SET status = 'IN_PROGRESS' WHERE id = $1").bind(change_id).execute(&pool).await.unwrap();
        assert_eq!(missing(evaluate_human_acceptance(&state, repo_id, change_id, &target(session.id, &sha, &sha)).await.unwrap()), vec![AcceptanceItem::MergedScope], "a scope that is not merged");
        sqlx::query("UPDATE repository_change SET status = 'MERGED' WHERE id = $1").bind(change_id).execute(&pool).await.unwrap();

        sqlx::query("DELETE FROM agent_provenance WHERE repository_change_id = $1 AND action = 'propose_file_change'").bind(change_id).execute(&pool).await.unwrap();
        let without_commit = missing(evaluate_human_acceptance(&state, repo_id, change_id, &target(session.id, &sha, &sha)).await.unwrap());
        assert!(without_commit.contains(&AcceptanceItem::RealCodeDiff), "a commit with no provenance is not a real code diff: {without_commit:?}");
    }

    /// REQ-AIP-009's own "Транспорт работает, а coding harness отключён"
    /// scenario, run for real: a real Agent Run is created against a real
    /// adopted task, and then the *actual*
    /// `demo/continuity-worker/report-completion.sh` script -- unmodified,
    /// invoked as a real subprocess over a real HTTP connection to a real
    /// bound server, the same way a Kubernetes Job's own sidecar calls it
    /// today -- is what reports the run `completed`. No harness ever ran:
    /// no commit, no diff, no check, no review, no proposal, no deployment,
    /// no archive.
    ///
    /// `evaluate` MUST refuse every single item despite the run's own
    /// terminal, "successful" status -- the concrete form of task 1.2's
    /// own named trap, "тест принимает terminal Agent Run за реализацию."
    #[tokio::test]
    async fn report_completion_alone_satisfies_no_acceptance_item() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = mvp_test_state(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let repo_id = create_test_repo(&state, &format!("mvp-acceptance-red-{}", Uuid::new_v4().simple())).await;

        // A real System/spec_change/repository_change/agent_task chain --
        // the same shape `ensure_operations_change`/`claim_task` require in
        // production -- not a fixture row inserted around the rule.
        let system_id = Uuid::new_v4();
        state
            .organizations
            .create_organization(common::OrgId::new(system_id), None, "MVP Acceptance Org", common::OrgSlug::new(format!("mvp_acc_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'deadbeef')")
            .bind(repo_id.as_uuid())
            .bind(system_id)
            .execute(&pool)
            .await
            .unwrap();
        let spec_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'mvp-acceptance-red', 'deadbeef')")
            .bind(spec_change_id)
            .bind(system_id)
            .bind(repo_id.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        let repository_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'IN_PROGRESS')")
            .bind(repository_change_id)
            .bind(spec_change_id)
            .bind(repo_id.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        let task_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, status) VALUES ($1, $2, 'mvp acceptance red-run fixture task', 'alice', 'open')")
            .bind(task_id)
            .bind(repo_id.as_uuid())
            .execute(&pool)
            .await
            .unwrap();

        let run = state
            .agent_runs
            .create(metadata::NewAgentRun {
                id: Uuid::new_v4(),
                repo_id,
                system_id: Some(system_id),
                spec_change_id: Some(spec_change_id),
                agent_task_id: Some(task_id),
                repository_change_id: Some(repository_change_id),
                parent_run_id: None,
                subject: "alice".to_string(),
                token_kind: "agent".to_string(),
                harness: "claude".to_string(),
                provider: None,
                model_id: None,
                profile_id: None,
                profile_version: None,
                deployment_id: None,
                deployment_catalog_entity_id: None,
                deployment_version: None,
                model_secret_store: None,
                model_secret_name: None,
                model_secret_version: None,
            })
            .await
            .unwrap();

        // A real worker transitions `created -> running` before it ever
        // does anything else (`AgentRunStatus::can_transition_to` forbids
        // jumping straight to `completed`) -- without this,
        // `report-completion.sh`'s own retry loop just burns through its
        // 10 attempts against a real, correctly-enforced 409 that has
        // nothing to do with this test's own point.
        state.agent_runs.transition(run.id, "alice", metadata::AgentRunStatus::Running, None, None, &metadata::AgentRunUsageReport::default()).await.unwrap();

        let grant = auth::pat::create_agent_scoped(&pool, "alice", "mvp-acceptance-red", None, auth::pat::AgentScope::default()).await.unwrap();
        sqlx::query("UPDATE personal_access_token SET agent_run_id = $2 WHERE id = $1").bind(grant.id).bind(run.id).execute(&pool).await.unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state_for_serve = state.clone();
        tokio::spawn(async move {
            axum::serve(listener, build_app(state_for_serve)).await.unwrap();
        });

        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo/continuity-worker/report-completion.sh");
        let status = tokio::process::Command::new("sh")
            .arg(&script)
            .env("PLATFORM_BASE_URL", format!("http://127.0.0.1:{}", addr.port()))
            .env("PLATFORM_REPOSITORY_ID", repo_id.as_uuid().to_string())
            .env("PLATFORM_AGENT_RUN_ID", run.id.to_string())
            .env("PLATFORM_AGENT_TOKEN", &grant.token)
            .env("PLATFORM_CHECKPOINT_ID", Uuid::new_v4().to_string())
            .env("PLATFORM_WORKSPACE_REF", "refs/heads/main")
            .status()
            .await
            .expect("failed to spawn report-completion.sh");
        assert!(status.success(), "the real completion callback must itself succeed for this to be a meaningful red run");

        let verdict = evaluate(&state, repo_id, repository_change_id, None).await.unwrap();
        assert!(!verdict.accepted(), "a terminal, successful Agent Run alone must never satisfy MVP acceptance: missing = {:?}", verdict.missing);
        assert_eq!(verdict.missing.len(), ALL_ITEMS.len(), "report-completion.sh proves nothing: every item must be missing, got {:?}", verdict.missing);
        for item in ALL_ITEMS {
            assert!(verdict.missing.contains(&item), "{item:?} must be reported missing");
        }
    }

    // evidence-human-kinds REQ-EVK-002: a person's acceptance is a statement in Evidence about the accepted commit. Every test below goes
    // through the platform's own route as a person with a real token; the change is `acceptable_change`, which has every fact the gate asks for.

    /// The spec repository holds the change's files, the way the platform finds them when an acceptance archives the change.
    async fn with_active_change_files(change: &AcceptableChange) {
        let tip = crate::merge_requests::resolve_branch_tip(change.state.git_backend.as_ref(), change.repo_id, "main").await.unwrap();
        let tree = change.state.git_backend.write_tree_with_files(change.repo_id, tip.clone(), &[
            FileOp::Write { path: "openspec/changes/acceptance-gate/proposal.md".to_string(), mode: FileMode::Regular, content: b"## Why\nGate.\n".to_vec() },
            FileOp::Write {
                path: "openspec/changes/acceptance-gate/specs/gate/spec.md".to_string(), mode: FileMode::Regular,
                content: b"## Purpose\n\nThe gate exists.\n\n## ADDED Requirements\n\n### Requirement: Gate\n<!-- id: REQ-GATE-001 -->\nThe system MUST gate.\n".to_vec(),
            },
        ]).await.unwrap();
        let commit = change.state.git_backend.create_commit(change.repo_id, tree, std::slice::from_ref(&tip), Signature { name: "alice".to_string(), email: "alice@platform.invalid".to_string() }, "change files").await.unwrap();
        change.state.git_backend.update_ref(change.repo_id, "refs/heads/main", tip, commit).await.unwrap();
    }

    /// Without a conversation the gate asks for the required scenarios of the change to have passed on the commit.
    async fn with_passed_required_scenario(change: &AcceptableChange) {
        sqlx::query("UPDATE spec_change_delta SET text = text || E'\n<!-- acceptance: required -->'").execute(&change.pool).await.unwrap();
        sqlx::query("INSERT INTO mr_status_check (repo_id, sha, context, status, conclusion, details_json) VALUES ($1, $2, 'acceptance/gate/ci', 'completed', 'success', '{\"scenario_key\": \"gate\"}'::jsonb)")
            .bind(change.repo_id.as_uuid()).bind(&change.commit_sha).execute(&change.pool).await.unwrap();
    }

    async fn conversation_of(change: &AcceptableChange) -> Uuid {
        let session = change.state.conversations.create_session(metadata::NewConversationSession {
            repo_id: change.repo_id, subject: "alice".to_string(), title: Some("acceptance evidence".to_string()), mode: metadata::ConversationMode::Intent,
            intent_sha: Some(change.sha.clone()), spec_sha: Some(change.sha.clone()),
        }).await.unwrap();
        change.state.conversations.append_event(metadata::NewConversationEvent { session_id: session.id, client_event_id: "first".to_string(), kind: "message".to_string(), actor_subject: "alice".to_string(), payload: serde_json::json!({ "text": "build it" }) }).await.unwrap();
        session.id
    }

    async fn post_as_alice(change: &AcceptableChange, uri: String, body: serde_json::Value) -> (axum::http::StatusCode, serde_json::Value) {
        let human = crate::tests::authenticated_as(&change.pool, "alice").await;
        crate::tests::post_json_as(&build_app(change.state.clone()), Some(&human), &uri, body).await
    }

    /// The `human.accepted` statements of the change: subject commit, who produced it, and what it says.
    async fn acceptances_of(change: &AcceptableChange) -> Vec<(String, String, String, serde_json::Value)> {
        sqlx::query_as("SELECT subject_ref, produced_by_kind, produced_by_id, predicate FROM evidence WHERE predicate_type = 'human.accepted' AND repository_change_id = $1 ORDER BY produced_at, id")
            .bind(change.change_id).fetch_all(&change.pool).await.unwrap()
    }

    fn accepted_by_alice(rows: &[(String, String, String, serde_json::Value)], change: &AcceptableChange) {
        assert_eq!(rows.len(), 1, "one acceptance, one statement: {rows:?}");
        let (subject, produced_by_kind, produced_by_id, predicate) = &rows[0];
        assert_eq!(subject, &change.commit_sha, "the statement is about the commit the person accepted");
        assert_eq!((produced_by_kind.as_str(), produced_by_id.as_str()), ("human", "alice"));
        assert_eq!(predicate["author_kind"], "human");
        assert_eq!(predicate["accepted_by"], "alice");
        assert_eq!(predicate["repository_change_id"], change.change_id.to_string());
    }

    #[tokio::test]
    async fn an_acceptance_without_a_conversation_is_a_statement_in_evidence() {
        let change = acceptable_change().await;
        with_active_change_files(&change).await;
        with_passed_required_scenario(&change).await;
        let uri = format!("/repos/{}/changes/{}/acceptance", change.repo_id.as_uuid(), change.change_id);
        let accept = |event: &str| serde_json::json!({ "client_event_id": event, "commit_sha": change.commit_sha });

        let (status, body) = post_as_alice(&change, uri.clone(), accept("accept-1")).await;
        assert_eq!(status, axum::http::StatusCode::CREATED, "{body}");
        accepted_by_alice(&acceptances_of(&change).await, &change);

        let (status, _) = post_as_alice(&change, uri.clone(), accept("accept-1")).await;
        assert_eq!(status, axum::http::StatusCode::OK, "the same request again is a replay");
        let (status, _) = post_as_alice(&change, uri, accept("accept-2")).await;
        assert_eq!(status, axum::http::StatusCode::CREATED, "another request for the same acceptance finds the earlier one");
        assert_eq!(acceptances_of(&change).await.len(), 1, "a repeat of the same acceptance adds no row");
    }

    #[tokio::test]
    async fn an_acceptance_with_a_conversation_is_a_statement_in_evidence() {
        let change = acceptable_change().await;
        with_active_change_files(&change).await;
        let session_id = conversation_of(&change).await;
        let uri = format!("/repos/{}/changes/{}/acceptance", change.repo_id.as_uuid(), change.change_id);
        let accept = |event: &str| serde_json::json!({ "client_event_id": event, "commit_sha": change.commit_sha, "conversation_session_id": session_id, "intent_sha": change.sha, "spec_sha": change.sha });

        let (status, body) = post_as_alice(&change, uri.clone(), accept("accept-1")).await;
        assert_eq!(status, axum::http::StatusCode::CREATED, "{body}");
        accepted_by_alice(&acceptances_of(&change).await, &change);

        let (status, _) = post_as_alice(&change, uri, accept("accept-1")).await;
        assert_eq!(status, axum::http::StatusCode::OK, "the same request again is a replay");
        assert_eq!(acceptances_of(&change).await.len(), 1, "a repeat of the same acceptance adds no row");
    }

    /// The first attempt recorded the acceptance event and stopped before the statement (the event is written by the conversation
    /// store on its own connection). The same request again must leave the statement behind, not return early without it.
    #[tokio::test]
    async fn a_replayed_acceptance_with_a_conversation_completes_a_missing_statement() {
        let change = acceptable_change().await;
        with_active_change_files(&change).await;
        let session_id = conversation_of(&change).await;
        change.state.conversations.append_event(metadata::NewConversationEvent {
            session_id, client_event_id: "accept-1".to_string(), kind: "request".to_string(), actor_subject: "alice".to_string(),
            payload: serde_json::json!({ "action": "acceptance", "repository_change_id": change.change_id, "intent_sha": change.sha, "spec_sha": change.sha, "commit_sha": change.commit_sha }),
        }).await.unwrap();
        assert!(acceptances_of(&change).await.is_empty());

        let uri = format!("/repos/{}/changes/{}/acceptance", change.repo_id.as_uuid(), change.change_id);
        let (status, body) = post_as_alice(&change, uri, serde_json::json!({ "client_event_id": "accept-1", "commit_sha": change.commit_sha, "conversation_session_id": session_id, "intent_sha": change.sha, "spec_sha": change.sha })).await;
        assert_eq!(status, axum::http::StatusCode::OK, "{body}");
        accepted_by_alice(&acceptances_of(&change).await, &change);
    }

    #[tokio::test]
    async fn an_acceptance_action_of_a_conversation_is_a_statement_in_evidence() {
        let change = acceptable_change().await;
        let session_id = conversation_of(&change).await;
        let uri = format!("/repos/{}/conversations/{}/actions", change.repo_id.as_uuid(), session_id);
        let action = |event: &str| serde_json::json!({ "action": "acceptance", "client_event_id": event, "intent_sha": change.sha, "spec_sha": change.sha, "payload": { "repository_change_id": change.change_id, "commit_sha": change.commit_sha } });

        let (status, body) = post_as_alice(&change, uri.clone(), action("accept-1")).await;
        assert_eq!(status, axum::http::StatusCode::CREATED, "{body}");
        accepted_by_alice(&acceptances_of(&change).await, &change);

        let (status, _) = post_as_alice(&change, uri, action("accept-1")).await;
        assert_eq!(status, axum::http::StatusCode::OK, "the same action again is a replay");
        assert_eq!(acceptances_of(&change).await.len(), 1, "a repeat of the same acceptance adds no row");
    }

    /// A refusal is not an acceptance: on every route a missing fact leaves Evidence without the statement.
    #[tokio::test]
    async fn a_refused_acceptance_writes_no_statement() {
        let change = acceptable_change().await;
        with_active_change_files(&change).await;
        let session_id = conversation_of(&change).await;
        sqlx::query("UPDATE mr_status_check SET conclusion = 'failure' WHERE repo_id = $1 AND sha = $2").bind(change.repo_id.as_uuid()).bind(&change.commit_sha).execute(&change.pool).await.unwrap();

        let (status, body) = post_as_alice(&change, format!("/repos/{}/changes/{}/acceptance", change.repo_id.as_uuid(), change.change_id), serde_json::json!({ "client_event_id": "refused-1", "commit_sha": change.commit_sha, "conversation_session_id": session_id, "intent_sha": change.sha, "spec_sha": change.sha })).await;
        assert_eq!(status, axum::http::StatusCode::CONFLICT, "{body}");
        let (status, body) = post_as_alice(&change, format!("/repos/{}/changes/{}/acceptance", change.repo_id.as_uuid(), change.change_id), serde_json::json!({ "client_event_id": "refused-2", "commit_sha": change.commit_sha })).await;
        assert_eq!(status, axum::http::StatusCode::CONFLICT, "{body}");
        let (status, body) = post_as_alice(&change, format!("/repos/{}/conversations/{}/actions", change.repo_id.as_uuid(), session_id), serde_json::json!({ "action": "acceptance", "client_event_id": "refused-3", "intent_sha": change.sha, "spec_sha": change.sha, "payload": { "repository_change_id": change.change_id, "commit_sha": change.commit_sha } })).await;
        assert_eq!(status, axum::http::StatusCode::CONFLICT, "{body}");
        assert!(acceptances_of(&change).await.is_empty(), "no refusal wrote a statement");
    }

    /// The `acceptance` events of a conversation: what a refusal or an agent must not leave behind.
    async fn acceptance_events_of(change: &AcceptableChange, session_id: Uuid) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM conversation_event WHERE session_id = $1 AND payload->>'action' = 'acceptance'")
            .bind(session_id).fetch_one(&change.pool).await.unwrap()
    }

    /// Calls `submit_conversation_action` with an acceptance on the real MCP route, as the holder of `bearer`.
    async fn mcp_acceptance(change: &AcceptableChange, bearer: &str, session_id: Uuid, event: &str) -> serde_json::Value {
        let app = build_app(change.state.clone());
        let sid = crate::tests::mcp_initialize(&app).await;
        crate::tests::mcp_call_tool(&app, &sid, Some(bearer), "submit_conversation_action", serde_json::json!({
            "repo_id": change.repo_id.as_uuid(), "session_id": session_id, "client_event_id": event, "action": "acceptance",
            "intent_sha": change.sha, "spec_sha": change.sha,
            "payload": { "repository_change_id": change.change_id, "commit_sha": change.commit_sha },
        })).await
    }

    async fn bearer_of_alice(change: &AcceptableChange, agent: bool) -> String {
        let issued = if agent { auth::pat::create_agent(&change.pool, "alice", "mcp acceptance agent", None).await } else { auth::pat::create(&change.pool, "alice", "mcp acceptance person", None).await };
        format!("Bearer {}", issued.unwrap().token)
    }

    fn mcp_failed(answer: &serde_json::Value) -> bool {
        answer["error"].is_object() || answer["result"]["isError"] == serde_json::json!(true)
    }

    /// 3a835703: the MCP tool is the same acceptance as the REST action route, not a second, unchecked one. A person's acceptance over MCP is
    /// a statement in Evidence, once for a request and its replays.
    #[tokio::test]
    async fn an_acceptance_over_mcp_is_a_statement_in_evidence() {
        let change = acceptable_change().await;
        let session_id = conversation_of(&change).await;
        let person = bearer_of_alice(&change, false).await;

        let accepted = mcp_acceptance(&change, &person, session_id, "accept-1").await;
        assert!(!mcp_failed(&accepted), "{accepted}");
        accepted_by_alice(&acceptances_of(&change).await, &change);

        let replay = mcp_acceptance(&change, &person, session_id, "accept-1").await;
        assert!(!mcp_failed(&replay), "{replay}");
        assert_eq!(acceptances_of(&change).await.len(), 1, "a repeat of the same acceptance adds no row");
        assert_eq!(acceptance_events_of(&change, session_id).await, 1, "and no second event");
    }

    /// The first attempt wrote the event and stopped before the statement: the same request over MCP leaves the statement behind.
    #[tokio::test]
    async fn a_replayed_acceptance_over_mcp_completes_a_missing_statement() {
        let change = acceptable_change().await;
        let session_id = conversation_of(&change).await;
        change.state.conversations.append_event(metadata::NewConversationEvent {
            session_id, client_event_id: "accept-1".to_string(), kind: "request".to_string(), actor_subject: "alice".to_string(),
            payload: serde_json::json!({ "action": "acceptance", "intent_sha": change.sha, "spec_sha": change.sha, "payload": { "repository_change_id": change.change_id, "commit_sha": change.commit_sha } }),
        }).await.unwrap();
        assert!(acceptances_of(&change).await.is_empty());

        let replay = mcp_acceptance(&change, &bearer_of_alice(&change, false).await, session_id, "accept-1").await;
        assert!(!mcp_failed(&replay), "{replay}");
        accepted_by_alice(&acceptances_of(&change).await, &change);
    }

    /// A refusal over MCP is a refusal: it names the missing fact and leaves neither an event nor a statement.
    #[tokio::test]
    async fn a_refused_acceptance_over_mcp_writes_no_event_and_no_statement() {
        let change = acceptable_change().await;
        let session_id = conversation_of(&change).await;
        sqlx::query("UPDATE mr_status_check SET conclusion = 'failure' WHERE repo_id = $1 AND sha = $2").bind(change.repo_id.as_uuid()).bind(&change.commit_sha).execute(&change.pool).await.unwrap();

        let refused = mcp_acceptance(&change, &bearer_of_alice(&change, false).await, session_id, "refused-1").await;
        assert!(mcp_failed(&refused), "a missing fact refuses the acceptance: {refused}");
        assert!(refused.to_string().contains("missing"), "the refusal names what is missing: {refused}");
        assert_eq!(acceptance_events_of(&change, session_id).await, 0, "a refusal leaves no event");
        assert!(acceptances_of(&change).await.is_empty(), "and no statement");
    }

    /// Only a person accepts a change (REQ-EVK-002): an agent token is refused before any fact is read, even when every fact is there.
    #[tokio::test]
    async fn an_agent_token_cannot_accept_a_change_over_mcp() {
        let change = acceptable_change().await;
        let session_id = conversation_of(&change).await;

        let refused = mcp_acceptance(&change, &bearer_of_alice(&change, true).await, session_id, "agent-1").await;
        assert!(mcp_failed(&refused), "an agent does not accept: {refused}");
        assert_eq!(acceptance_events_of(&change, session_id).await, 0, "an agent leaves no acceptance event");
        assert!(acceptances_of(&change).await.is_empty(), "and no statement");
    }
}
