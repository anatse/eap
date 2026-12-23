//! Merge Request lifecycle API (P2-4, `P2-T3`, `ARCHITECTURE.md` §4.4's ER
//! sketch). The state machine's storage-level guard lives in
//! `metadata::merge_request` (every transition is a CAS-style `UPDATE`);
//! this module owns authorization and the real git work a merge requires —
//! the same split `branch_protection.rs` uses for policy rows versus
//! enforcement.
//!
//! | route | requires |
//! |---|---|
//! | `POST /repos/{id}/merge-requests` | `read` on target **and** source repo |
//! | `GET /repos/{id}/merge-requests` | `read` on the target repo |
//! | `GET /repos/{id}/merge-requests/{mr_id}` | `read` on the target repo |
//! | `PATCH /repos/{id}/merge-requests/{mr_id}` | `write` on the target repo |
//! | `POST .../{mr_id}/close` | `write` on the target repo |
//! | `POST .../{mr_id}/mark-ready` | `write` on the target repo |
//! | `POST .../{mr_id}/merge` | `write` on the target repo |
//! | `POST .../{mr_id}/reviews` | `read` on the target repo |
//! | `GET .../{mr_id}/reviews` | `read` on the target repo |
//! | `GET .../{mr_id}/codeowners` | `read` on the target repo |
//! | `GET .../{mr_id}/diff` | `read` on the target repo |
//! | `GET .../{mr_id}/commits` | `read` on the target repo |
//! | `GET .../{mr_id}/comments` | `read` on the target repo |
//!
//! **P2-5: reviews are `read`-level, not `write`.** Real review tools
//! (GitHub included) let anyone who can *see* a repository approve or
//! request changes on a PR — reviewing is participation, not a
//! structural change to the repository; `write` (needed to merge) is a
//! different, higher bar. `submit_review` upserts on `(mr_id,
//! reviewer_subject)` (`metadata::mr_review`'s own doc) — a caller's
//! later review supersedes their own earlier one, matching GitHub's real
//! semantics. **Counting approvals against `branch_protection.
//! required_approvals` happens here (`GET .../codeowners` and any future
//! caller can read the count); *enforcing* a minimum before allowing a
//! merge does not — that's P2-9's Merge Gate, not this module.**
//!
//! **P2-5: `GET .../codeowners` computes required reviewers live, not
//! from a stored snapshot** — the same `CODEOWNERS`-plus-diff computation
//! GitHub itself redoes on every push to a PR, not a value fixed at MR
//! creation time that could go stale as either side changes. Reads
//! `CODEOWNERS` (checked at the *target* branch's tip, GitHub's own
//! documented lookup order: repo root, then `.github/`, then `docs/`)
//! via the new `GitBackend::read_blob_at_path`, diffs the two branch tips
//! via P2-3's real `diff_tree` (its first caller outside `crates/git`'s
//! own tests — the P2-4 context log entry noted P2-3 wasn't actually used
//! by MR lifecycle yet; it is now), and routes the changed paths through
//! `codeowners::required_reviewers`. Cross-fork MRs need the same
//! `import_ref` step `merge` uses, for the same reason: `diff_tree` is
//! scoped to one `RepoId`, so the source's tip has to be a real object in
//! the target's own store first.
//!
//! **Merge authorization is deliberately `write`, not `admin` — this is
//! the point of a review-mediated merge path.** A raw push straight to a
//! `block_direct_push`-protected branch needs `admin` (§4.4a); merging
//! through this API is the *sanctioned alternative* to that, meant to
//! eventually be gated by approvals + checks + no-conflicts instead of a
//! blanket admin requirement (P2-9's Merge Gate — not built yet). This
//! task does **not** consult `branch_protection` at all: merging here
//! requires the same authority a direct push would need at the `write`
//! level, with no gate beyond "not a draft, no conflicts" until P2-9 adds
//! one. Named here so the gap is visible, not discovered later.
//!
//! **The actual merge, step by step**, using exactly the real
//! `GitBackend` primitives P2-0/P1-7/P2-4 already shipped, no stub:
//! resolve both branch tips (importing the source's tip into the target's
//! own object store first, via `import_ref`, when `source_repo_id !=
//! target_repo_id` — §4.6's cross-fork case), `merge_base`, `merge_trees`
//! (reject on conflict), `create_commit`, then `update_ref` with the
//! *same* CAS semantics a real push's `receive-pack` uses. The ref update
//! is then fed through `outbox::record_push` + `refs::mirror_transaction`
//! directly — the same durability/read-model pipeline a real push's
//! `post-receive`/`reference-transaction` hooks produce — so a merge done
//! through this API is indistinguishable, downstream (audit, webhooks,
//! the `REF` table), from one done by `git push`.
//!
//! **A named, accepted gap, not a silent one.** Between this handler's own
//! initial "must be open, not draft" check and the final
//! `merge_requests.merge_into` call that records the outcome, there is a
//! real (if narrow) race: another request racing to `close` this same MR
//! could win the database update after this handler has already pushed
//! the real merge commit onto `target_branch`. The git-level merge is not
//! rolled back in that case (this handler has no transactional way to
//! "unmerge" a ref update it already made durable via the outbox) — the
//! target branch's history is the authoritative fact; a merge_into
//! failure at that point only means the MR *row* didn't get to record it,
//! logged loudly rather than swallowed. Solving this for real is a
//! distributed-locking concern this task's DoD doesn't ask for.
//!
//! **Stacked pull requests.** `stacked_on_mr_id` (task 8g's own successor
//! backlog item) lets a new MR target another *open* MR's `source_branch`
//! instead of the repo's real trunk. `create_merge_request` derives
//! `target_branch` from the parent when this is set — the client's own
//! `target_branch` is ignored, so the stored link and the actual git base
//! can never drift apart. When the parent MR merges, every *open* MR
//! stacked directly on it is bulk-retargeted onto the parent's own real
//! target (`metadata::MergeRequestRepository::retarget_stacked_children`)
//! — one hop per merge, so a chain telescopes onto the true trunk over
//! successive merges without ever needing a recursive update. A parent
//! that's instead *closed* without merging is left alone — there's no
//! correct new target to pick — the child's own detail view just surfaces
//! the parent's real status, so the abandonment is visible, not silent.

use crate::ai_review_check;
use crate::ai_review_trigger::{AiReviewTriggerDeps, select_tagged_process};
use crate::architecture_conformance_scheduler::mark_dirty;
use crate::authn;
use crate::codeowners;
use crate::events;
use crate::history::CommitInfoResponse;
use crate::outbox;
use crate::refs;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use chrono::{DateTime, Utc};
use common::{Error, Oid, RepoId};
use git::{GitBackend, MergeStrategy, Signature};
use metadata::merge_gate;
use metadata::{
    AgentRunStatus, CheckStatus, DiffSide, MergeRequest, MergeRequestStatus, MrReview,
    PostgresAiReviewRuleRepository, ReviewState,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

fn error_response(e: Error) -> axum::response::Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Error::Conflict(msg) => (StatusCode::CONFLICT, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "merge request API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    id: RepoId,
    action: Action,
) -> Result<auth::Claims, axum::response::Response> {
    let claims = authn::authenticate(state, headers).await?;
    state
        .authorizer
        .enforce(&claims, Resource::Repository(id), action)
        .await
        .map_err(authn::forbidden)?;
    Ok(claims)
}

#[derive(Debug, Serialize)]
pub struct MergeRequestResponse {
    pub id: Uuid,
    pub target_repo_id: Uuid,
    pub target_branch: String,
    pub source_repo_id: Uuid,
    pub source_branch: String,
    pub title: String,
    pub description: String,
    pub tags: Vec<String>,
    pub change_intent: Option<String>,
    pub author_subject: String,
    pub status: &'static str,
    pub is_draft: bool,
    pub merge_commit_oid: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub merged_at: Option<DateTime<Utc>>,
    pub closed_at: Option<DateTime<Utc>>,
    pub stacked_on_mr_id: Option<Uuid>,
}

impl From<MergeRequest> for MergeRequestResponse {
    fn from(mr: MergeRequest) -> Self {
        Self {
            id: mr.id,
            target_repo_id: mr.target_repo_id.as_uuid(),
            target_branch: mr.target_branch,
            source_repo_id: mr.source_repo_id.as_uuid(),
            source_branch: mr.source_branch,
            title: mr.title,
            description: mr.description,
            tags: mr.tags,
            change_intent: mr.change_intent,
            author_subject: mr.author_subject,
            status: mr.status.as_str(),
            is_draft: mr.is_draft,
            merge_commit_oid: mr.merge_commit_oid.map(|o| o.as_str().to_string()),
            created_at: mr.created_at,
            updated_at: mr.updated_at,
            merged_at: mr.merged_at,
            closed_at: mr.closed_at,
            stacked_on_mr_id: mr.stacked_on_mr_id,
        }
    }
}

/// A lightweight nested MR summary for `stacked_on`/`children` on
/// `MergeRequestDetailResponse` — not `MergeRequestResponse` itself
/// (avoids an N+1-friendly temptation to reuse the full shape, and a
/// coincidentally-similar shape isn't the same contract as this
/// codebase's own `CommitInfoResponse`-vs-`IndexedCommitResponse`
/// precedent already establishes).
#[derive(Debug, Serialize)]
pub struct StackedMrSummaryResponse {
    pub id: Uuid,
    pub title: String,
    pub status: &'static str,
    pub source_branch: String,
    pub target_branch: String,
}

/// `GET /repos/{id}/merge-requests/{mr_id}`'s own real response shape —
/// the flat `MergeRequestResponse` plus, when relevant, the parent this MR
/// is stacked on and the MRs stacked on top of it. `list_merge_requests`
/// deliberately keeps returning bare `MergeRequestResponse` (only
/// `stacked_on_mr_id`, no resolved summary) — resolving parent/children
/// for every row in a list would be a real N+1, unlike this single-MR route.
#[derive(Debug, Serialize)]
pub struct MergeRequestDetailResponse {
    #[serde(flatten)]
    pub mr: MergeRequestResponse,
    pub stacked_on: Option<StackedMrSummaryResponse>,
    pub children: Vec<StackedMrSummaryResponse>,
    /// `openspec/changes/mr-mergeability-status`, REQ-CR-001: computed
    /// live by `evaluate_mergeability_for` on every read of this route,
    /// never stored. Not on `list_merge_requests`' bare
    /// `MergeRequestResponse` — the same N+1 reasoning as `stacked_on`/
    /// `children` above, plus a real three-way merge per row would make
    /// the list route pay Р1's git cost on every row instead of one.
    pub mergeability: MergeabilityDecision,
    /// User-reported (2026-09-08): three real, independent repositories
    /// can each carry an MR for the *same* coordinated OpenSpec change
    /// (`open_change_set`'s own real feature), with nothing on the MR
    /// page itself showing that relationship -- a viewer had no way to
    /// tell these MRs were linked at all short of already knowing the
    /// System/change slug and querying `GET
    /// /systems/{id}/spec/changes/{slug}` by hand. `None` for the
    /// overwhelming majority of MRs, which aren't part of any spec
    /// change. Sibling repositories the caller cannot read are silently
    /// omitted, the same per-repo ACL filter `list_repositories` already
    /// applies -- this is a convenience view, not a new disclosure path.
    pub coordinated_change: Option<CoordinatedChangeResponse>,
}

#[derive(Debug, Serialize)]
pub struct CoordinatedChangeResponse {
    pub spec_change_id: Uuid,
    pub system_id: Uuid,
    pub slug: String,
    pub title: Option<String>,
    pub repositories: Vec<CoordinatedRepositoryResponse>,
}

#[derive(Debug, Serialize)]
pub struct CoordinatedRepositoryResponse {
    pub repo_id: Uuid,
    pub repo_path: String,
    pub merge_request_id: Option<Uuid>,
    pub merge_request_title: Option<String>,
    pub merge_request_status: Option<&'static str>,
}

/// Resolves the coordinated OpenSpec change this merge request's own repo
/// change is part of, if any, and the sibling repository/MR pairs sharing
/// that same change -- see `CoordinatedChangeResponse`'s own doc for why
/// this exists. Two hops through `agent_provenance` (the same table
/// `GET .../provenance` already reads): this MR's own row names its
/// `repository_change_id`, which names the `spec_change_id`; every other
/// `repository_change` under that same `spec_change_id` is a sibling, and
/// its own most recent `agent_provenance` row (if any) names its MR.
/// Defensive throughout: any query failure here degrades to `None` rather
/// than failing the whole MR detail read, matching `stacked_on`'s own
/// "nested-summary convenience, never worth a 500" posture on this route.
async fn coordinated_change_for(
    state: &AppState,
    claims: &auth::Claims,
    mr_id: Uuid,
    current_repo_id: RepoId,
) -> Option<CoordinatedChangeResponse> {
    type ChangeRow = (Uuid, Uuid, Uuid, String, Option<String>);
    let (spec_change_id, system_id, _current_repository_change_id, slug, title): ChangeRow =
        sqlx::query_as(
            "SELECT sc.id, sc.system_id, rc.id, sc.slug, sc.title \
         FROM agent_provenance ap \
         JOIN repository_change rc ON rc.id = ap.repository_change_id \
         JOIN spec_change sc ON sc.id = rc.spec_change_id \
         WHERE ap.merge_request_id = $1 \
         ORDER BY ap.created_at DESC LIMIT 1",
        )
        .bind(mr_id)
        .fetch_optional(&state.db_pool)
        .await
        .ok()
        .flatten()?;

    type SiblingRow = (Uuid, String, Option<Uuid>, Option<String>, Option<String>);
    let siblings: Vec<SiblingRow> = sqlx::query_as(
        "SELECT r.id, r.path, sibling_mr.id, sibling_mr.title, sibling_mr.status \
         FROM repository_change rc \
         JOIN repository r ON r.id = rc.repo_id \
         LEFT JOIN LATERAL ( \
             SELECT ap.merge_request_id AS id \
             FROM agent_provenance ap \
             WHERE ap.repository_change_id = rc.id AND ap.merge_request_id IS NOT NULL \
             ORDER BY ap.created_at DESC LIMIT 1 \
         ) latest_provenance ON true \
         LEFT JOIN merge_request sibling_mr ON sibling_mr.id = latest_provenance.id \
         WHERE rc.spec_change_id = $1 AND r.id != $2 \
         ORDER BY r.path",
    )
    .bind(spec_change_id)
    .bind(current_repo_id.as_uuid())
    .fetch_all(&state.db_pool)
    .await
    .ok()?;

    let mut repositories = Vec::with_capacity(siblings.len());
    for (repo_id, repo_path, merge_request_id, merge_request_title, merge_request_status) in
        siblings
    {
        if state
            .authorizer
            .enforce(
                claims,
                Resource::Repository(RepoId::new(repo_id)),
                Action::Read,
            )
            .await
            .is_err()
        {
            continue;
        }
        repositories.push(CoordinatedRepositoryResponse {
            repo_id,
            repo_path,
            merge_request_id,
            merge_request_title,
            merge_request_status: merge_request_status
                .and_then(|s| MergeRequestStatus::parse(&s).ok())
                .map(|s| s.as_str()),
        });
    }
    if repositories.is_empty() {
        return None;
    }
    Some(CoordinatedChangeResponse {
        spec_change_id,
        system_id,
        slug,
        title,
        repositories,
    })
}

fn stacked_summary(mr: &MergeRequest) -> StackedMrSummaryResponse {
    StackedMrSummaryResponse {
        id: mr.id,
        title: mr.title.clone(),
        status: mr.status.as_str(),
        source_branch: mr.source_branch.clone(),
        target_branch: mr.target_branch.clone(),
    }
}

#[derive(Debug, Deserialize)]
pub struct CreateMergeRequestRequest {
    pub source_repo_id: Uuid,
    pub source_branch: String,
    pub target_branch: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub change_intent: Option<String>,
    #[serde(default)]
    pub draft: bool,
    /// When set, `target_branch` above is ignored and computed instead
    /// from the referenced (must be `open`, must live in this same repo)
    /// merge request's own `source_branch` — see this module's own
    /// "Stacked pull requests" doc paragraph.
    #[serde(default)]
    pub stacked_on_mr_id: Option<Uuid>,
}

/// Resolves `branch_name`'s tip commit inside `repo_id`, or a clear
/// `InvalidInput` naming the branch — shared by creation (both branches
/// must exist to open a real MR against them) and the merge handler
/// below. `pub(crate)`: NF-24's own automatic-trigger consumer
/// (`apps/server::verify_trigger`) needs the identical real resolution
/// this module already has, not a fourth hand-copied version (this
/// crate already carries one necessary duplicate of this exact shape in
/// `crates/agentgw`, across the crate boundary that one can't avoid —
/// no reason to add a second, avoidable one inside this same crate).
pub(crate) async fn resolve_branch_tip(
    git_backend: &dyn GitBackend,
    repo_id: RepoId,
    branch_name: &str,
) -> Result<Oid, Error> {
    let refs = git_backend.list_refs(repo_id).await?;
    let ref_name = format!("refs/heads/{branch_name}");
    refs.into_iter()
        .find(|r| r.name == ref_name)
        .map(|r| r.target)
        .ok_or_else(|| {
            Error::InvalidInput(format!(
                "branch {branch_name:?} does not exist in repository {repo_id}"
            ))
        })
}

/// `NF-18`: outbox-backed, not a direct synchronous Kafka publish (the
/// exact PFIX-4 Finding 3 dual-write shape `outbox.rs`'s own module doc
/// warns against). **Not composed in the same Postgres transaction as
/// the MR's own insert/update** — unlike `outbox::record_event`'s own
/// named NF-17 test, which proves that composability is possible when a
/// caller holds its own transaction — because `MergeRequestRepository`
/// (a `crates/metadata` trait spanning many callers, not just this
/// module) doesn't expose one across the crate boundary. Two sequential
/// statements outside a shared transaction is a real, narrower gap than
/// PFIX-4's own (a window where the MR mutation lands but the event
/// doesn't, versus PFIX-4's "doesn't happen at all on a Kafka hiccup") —
/// named honestly here rather than silently accepted. Logged, not
/// propagated: the MR mutation already succeeded by the time this runs.
async fn publish_mr_opened(state: &AppState, mr: &MergeRequest) {
    let payload = events::MergeRequestOpened {
        mr_id: mr.id.to_string(),
        target_repo_id: mr.target_repo_id.to_string(),
        target_branch: mr.target_branch.clone(),
        source_repo_id: mr.source_repo_id.to_string(),
        source_branch: mr.source_branch.clone(),
    };
    let value = serde_json::to_value(&payload)
        .expect("MergeRequestOpened always serializes to a valid JSON value");
    if let Err(e) = outbox::record_event(
        &state.db_pool,
        mr.target_repo_id.as_uuid(),
        events::MERGE_REQUEST_OPENED_TOPIC,
        &mr.id.to_string(),
        &value,
    )
    .await
    {
        tracing::error!(error = %e, mr_id = %mr.id, "merge request opened but failed to record its outbox event");
    }
}

/// See `publish_mr_opened`'s own doc — same outbox-backed, non-transactional
/// shape, shared by every state-changing transition after creation.
async fn publish_mr_updated(state: &AppState, mr: &MergeRequest) {
    let payload = events::MergeRequestUpdated {
        mr_id: mr.id.to_string(),
        repo_id: mr.target_repo_id.to_string(),
        status: mr.status.as_str().to_string(),
    };
    let value = serde_json::to_value(&payload)
        .expect("MergeRequestUpdated always serializes to a valid JSON value");
    if let Err(e) = outbox::record_event(
        &state.db_pool,
        mr.target_repo_id.as_uuid(),
        events::MERGE_REQUEST_UPDATED_TOPIC,
        &mr.id.to_string(),
        &value,
    )
    .await
    {
        tracing::error!(error = %e, mr_id = %mr.id, "merge request updated but failed to record its outbox event");
    }
}

/// `agent-task-orchestration` task 3.2 (design.md, Развилка 8): published
/// alongside [`publish_mr_updated`] from `mark_ready` only -- not
/// `close`/`merge`/title-description edits, which also go through
/// `MERGE_REQUEST_UPDATED_TOPIC` but never carry this one.
async fn review_requested_context(
    state: &AppState,
    mr: &MergeRequest,
) -> Option<events::ReviewRequestedContext> {
    type ChangeRow = (Uuid, Uuid, Uuid, String, Option<String>);
    let (system_id, spec_change_id, repository_change_id, change_slug, change_title): ChangeRow = sqlx::query_as(
        "SELECT sc.system_id, sc.id, rc.id, sc.slug, sc.title          FROM agent_provenance ap          JOIN repository_change rc ON rc.id = ap.repository_change_id          JOIN spec_change sc ON sc.id = rc.spec_change_id          WHERE ap.merge_request_id = $1 AND rc.repo_id = $2          ORDER BY ap.created_at DESC LIMIT 1",
    )
    .bind(mr.id)
    .bind(mr.target_repo_id.as_uuid())
    .fetch_optional(&state.db_pool)
    .await
    .ok()
    .flatten()?;

    type RequirementRow = (String, String, String, String, String);
    let requirements: Vec<RequirementRow> = match sqlx::query_as(
        "SELECT capability_key, requirement_key, operation, name, text          FROM spec_change_delta WHERE spec_change_id = $1 ORDER BY position",
    )
    .bind(spec_change_id)
    .fetch_all(&state.db_pool)
    .await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(%error, mr_id = %mr.id, "failed to read review-requested change requirements");
            return None;
        }
    };

    type TaskRow = (Uuid, Option<String>, Option<String>, String, bool);
    let tasks: Vec<TaskRow> = match sqlx::query_as(
        "SELECT t.id, t.section, t.number, t.text, COALESCE(at_done.all_done, false)          FROM spec_change_task t          LEFT JOIN (              SELECT spec_change_task_id, bool_and(status = 'done') AS all_done              FROM agent_task WHERE spec_change_task_id IS NOT NULL              GROUP BY spec_change_task_id          ) at_done ON at_done.spec_change_task_id = t.id          WHERE t.spec_change_id = $1 ORDER BY t.position",
    )
    .bind(spec_change_id)
    .fetch_all(&state.db_pool)
    .await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(%error, mr_id = %mr.id, "failed to read review-requested change tasks");
            return None;
        }
    };

    Some(events::ReviewRequestedContext {
        system_id: system_id.to_string(),
        spec_change_id: spec_change_id.to_string(),
        repository_change_id: repository_change_id.to_string(),
        change_slug,
        change_title,
        requirements: requirements
            .into_iter()
            .map(|(capability_key, requirement_key, operation, name, text)| {
                events::ReviewRequestedRequirement {
                    capability_key,
                    requirement_key,
                    operation,
                    name,
                    text,
                }
            })
            .collect(),
        tasks: tasks
            .into_iter()
            .map(
                |(id, section, number, text, done)| events::ReviewRequestedTask {
                    id: id.to_string(),
                    section,
                    number,
                    text,
                    done,
                },
            )
            .collect(),
    })
}

/// `agent-task-orchestration` task 3.2/6.1: the outbox payload carries
/// enough OpenSpec context for the reviewer to create its own Agent Run and
/// Context Pack. The pack is never pre-created under another run.
async fn publish_review_requested(state: &AppState, mr: &MergeRequest) {
    let payload = events::ReviewRequested {
        mr_id: mr.id.to_string(),
        repo_id: mr.target_repo_id.to_string(),
        title: mr.title.clone(),
        source_branch: mr.source_branch.clone(),
        target_branch: mr.target_branch.clone(),
        author_subject: mr.author_subject.clone(),
        occurred_at: mr.updated_at.to_rfc3339(),
        context: review_requested_context(state, mr).await,
    };
    let value = serde_json::to_value(&payload)
        .expect("ReviewRequested always serializes to a valid JSON value");
    if let Err(e) = outbox::record_event(
        &state.db_pool,
        mr.target_repo_id.as_uuid(),
        events::REVIEW_REQUESTED_TOPIC,
        &mr.id.to_string(),
        &value,
    )
    .await
    {
        tracing::error!(error = %e, mr_id = %mr.id, "merge request marked ready but failed to record its review-requested outbox event");
    }
}

pub async fn create_merge_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<CreateMergeRequestRequest>,
) -> impl IntoResponse {
    let target_repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, target_repo_id, Action::Read).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let source_repo_id = RepoId::new(req.source_repo_id);
    // A second, independent authorization check on the *source* repo --
    // opening an MR must never let a caller who can only read the target
    // learn about (or propose merging from) a source repo they can't
    // otherwise see. Same two-check shape `repos::fork_repo` already uses
    // for source vs. target.
    if let Err(response) = authorize(&state, &headers, source_repo_id, Action::Read).await {
        return response;
    }

    if req.title.is_empty() {
        return error_response(Error::InvalidInput("title must not be empty".to_string()));
    }
    if req.source_branch.is_empty() {
        return error_response(Error::InvalidInput(
            "source_branch must not be empty".to_string(),
        ));
    }

    // Stacking: `target_branch` is derived from the parent MR, not taken
    // from the client, so the stored link and the actual git base can
    // never drift apart. See this module's own "Stacked pull requests"
    // doc paragraph.
    let target_branch: String = match req.stacked_on_mr_id {
        Some(parent_id) => {
            let parent = match state.merge_requests.get(parent_id).await {
                Ok(p) => p,
                Err(e) => return error_response(e),
            };
            if parent.status != MergeRequestStatus::Open {
                return error_response(Error::Conflict(format!(
                    "cannot stack a new merge request on {parent_id} because it is not open (status: {})",
                    parent.status.as_str()
                )));
            }
            if parent.source_repo_id != target_repo_id {
                return error_response(Error::InvalidInput(format!(
                    "stacked_on_mr_id {parent_id}'s source branch lives in a different repository -- open the new merge request against that repository instead"
                )));
            }
            // A cross-fork parent (its own *target* lives in a third
            // repo): resolving `stacked_on` on the child's own detail
            // view will expose that parent's title/branch, so the caller
            // needs `Read` on it too -- otherwise a child MR's detail
            // page could leak a repo the caller never got standing on.
            if parent.target_repo_id != target_repo_id
                && let Err(response) =
                    authorize(&state, &headers, parent.target_repo_id, Action::Read).await
            {
                return response;
            }
            parent.source_branch.clone()
        }
        None => {
            if req.target_branch.is_empty() {
                return error_response(Error::InvalidInput(
                    "target_branch must not be empty".to_string(),
                ));
            }
            req.target_branch.clone()
        }
    };
    if source_repo_id == target_repo_id && req.source_branch == target_branch {
        return error_response(Error::InvalidInput(
            "source and target cannot be the same branch of the same repository".to_string(),
        ));
    }

    if let Err(e) =
        resolve_branch_tip(state.git_backend.as_ref(), target_repo_id, &target_branch).await
    {
        return error_response(e);
    }
    let source_sha = match resolve_branch_tip(
        state.git_backend.as_ref(),
        source_repo_id,
        &req.source_branch,
    )
    .await
    {
        Ok(sha) => sha,
        Err(e) => return error_response(e),
    };

    let change_intent = req
        .change_intent
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if change_intent.is_some_and(|value| value.len() > 128) {
        return error_response(Error::InvalidInput(
            "change_intent must be at most 128 bytes".to_owned(),
        ));
    }

    match state
        .merge_requests
        .create_with_tags(
            Uuid::new_v4(),
            target_repo_id,
            &target_branch,
            source_repo_id,
            &req.source_branch,
            &req.title,
            &req.description,
            &claims.subject,
            req.draft,
            req.stacked_on_mr_id,
            &req.tags,
            change_intent,
        )
        .await
    {
        Ok(mr) => {
            tracing::info!(actor = %claims.subject, mr_id = %mr.id, target_repo_id = %target_repo_id, source_repo_id = %source_repo_id, "merge request opened");
            publish_mr_opened(&state, &mr).await;
            mark_source_branch_dirty_for_conformance(
                &state,
                source_repo_id,
                &req.source_branch,
                &source_sha,
            )
            .await;
            seed_requested_reviewers_from_repo_defaults(&state, mr.id, target_repo_id).await;
            (StatusCode::CREATED, Json(MergeRequestResponse::from(mr))).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// User-reported live bug: a merge request opened the normal way (push
/// the branch, *then* open the MR from the UI) never became mergeable --
/// `architecture/conformance`'s own `GET .../{mr_id}` reason stayed "a
/// required check has not reported a result" forever, for every MR, with
/// no way to tell which check or why.
///
/// Root cause: `architecture_conformance_trigger.rs::handle` is the
/// *only* call site of `architecture_conformance_scheduler::mark_dirty`
/// -- and it runs once, synchronously with the push itself. At that
/// moment this MR does not exist yet (the real workflow is push-then-open,
/// never the reverse), so its own `find_open_by_source` lookup finds
/// nothing and the branch is never marked dirty. Opening the MR itself
/// emits no new `RepositoryUpdated` event (it's a metadata-only write, no
/// ref changes) -- so there was never a second chance for the branch to
/// be reconsidered. `architecture_conformance_scheduler::run_once`'s own
/// periodic sweep does not fill this gap either: it only ever re-checks
/// each bound repo's *default* branch tip, never a feature branch, so no
/// amount of waiting resolves this on its own.
///
/// The fix mirrors the trigger's own real logic (`mark_dirty`, same
/// scheduler module) at the one other moment a branch gains an "audience"
/// worth checking: right here, when an MR is actually opened against it.
/// `spawn_debounce_flusher`'s existing 3s tick + 2s coalesce window then
/// picks it up almost immediately -- no code path change needed in the
/// scheduler itself. Best-effort: a failure here must not fail MR
/// creation (the MR is already committed) -- the next real push to this
/// branch, or a future retry of this same gap, still has a path to
/// resolve it; logged so it's visible rather than silently repeating
/// this exact bug on this MR forever.
async fn mark_source_branch_dirty_for_conformance(
    state: &AppState,
    source_repo_id: RepoId,
    source_branch: &str,
    source_sha: &Oid,
) {
    match state.architecture.get_model(source_repo_id).await {
        Ok(None) => {} // not a bound repo -- same "nothing to check" posture as the trigger's own doc
        Ok(Some(_)) => {
            if let Err(e) = mark_dirty(
                &state.db_pool,
                source_repo_id,
                source_branch,
                source_sha.as_str(),
            )
            .await
            {
                tracing::error!(error = %e, repo_id = %source_repo_id, branch = %source_branch, "failed to mark newly-opened MR's source branch dirty for architecture conformance");
            }
        }
        Err(e) => {
            tracing::error!(error = %e, repo_id = %source_repo_id, "failed to check whether repo is bound to an architecture model while opening a merge request")
        }
    }
}

/// Backlog item 4 (tasks/impove_05_09.md): a newly-opened
/// merge request starts with every one of its *target* repo's default
/// reviewers already on its own requested-reviewer list -- scoped to
/// `target_repo_id`, not `source_repo_id` (the same repo `branch_protection`'s
/// own `required_approvals`/`required_check_contexts` are scoped to,
/// since reviewers are a property of "who reviews changes landing in
/// this repo," not of wherever the change happened to be authored --
/// relevant for a cross-fork MR, where the two repos differ). Best-effort,
/// same posture as `mark_source_branch_dirty_for_conformance` right
/// above: a failure here must not fail MR creation, which has already
/// succeeded by the time this runs.
async fn seed_requested_reviewers_from_repo_defaults(
    state: &AppState,
    mr_id: Uuid,
    target_repo_id: RepoId,
) {
    let defaults = match state.repo_default_reviewers.list(target_repo_id).await {
        Ok(defaults) => defaults,
        Err(e) => {
            tracing::error!(error = %e, repo_id = %target_repo_id, mr_id = %mr_id, "failed to read repo default reviewers while opening a merge request");
            return;
        }
    };
    for subject in defaults {
        if let Err(e) = state.mr_requested_reviewers.add(mr_id, &subject).await {
            tracing::error!(error = %e, mr_id = %mr_id, subject = %subject, "failed to seed a default reviewer onto a newly-opened merge request");
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct ListMergeRequestsQuery {
    pub status: Option<String>,
}

pub async fn list_merge_requests(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<ListMergeRequestsQuery>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    let status = match query.status.as_deref() {
        Some(s) => match MergeRequestStatus::parse(s) {
            Ok(s) => Some(s),
            Err(_) => {
                return error_response(Error::InvalidInput(format!(
                    "unknown status {s:?} (expected open, merged, or closed)"
                )));
            }
        },
        None => None,
    };
    match state
        .merge_requests
        .list_for_target_repo(repo_id, status)
        .await
    {
        Ok(mrs) => Json(
            mrs.into_iter()
                .map(MergeRequestResponse::from)
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => error_response(e),
    }
}

/// Fetches the MR and confirms it actually belongs to `repo_id` — without
/// this, an authenticated caller with `read`/`write` on *any* repo could
/// reach any other repo's MR just by guessing a `mr_id`, the same
/// cross-tenant hole `webhooks::list_deliveries` already closes for its
/// own resource.
async fn get_owned(state: &AppState, repo_id: RepoId, mr_id: Uuid) -> Result<MergeRequest, Error> {
    let mr = state.merge_requests.get(mr_id).await?;
    if mr.target_repo_id != repo_id {
        return Err(Error::NotFound(format!(
            "merge request {mr_id} on repo {repo_id}"
        )));
    }
    Ok(mr)
}

pub async fn get_merge_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Read).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let mr = match get_owned(&state, repo_id, mr_id).await {
        Ok(mr) => mr,
        Err(e) => return error_response(e),
    };
    // Defensive `None` on any error resolving the parent: the FK
    // guarantees the row exists, but a detail read should never 500 over
    // this nested-summary convenience.
    let stacked_on = match mr.stacked_on_mr_id {
        Some(parent_id) => state
            .merge_requests
            .get(parent_id)
            .await
            .ok()
            .as_ref()
            .map(stacked_summary),
        None => None,
    };
    let children = match state.merge_requests.list_children(mr.id).await {
        Ok(rows) => rows.iter().map(stacked_summary).collect(),
        Err(e) => return error_response(e),
    };
    // REQ-CR-001: live on every read, never stored -- see
    // `evaluate_mergeability_for`'s own doc.
    let mergeability = match evaluate_mergeability_for(&state, &mr).await {
        Ok(decision) => decision,
        Err(e) => return error_response(e),
    };
    let coordinated_change = coordinated_change_for(&state, &claims, mr.id, repo_id).await;
    Json(MergeRequestDetailResponse {
        mr: MergeRequestResponse::from(mr),
        stacked_on,
        children,
        mergeability,
        coordinated_change,
    })
    .into_response()
}

#[derive(Debug, Deserialize)]
pub struct UpdateMergeRequestRequest {
    pub title: Option<String>,
    pub description: Option<String>,
    pub tags: Option<Vec<String>>,
}

pub async fn update_merge_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<UpdateMergeRequestRequest>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(e) = get_owned(&state, repo_id, mr_id).await {
        return error_response(e);
    }
    if req.title.as_deref() == Some("") {
        return error_response(Error::InvalidInput("title must not be empty".to_string()));
    }
    match state
        .merge_requests
        .update_fields_with_tags(
            mr_id,
            req.title.as_deref(),
            req.description.as_deref(),
            req.tags.as_deref(),
        )
        .await
    {
        Ok(mr) => {
            tracing::info!(actor = %claims.subject, mr_id = %mr_id, "merge request updated");
            publish_mr_updated(&state, &mr).await;
            Json(MergeRequestResponse::from(mr)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// NF-5 (`tasks/new_features_plan.md`, §3.3): best-effort update of the
/// `agent_provenance` row `crates/agentgw::open_merge_request` wrote for
/// this MR (that tool's own doc: `resource_ref` is the MR id as text) --
/// turns "what fraction of agent-opened MRs merge as-is / get closed"
/// from a claim into a real query. A no-op, not an error, when this MR
/// was never opened through the Agent Gateway (the `UPDATE` simply
/// matches zero rows). Logged, not propagated, on failure -- the real
/// merge/close already succeeded by the time this runs, the same
/// "the action already happened, a provenance-write failure doesn't
/// undo it" reasoning `crates/agentgw::record_provenance` itself
/// already follows. **`outcome`'s own `CHECK` (`0029`) also accepts
/// `'reverted'`, but no revert feature exists anywhere in this codebase
/// yet -- named honestly as real, separate, deferred scope, not
/// attempted here.**
async fn record_provenance_outcome(db_pool: &sqlx::PgPool, mr_id: Uuid, outcome: &str) {
    if let Err(e) =
        sqlx::query("UPDATE agent_provenance SET outcome = $1, outcome_at = now() WHERE action = 'open_merge_request' AND resource_ref = $2")
            .bind(outcome)
            .bind(mr_id.to_string())
            .execute(db_pool)
            .await
    {
        tracing::error!(error = %e, mr_id = %mr_id, outcome, "failed to update the agent_provenance outcome for this merge request");
    }
}

/// User-reported (2026-09): an agent run that opens a merge request and
/// transitions itself to `waiting_feedback`/`waiting_human` to await a
/// reviewer has nothing that ever brings it back once that review
/// actually happens through the web UI, as opposed to the same agent's
/// own MCP session polling and transitioning itself -- confirmed live
/// via a real audit: every `waiting_feedback` run on the dogfood repo
/// had its own merge request already merged, forever. Runs after both
/// `merge_one` and `close_merge_request`, right alongside
/// `record_provenance_outcome` above (same "the real action already
/// happened, this is bookkeeping" posture, best-effort/log-and-continue).
///
/// A run only completes once *none* of its own linked merge requests
/// (`agent_provenance.resource_ref` for its own `open_merge_request`
/// actions) are still open -- one run can coordinate several (a
/// cross-repo change set), and completing on the first of several to
/// land would be premature.
///
/// `WaitingFeedback` has no direct edge to `Completed` in the state
/// machine (`metadata::AgentRunStatus::can_transition_to`'s own
/// "feedback loop" design, see its `lifecycle_allows_feedback_loop_and_
/// rejects_terminal_reopen` test: feedback resumes the run, it doesn't
/// finish it by itself) -- reconciliation states the truth in two real,
/// recorded transitions (waiting_feedback -> running -> completed), not
/// a shortcut edge added just for this one caller. `WaitingHuman` already
/// allows a direct edge to `Completed`, so that path is one hop.
///
/// Both transitions are called with the run's own `subject` (`transition`
/// enforces the caller is the run's owner) -- this is the platform
/// reacting on the owner's behalf to an external signal (the review the
/// run was itself waiting on), not a new privileged bypass of that check.
async fn reconcile_agent_runs_waiting_on(state: &AppState, mr_id: Uuid) {
    let run_ids: Vec<Uuid> = match sqlx::query_scalar(
        "SELECT DISTINCT agent_run_id FROM agent_provenance WHERE action = 'open_merge_request' AND resource_ref = $1 AND agent_run_id IS NOT NULL",
    )
    .bind(mr_id.to_string())
    .fetch_all(&state.db_pool)
    .await
    {
        Ok(ids) => ids,
        Err(e) => {
            tracing::error!(error = %e, mr_id = %mr_id, "failed to look up agent runs linked to this merge request for reconciliation");
            return;
        }
    };
    for run_id in run_ids {
        reconcile_one_agent_run(state, run_id).await;
    }
}

async fn reconcile_one_agent_run(state: &AppState, run_id: Uuid) {
    let run = match state.agent_runs.get(run_id).await {
        Ok(run) => run,
        Err(e) => {
            tracing::error!(error = %e, run_id = %run_id, "failed to load agent run for merge-request reconciliation");
            return;
        }
    };
    if !matches!(
        run.status,
        AgentRunStatus::WaitingFeedback | AgentRunStatus::WaitingHuman
    ) {
        return;
    }

    let still_open: i64 = match sqlx::query_scalar(
        "SELECT count(*) FROM merge_request WHERE status = 'open' AND id::text IN (SELECT resource_ref FROM agent_provenance WHERE agent_run_id = $1 AND action = 'open_merge_request')",
    )
    .bind(run_id)
    .fetch_one(&state.db_pool)
    .await
    {
        Ok(count) => count,
        Err(e) => {
            tracing::error!(error = %e, run_id = %run_id, "failed to check this run's own merge requests' status for reconciliation");
            return;
        }
    };
    if still_open > 0 {
        return;
    }

    let subject = run.subject.clone();
    let resumed = if run.status == AgentRunStatus::WaitingFeedback {
        match state
            .agent_runs
            .transition(run_id, &subject, AgentRunStatus::Running, Some("Feedback received: every merge request this run opened reached a terminal state."), None, &metadata::AgentRunUsageReport::default())
            .await
        {
            Ok(r) => r,
            Err(e) => {
                tracing::error!(error = %e, run_id = %run_id, "failed to auto-resume agent run from waiting_feedback during merge-request reconciliation");
                return;
            }
        }
    } else {
        run
    };
    if let Err(e) = state
        .agent_runs
        .transition(run_id, &resumed.subject, AgentRunStatus::Completed, Some("Auto-completed: every merge request this run opened has reached a terminal state (merged/closed)."), Some("completed"), &metadata::AgentRunUsageReport::default())
        .await
    {
        tracing::error!(error = %e, run_id = %run_id, "failed to auto-complete agent run during merge-request reconciliation");
    }
}

/// Gathers the Merge Gate's real inputs for one merge request — required
/// check state at the source tip, the effective branch-protection rule for
/// the target, and this MR's own reviews — and returns the gate's decision.
///
/// **Shared deliberately between the merge path and change-set readiness
/// (task 1.3 of `openspec/changes/cross-repo-change-set`) rather than
/// duplicated.** A second copy of "may this merge?" is exactly how a set's
/// answer drifts from the real gate's, and the drift that matters is the
/// dangerous direction: a set reporting itself ready while the gate would
/// refuse every one of its merge requests. `has_conflict` is `false` here
/// for the same reason it is on the merge path — see `merge_gate`'s own
/// module doc.
pub(crate) async fn evaluate_merge_gate_for(
    state: &AppState,
    mr: &MergeRequest,
) -> Result<merge_gate::GateDecision, Error> {
    let source_tip_for_gate = resolve_branch_tip(
        state.git_backend.as_ref(),
        mr.source_repo_id,
        &mr.source_branch,
    )
    .await?;
    // `list_effective_rules`, not `list_rules`: an org-level default's own
    // `required_approvals`/`required_human_approvals` govern the Merge
    // Gate here too, unless this repo declares its own rule for the
    // identical pattern (backlog item 6).
    let rules = state
        .branch_protection
        .list_effective_rules(mr.target_repo_id)
        .await?;
    let target_ref_name_for_gate = format!("refs/heads/{}", mr.target_branch);
    let matched_rule = metadata::matching_rule(&rules, &target_ref_name_for_gate);
    let required_check_contexts = matched_rule
        .map(|rule| rule.required_check_contexts.as_slice())
        .unwrap_or(&[]);
    let mut checks = state
        .check_runs
        .list_check_runs(mr.source_repo_id, &source_tip_for_gate)
        .await?;
    if required_check_contexts
        .iter()
        .any(|context| context == crate::spec_traceability::TRACEABILITY_CHECK_CONTEXT)
    {
        let projection = crate::line_check_projection::for_merge_request(
            &state.db_pool,
            mr.id,
            mr.source_repo_id,
            &source_tip_for_gate,
            &target_ref_name_for_gate,
            crate::spec_traceability::TRACEABILITY_CHECK_CONTEXT,
        )
        .await?;
        if projection.applicable {
            checks.retain(|check| {
                check.context != crate::spec_traceability::TRACEABILITY_CHECK_CONTEXT
            });
            if let Some(check) = projection.check {
                checks.push(check);
            }
        }
    }
    let ai_required = required_check_contexts
        .iter()
        .any(|context| context == ai_review_check::REQUIRED_CONTEXT);
    let expected = if ai_required {
        let ai_rules = PostgresAiReviewRuleRepository::new(state.db_pool.clone());
        if mr.status == MergeRequestStatus::Open {
                let target_tip = resolve_branch_tip(
                    state.git_backend.as_ref(),
                    mr.target_repo_id,
                    &mr.target_branch,
                )
                .await?;
                let base = state
                    .git_backend
                    .merge_base(
                        mr.target_repo_id,
                        target_tip,
                        source_tip_for_gate.clone(),
                        None,
                    )
                    .await?;
                let generation: Option<i64> = sqlx::query_scalar(
                    "SELECT generation FROM ai_review_generation WHERE repo_id = $1 AND mr_id = $2",
                )
                .bind(mr.target_repo_id.as_uuid())
                .bind(mr.id)
                .fetch_optional(&state.db_pool)
                .await
                .map_err(|error| {
                    Error::Other(format!(
                        "failed to read current AI review generation: {error}"
                    ))
                })?;
                        let deps = AiReviewTriggerDeps {
                            rules: &ai_rules,
                            check_runs: state.check_runs.as_ref(),
                            merge_requests: state.merge_requests.as_ref(),
                            git_backend: state.git_backend.as_ref(),
                            metadata: state.metadata.as_ref(),
                            organizations: state.organizations.as_ref(),
                        };
                        select_tagged_process(&deps, mr.target_repo_id, &mr.tags)
                            .await
                            .map_err(Error::Other)?
                .map(|(process, tag)| ai_review_check::Expected {
                        head_sha: source_tip_for_gate.to_string(),
                        base_sha: base.to_string(),
                    trigger_mode: metadata::AiReviewTriggerMode::Tags,
                        selected_tag: Some(tag),
                    process_id: Some(process.id),
                    process_version: Some(process.version),
                        generation,
                })
        } else {
            None
        }
    } else {
        None
    };
    let mut gate_checks = ai_review_check::for_merge_gate(
        &checks,
        mr.id,
        &mr.tags,
        expected,
        required_check_contexts,
    );
    if let Some(review) = gate_checks.iter_mut().find(|check| {
        check.context == ai_review_check::REQUIRED_CONTEXT
            && check.status == CheckStatus::Completed
            && matches!(
                check
                    .details
                    .get("outcome")
                    .and_then(serde_json::Value::as_str),
                Some("completed" | "passed" | "findings")
            )
    }) {
        let failures = ai_review_check::scenario_failures(
            &state.db_pool,
            mr.source_repo_id,
            source_tip_for_gate.as_str(),
        )
        .await?;
        review.conclusion = Some(if failures.is_empty() {
            metadata::CheckConclusion::Success
        } else {
            metadata::CheckConclusion::Failure
        });
        if let Some(details) = review.details.as_object_mut() {
            details.insert("blocking_evidence".into(), serde_json::json!(failures));
        }
    } else if let Some(review) = gate_checks.iter_mut().find(|check| {
        check.context == ai_review_check::REQUIRED_CONTEXT && check.status == CheckStatus::Completed
    }) {
        review.conclusion = Some(metadata::CheckConclusion::Failure);
    }
    let now = Utc::now();
    let check_state =
        merge_gate::aggregate_required_check_state(&gate_checks, required_check_contexts, now);
    // Backlog item 7 (tasks/impove_05_09.md, user-reported): name the
    // specific required context(s) responsible, not just "a required
    // check is failing" with no way to tell which one out of several.
    let blocking_check_contexts =
        merge_gate::blocking_check_contexts(&gate_checks, required_check_contexts, now);
    let required_approvals = matched_rule.map(|r| r.required_approvals).unwrap_or(0);
    let required_human_approvals = matched_rule
        .map(|r| r.required_human_approvals)
        .unwrap_or(0);
    let reviews = state.mr_reviews.list_reviews(mr.id).await?;
    let approvals_satisfied = metadata::required_approvals_satisfied(&reviews, required_approvals);
    let human_approvals_satisfied =
        metadata::required_human_approvals_satisfied(&reviews, required_human_approvals);

    let mut decision = merge_gate::evaluate(
        check_state,
        approvals_satisfied,
        human_approvals_satisfied,
        false,
        &blocking_check_contexts,
    );

    // REQ-UVE-011 (EE-1 task 3.2): the authoritative per-obligation
    // explanation, assembled here — the one evaluator — from the same
    // facts each gate layer already used for its reason string. MCP reads
    // this through the injected `ServerAuthoritativeMergeGate`, so both
    // surfaces explain the same decision identically.
    decision.obligations =
        merge_gate::required_check_obligations(&gate_checks, required_check_contexts, now);
    if required_check_contexts
        .iter()
        .any(|context| context == ai_review_check::REQUIRED_CONTEXT)
    {
        let state = match gate_checks
            .iter()
            .find(|check| check.context == ai_review_check::REQUIRED_CONTEXT)
        {
            Some(check)
                if check.status == CheckStatus::Completed
                    && check.conclusion == Some(metadata::CheckConclusion::Success) =>
            {
                let outcome = check
                    .details
                    .get("outcome")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("unknown");
                (
                    merge_gate::ObligationState::Satisfied,
                    format!("the managed AI review outcome is {outcome}"),
                )
            }
            Some(check) if check.status == CheckStatus::Completed => {
                let outcome = check
                    .details
                    .get("outcome")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("unknown");
                let reason = check
                    .details
                    .get("reason")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("no reason provided");
                (
                    merge_gate::ObligationState::Failed,
                    format!("the managed AI review outcome is {outcome}: {reason}"),
                )
            }
            _ => (
                merge_gate::ObligationState::Pending,
                "the managed AI review has not completed yet".to_owned(),
            ),
        };
        decision.obligations.push(metadata::merge_gate::Obligation {
            kind: "ai_review",
            name: ai_review_check::REQUIRED_CONTEXT.to_string(),
            state: state.0,
            detail: state.1,
        });
    }

    // Required OpenSpec acceptance is an objective gate in its own right;
    // it does not depend on an operator remembering to add a generic check
    // context to branch protection. Optional scenarios never enter this list.
    for blocker in crate::spec_traceability::required_scenario_blockers(
        &state.db_pool,
        state.git_backend.as_ref(),
        state.check_runs.as_ref(),
        mr.id,
        mr.source_repo_id,
        &source_tip_for_gate,
        &mr.target_branch,
    )
    .await?
    {
        decision.allowed = false;
        decision.obligations.push(metadata::merge_gate::Obligation {
            kind: "scenario",
            name: "required scenario acceptance".to_string(),
            state: metadata::merge_gate::ObligationState::Pending,
            detail: blocker.clone(),
        });
        decision.reasons.push(blocker);
    }

    // Backlog item 10 (tasks/improve_25-08.md): a reviewer's own linked
    // follow-up task blocks the merge exactly like a failing required
    // check or a missing approval -- appended here, not folded into
    // `merge_gate::evaluate` itself, mirroring how `resolve_stack_block`
    // is already a separate layer around the pure gate function rather
    // than a parameter to it.
    let linked_tasks = state.agent_tasks.list_for_merge_request(mr.id).await?;
    for task in linked_tasks.into_iter().filter(|t| {
        !matches!(
            t.status,
            metadata::AgentTaskStatus::Done | metadata::AgentTaskStatus::Cancelled
        )
    }) {
        decision.allowed = false;
        decision
            .reasons
            .push(format!("linked task not yet closed: {}", task.title));
        decision.obligations.push(metadata::merge_gate::Obligation {
            kind: "linked_task",
            name: task.title.clone(),
            state: metadata::merge_gate::ObligationState::Pending,
            detail: format!("linked task not yet closed: {}", task.title),
        });
    }

    let blocking_comments = state.commit_comments.list_comments_for_mr(mr.id).await?;
    for comment in blocking_comments
        .into_iter()
        .filter(metadata::is_unresolved_blocking_review_task)
    {
        decision.allowed = false;
        decision.reasons.push(format!(
            "unresolved blocking review task {}: {}",
            comment.id, comment.body
        ));
        decision.obligations.push(metadata::merge_gate::Obligation {
            kind: "review_task",
            name: format!("review task {}", comment.id),
            state: metadata::merge_gate::ObligationState::Pending,
            detail: comment.body,
        });
    }

    Ok(decision)
}

/// REQ-UVE-011 (EE-1 task 3.2, defect `21dcc54c`): exposes the server's
/// own gate evaluation to the MCP gateway, so an agent's mergeability read
/// answers from this same evaluator instead of an input-gathering mirror.
pub(crate) struct ServerAuthoritativeMergeGate(pub AppState);

#[async_trait::async_trait]
impl agentgw::AuthoritativeMergeGate for ServerAuthoritativeMergeGate {
    async fn evaluate(
        &self,
        mr: &metadata::MergeRequest,
    ) -> Result<metadata::merge_gate::GateDecision, String> {
        evaluate_merge_gate_for(&self.0, mr)
            .await
            .map_err(|error| error.to_string())
    }
}

/// `openspec/changes/mr-mergeability-status`, REQ-CR-001/002/006. Whether
/// this merge request would actually merge cleanly right now, computed
/// live from the real `merge_base` + `merge_trees` dry-run
/// (`git merge-tree --write-tree`, no checkout, no index) every time this
/// is called — never stored, never cached. The same principle as
/// `evaluate_merge_gate_for` and `cross-repo-change-set`'s change-set
/// readiness (that change's design.md P13): a saved status is never
/// authoritative over the live request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MergeabilityStatus {
    Mergeable,
    Conflict,
    /// User-reported: the badge said `MERGEABLE` and `POST .../merge`
    /// still 409'd with "merge gate blocked: a required check is
    /// failing" -- the git tree merged cleanly, but the Merge Gate
    /// (required checks/approvals) refuses. Checked *before* the git
    /// tree merge, mirroring `merge_one`'s own real order exactly (see
    /// this enum's own evaluating function) -- if the gate would refuse,
    /// whether the tree also conflicts is moot.
    GateBlocked,
    /// The status was not computed at all — a draft, a not-open merge
    /// request, or a real git-level failure resolving either branch. Never
    /// used to mean "conflict" or "clean"; a caller that needs to know
    /// which of those is true must ask about an open, non-draft request.
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct MergeabilityDecision {
    pub status: MergeabilityStatus,
    /// Non-empty only when `status == Conflict`.
    pub conflicting_paths: Vec<String>,
    /// Non-empty only when `status == GateBlocked` -- `merge_gate::
    /// GateDecision`'s own reasons, verbatim, not collapsed into one
    /// opaque message.
    pub gate_reasons: Vec<String>,
    /// REQ-UVE-011 (EE-1 task 3.2): the per-obligation explanation of the
    /// same gate decision — required checks, the AI review, scenario
    /// obligations, linked tasks — with states
    /// satisfied/pending/running_coverage/missing/failed/stale/
    /// incompatible. Empty outside `GateBlocked` for now: a satisfied
    /// gate's obligations are carried by the same fields once a consumer
    /// asks for them (3.3's MR interface).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub obligations: Vec<metadata::merge_gate::Obligation>,
    /// Set only when this merge request is stacked on another that has
    /// not merged yet (REQ-CR-006) — checked *before* any git work, since
    /// it is both the cheaper check and the more specific reason: a
    /// merge blocked on its own base is blocked regardless of whether the
    /// branches would otherwise merge cleanly.
    pub blocked_by_base: Option<BlockedByBase>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BlockedByBase {
    pub merge_request_id: Uuid,
    pub status: &'static str,
}

/// Gathers the real inputs for "would this merge request merge right now"
/// — the ordering rule first (design.md P6: cheap, and the more specific
/// reason when it applies), then the real three-way merge. `Ok` is the
/// normal outcome even when the answer is `Conflict` or blocked-by-base;
/// `Err` is reserved for a genuine infrastructure failure (git backend
/// unreachable), matching `evaluate_merge_gate_for`'s own shape.
///
/// **Shared between the read path (`GET .../{mr_id}`), the merge path
/// (`merge_one`) and the MCP surface** rather than duplicated — a second
/// copy of "will this merge?" is exactly the kind of drift
/// `evaluate_merge_gate_for`'s own doc comment warns about, and the
/// drift that matters is a UI showing green while the real merge refuses.
/// The order rule alone (design.md P6 of `mr-mergeability-status`),
/// shared between the read path and `merge_one` so the reason a merge is
/// blocked on its base is computed exactly once, not matched twice --
/// `None` when `mr` isn't stacked, or its base has already merged.
async fn resolve_stack_block(state: &AppState, mr: &MergeRequest) -> Option<BlockedByBase> {
    let base_mr_id = mr.stacked_on_mr_id?;
    match state.merge_requests.get(base_mr_id).await {
        Ok(base_mr) if base_mr.status != MergeRequestStatus::Merged => Some(BlockedByBase {
            merge_request_id: base_mr_id,
            status: base_mr.status.as_str(),
        }),
        // Either already merged, or the base row is gone (FK is ON DELETE
        // SET NULL, so this can only happen for a stale in-memory `mr`
        // read before a concurrent change) -- defensive, not a hard
        // error: treat a lookup failure as "not blocked" rather than fail
        // a read over it.
        _ => None,
    }
}

pub(crate) async fn evaluate_mergeability_for(
    state: &AppState,
    mr: &MergeRequest,
) -> Result<MergeabilityDecision, Error> {
    if mr.status != MergeRequestStatus::Open || mr.is_draft {
        return Ok(MergeabilityDecision::default());
    }

    if let Some(blocked_by_base) = resolve_stack_block(state, mr).await {
        return Ok(MergeabilityDecision {
            status: MergeabilityStatus::Unknown,
            conflicting_paths: Vec::new(),
            gate_reasons: Vec::new(),
            obligations: Vec::new(),
            blocked_by_base: Some(blocked_by_base),
        });
    }

    // Checked before the git tree merge, exactly mirroring `merge_one`'s
    // own real order (approvals + checks are cheap Postgres reads,
    // checked before any git work) -- found live: a `MERGEABLE` badge
    // next to a merge that still 409'd on "a required check is failing",
    // because this read only ever asked the git tree, never the gate.
    // `Err` here is a genuine infra failure (checks/rules/reviews
    // unreachable), not a gate refusal -- propagated, not swallowed into
    // `Unknown`, since a caller seeing `Unknown` would otherwise wrongly
    // read it as "draft or not open" rather than "we couldn't tell".
    let gate_decision = evaluate_merge_gate_for(state, mr).await?;
    if !gate_decision.allowed {
        return Ok(MergeabilityDecision {
            status: MergeabilityStatus::GateBlocked,
            conflicting_paths: Vec::new(),
            gate_reasons: gate_decision.reasons,
            obligations: gate_decision.obligations,
            blocked_by_base: None,
        });
    }

    let target_tip = match resolve_branch_tip(
        state.git_backend.as_ref(),
        mr.target_repo_id,
        &mr.target_branch,
    )
    .await
    {
        Ok(tip) => tip,
        Err(_) => {
            return Ok(MergeabilityDecision {
                status: MergeabilityStatus::Unknown,
                ..Default::default()
            });
        }
    };
    let source_tip = if mr.source_repo_id == mr.target_repo_id {
        match resolve_branch_tip(
            state.git_backend.as_ref(),
            mr.source_repo_id,
            &mr.source_branch,
        )
        .await
        {
            Ok(tip) => tip,
            Err(_) => {
                return Ok(MergeabilityDecision {
                    status: MergeabilityStatus::Unknown,
                    ..Default::default()
                });
            }
        }
    } else {
        let source_ref_name = format!("refs/heads/{}", mr.source_branch);
        let dest_ref = format!("refs/mr-source/{}", mr.id);
        match state
            .git_backend
            .import_ref(
                mr.target_repo_id,
                mr.source_repo_id,
                &source_ref_name,
                &dest_ref,
            )
            .await
        {
            Ok(tip) => tip,
            Err(_) => {
                return Ok(MergeabilityDecision {
                    status: MergeabilityStatus::Unknown,
                    ..Default::default()
                });
            }
        }
    };
    let base = match state
        .git_backend
        .merge_base(
            mr.target_repo_id,
            target_tip.clone(),
            source_tip.clone(),
            None,
        )
        .await
    {
        Ok(base) => base,
        Err(_) => {
            return Ok(MergeabilityDecision {
                status: MergeabilityStatus::Unknown,
                ..Default::default()
            });
        }
    };
    let merge_result = state
        .git_backend
        .merge_trees(
            mr.target_repo_id,
            base,
            target_tip,
            source_tip,
            MergeStrategy::Ort,
        )
        .await?;
    if merge_result.conflicts.is_empty() {
        Ok(MergeabilityDecision {
            status: MergeabilityStatus::Mergeable,
            conflicting_paths: Vec::new(),
            gate_reasons: Vec::new(),
            obligations: Vec::new(),
            blocked_by_base: None,
        })
    } else {
        Ok(MergeabilityDecision {
            status: MergeabilityStatus::Conflict,
            conflicting_paths: merge_result.conflicts,
            gate_reasons: Vec::new(),
            obligations: Vec::new(),
            blocked_by_base: None,
        })
    }
}

pub async fn close_merge_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(e) = get_owned(&state, repo_id, mr_id).await {
        return error_response(e);
    }
    match state.merge_requests.close(mr_id).await {
        Ok(mr) => {
            tracing::info!(actor = %claims.subject, mr_id = %mr_id, "merge request closed");
            record_provenance_outcome(&state.db_pool, mr_id, "closed").await;
            reconcile_agent_runs_waiting_on(&state, mr_id).await;
            crate::validation_executions::stop_validations_of_merge_request(&state, &mr).await;
            publish_mr_updated(&state, &mr).await;
            Json(MergeRequestResponse::from(mr)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// User-reported (a merge request closed by mistake had no way back):
/// `closed` is the one non-terminal status this state machine has --
/// `MergeRequestRepository::reopen`'s own doc has the full "why merged
/// is different" reasoning. Same `write` standing as `close` itself
/// (reopening is the same class of ordinary collaboration action, not a
/// structural change), same `get_owned` scoping.
pub async fn reopen_merge_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(e) = get_owned(&state, repo_id, mr_id).await {
        return error_response(e);
    }
    match state.merge_requests.reopen(mr_id).await {
        Ok(mr) => {
            tracing::info!(actor = %claims.subject, mr_id = %mr_id, "merge request reopened");
            // Undoes `record_provenance_outcome(..., "closed")` above --
            // a reopened MR's fate is genuinely unknown again, the same
            // "not yet decided" state a never-closed MR's own
            // `open_merge_request` provenance row already carries
            // (`outcome IS NULL`), not a fourth, invented outcome string.
            if let Err(e) = sqlx::query("UPDATE agent_provenance SET outcome = NULL, outcome_at = NULL WHERE action = 'open_merge_request' AND resource_ref = $1")
                .bind(mr_id.to_string())
                .execute(&state.db_pool)
                .await
            {
                tracing::error!(error = %e, mr_id = %mr_id, "failed to clear the agent_provenance outcome for this reopened merge request");
            }
            publish_mr_updated(&state, &mr).await;
            Json(MergeRequestResponse::from(mr)).into_response()
        }
        Err(e) => error_response(e),
    }
}

pub async fn mark_ready(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(e) = get_owned(&state, repo_id, mr_id).await {
        return error_response(e);
    }
    match state.merge_requests.mark_ready(mr_id).await {
        Ok(mr) => {
            tracing::info!(actor = %claims.subject, mr_id = %mr_id, "merge request marked ready (no longer a draft)");
            publish_mr_updated(&state, &mr).await;
            publish_review_requested(&state, &mr).await;
            Json(MergeRequestResponse::from(mr)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// Re-run the repository's opted-in automatic verification for an open MR.
/// The event is deliberately the same `merge-request-updated` signal used by
/// the normal MR lifecycle, so the verify consumer remains the single owner
/// of `.platform/verify.yaml`, image policy, sandbox creation, and result
/// reporting. This endpoint only requests a new attempt; it never accepts a
/// caller-supplied image or command.
pub async fn rerun_verification(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let mr = match get_owned(&state, repo_id, mr_id).await {
        Ok(mr) => mr,
        Err(e) => return error_response(e),
    };
    if mr.status != MergeRequestStatus::Open {
        return error_response(Error::Conflict(
            "only an open merge request can be verified".to_string(),
        ));
    }
    if mr.is_draft {
        return error_response(Error::Conflict(
            "draft merge requests are not automatically verified; mark it ready first".to_string(),
        ));
    }
    if mr.source_repo_id != mr.target_repo_id {
        return error_response(Error::Conflict(
            "automatic verification does not support cross-fork merge requests".to_string(),
        ));
    }
    let source_sha = match resolve_branch_tip(
        state.git_backend.as_ref(),
        mr.source_repo_id,
        &mr.source_branch,
    )
    .await
    {
        Ok(sha) => sha,
        Err(e) => return error_response(e),
    };
    if let Err(e) = state
        .check_runs
        .upsert_check_run(
            repo_id,
            &source_sha,
            "agent/validate",
            CheckStatus::Queued,
            None,
            serde_json::json!({ "reason": "manual rerun", "actor": claims.subject }),
            Some(&format!("/repos/{repo_id}/commits/{source_sha}")),
            &[],
        )
        .await
    {
        return error_response(e);
    }
    publish_mr_updated(&state, &mr).await;
    tracing::info!(actor = %claims.subject, mr_id = %mr_id, sha = %source_sha, "manual agent/validate rerun requested");
    (StatusCode::ACCEPTED, Json(serde_json::json!({ "mr_id": mr_id, "sha": source_sha.as_str(), "context": "agent/validate", "status": "queued" }))).into_response()
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct MergeOptions {
    /// Delete the source branch as part of the merge. Same-repository source
    /// only: a fork's branch needs write on the fork, which the merge route
    /// has not checked.
    #[serde(default)]
    pub delete_source_branch: bool,
}

pub async fn merge_merge_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
    Query(options): Query<MergeOptions>,
) -> impl IntoResponse {
    let target_repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, target_repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let mr = match get_owned(&state, target_repo_id, mr_id).await {
        Ok(mr) => mr,
        Err(e) => return error_response(e),
    };

    match merge_one(&state, &claims, target_repo_id, &mr).await {
        Ok(merged) => {
            if options.delete_source_branch && mr.source_repo_id == target_repo_id {
                // Best effort after the merge commit has landed: a protected
                // branch or a race must not turn a successful merge into a
                // failure. Same-repository only; a fork's branch is not ours
                // to delete without a write check on the fork.
                if let Err((status, error)) = crate::branches::delete_branch_ref(
                    &state,
                    target_repo_id,
                    &claims.subject,
                    &mr.source_branch,
                )
                .await
                {
                    tracing::warn!(%status, %error, mr_id = %mr.id, branch = %mr.source_branch, "merged, but the source branch was not deleted");
                }
            }
            (StatusCode::OK, Json(MergeRequestResponse::from(merged))).into_response()
        }
        Err(MergeFailure::Error(e)) => error_response(e),
        Err(failure @ MergeFailure::Conflict { .. }) => (
            StatusCode::CONFLICT,
            Json(MergeFailureResponse::from(&failure)),
        )
            .into_response(),
        Err(failure @ MergeFailure::BlockedByBase { .. }) => (
            StatusCode::CONFLICT,
            Json(MergeFailureResponse::from(&failure)),
        )
            .into_response(),
    }
}

/// `openspec/changes/mr-mergeability-status`, REQ-CR-004/006: a failed
/// merge attempt that carries a reason richer than text, so REST/MCP can
/// show it structurally instead of a caller parsing an error message back
/// apart. `Display` (below) preserves today's plain-text shape for the
/// one caller (`merge_change_set`) that only wants `.to_string()`.
pub(crate) enum MergeFailure {
    /// Not open, still a draft, gate-blocked, or a genuine infrastructure
    /// failure -- unchanged from before this shape existed.
    Error(Error),
    /// A real three-way merge conflict, live-computed the moment this
    /// merge was attempted -- REQ-CR-004's own race case included.
    Conflict { conflicting_paths: Vec<String> },
    /// REQ-CR-006: stacked on a merge request that has not merged yet.
    BlockedByBase {
        base_mr_id: Uuid,
        base_status: &'static str,
    },
}

impl From<Error> for MergeFailure {
    fn from(e: Error) -> Self {
        MergeFailure::Error(e)
    }
}

impl std::fmt::Display for MergeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MergeFailure::Error(e) => write!(f, "{e}"),
            MergeFailure::Conflict { conflicting_paths } => {
                write!(f, "merge conflict in: {}", conflicting_paths.join(", "))
            }
            MergeFailure::BlockedByBase {
                base_mr_id,
                base_status,
            } => write!(
                f,
                "blocked: base merge request {base_mr_id} is not merged (status: {base_status})"
            ),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct MergeFailureResponse {
    pub reason: String,
    pub conflicting_paths: Vec<String>,
    pub blocked_by_base_mr_id: Option<Uuid>,
}

impl From<&MergeFailure> for MergeFailureResponse {
    fn from(failure: &MergeFailure) -> Self {
        let (conflicting_paths, blocked_by_base_mr_id) = match failure {
            MergeFailure::Conflict { conflicting_paths } => (conflicting_paths.clone(), None),
            MergeFailure::BlockedByBase { base_mr_id, .. } => (Vec::new(), Some(*base_mr_id)),
            MergeFailure::Error(_) => (Vec::new(), None),
        };
        MergeFailureResponse {
            reason: failure.to_string(),
            conflicting_paths,
            blocked_by_base_mr_id,
        }
    }
}

/// Merges one merge request, end to end: the order rule, the Merge Gate,
/// the real Git merge (including the conflict check and the
/// compare-and-swap ref update), the durability pipeline every direct
/// push also produces, the `merge_request` row update, provenance, and
/// the retargeting of anything stacked on it.
///
/// **Shared deliberately between the single merge route and a coordinated
/// change-set merge (task 1.7 of `openspec/changes/cross-repo-change-set`)
/// rather than duplicated.** This is the same reasoning as
/// `evaluate_merge_gate_for`, at its highest stakes: a second merge path
/// that skipped the gate, the conflict check or the ref CAS would not be a
/// drifting copy, it would be a hole -- and the set path is precisely the
/// one an agent can reach.
pub(crate) async fn ensure_spec_change_merge_target(
    state: &AppState,
    repo_id: RepoId,
    mr: &MergeRequest,
) -> Result<(), Error> {
    type Target = (
        Option<String>,
        Option<String>,
        Option<Uuid>,
        Option<Uuid>,
        Option<String>,
        Option<String>,
        bool,
        Option<String>,
        Option<String>,
        bool,
    );
    let target: Option<Target> = sqlx::query_as(
        "SELECT snapshot.target_ref, snapshot.base_sha, snapshot.binding_generation_id, current_binding.id, current_binding.continuity, line.line_key, (source_line.line_key = 'legacy' AND change.historical_target_state = 'CONFIRMED' AND change.active_target_line_id IS NULL), pinned.ref_name, pinned.observed_sha, \
         EXISTS (SELECT 1 FROM spec_change_target_decision decision \
                 JOIN system_line confirmed_line ON confirmed_line.id = decision.line_id AND confirmed_line.system_id = change.system_id \
                 JOIN system_line_binding_generation confirmed_binding ON confirmed_binding.line_id = confirmed_line.id AND confirmed_binding.repo_id = decision.repo_id \
                 WHERE decision.spec_change_id = change.id AND decision.repo_id = change_row.repo_id \
                   AND source_line.line_key = 'legacy' AND confirmed_line.id = change.active_target_line_id AND confirmed_line.line_key = 'main' \
                   AND confirmed_binding.is_current AND confirmed_binding.continuity = 'CONTINUOUS' AND confirmed_binding.ref_name = snapshot.target_ref) \
         FROM agent_provenance provenance \
         JOIN repository_change change_row ON change_row.id = provenance.repository_change_id \
         JOIN spec_change change ON change.id = change_row.spec_change_id \
         JOIN system_line source_line ON source_line.id = change.line_id \
         LEFT JOIN spec_change_snapshot snapshot ON snapshot.spec_change_id = change_row.spec_change_id AND snapshot.repo_id = change_row.repo_id \
         LEFT JOIN system_line_binding_generation pinned ON pinned.id = snapshot.binding_generation_id \
         LEFT JOIN system_line line ON line.id = pinned.line_id \
         LEFT JOIN system_line_binding_generation current_binding ON current_binding.line_id = pinned.line_id AND current_binding.repo_id = pinned.repo_id AND current_binding.is_current \
         WHERE provenance.merge_request_id = $1 AND change_row.repo_id = $2 AND change_row.kind = 'spec' \
         ORDER BY provenance.created_at DESC LIMIT 1",
    )
    .bind(mr.id)
    .bind(repo_id.as_uuid())
    .fetch_optional(&state.db_pool)
    .await
    .map_err(|error| Error::Other(format!("failed to resolve the merge request's OpenSpec target: {error}")))?;
    let Some((
        target_ref,
        base_sha,
        generation_id,
        current_generation,
        continuity,
        line_key,
        legacy_compatible,
        generation_ref,
        generation_observed,
        confirmed_primary,
    )) = target
    else {
        return Ok(());
    };
    if target_ref.is_none() && base_sha.is_none() && legacy_compatible {
        let default_ref = state
            .git_backend
            .resolve_head(repo_id)
            .await?
            .ok_or_else(|| Error::Conflict("repository has no default branch".into()))?;
        if mr.target_branch == default_ref.trim_start_matches("refs/heads/") {
            return Ok(());
        }
    }
    let (
        Some(target_ref),
        Some(base_sha),
        Some(generation_id),
        Some(current_generation),
        Some(continuity),
        Some(line_key),
    ) = (
        target_ref,
        base_sha,
        generation_id,
        current_generation,
        continuity,
        line_key,
    )
    else {
        return Err(Error::Conflict(
            "spec-linked merge request has no current immutable target snapshot".into(),
        ));
    };
    if generation_id != current_generation || continuity != "CONTINUOUS" {
        // (2026-12-16, the EE-1 task 1.3 merge blocker): the ref mirror can
        // leave the generation a snapshot is pinned to stale and marked
        // BROKEN while the branch itself only ever fast-forwarded -- the
        // mirror's own current-generation lookup is not scoped by line, so
        // an unrelated BROKEN generation on another line can shadow the
        // advance (see the ref-mirror defect). The continuity a merge
        // actually depends on is the pinned generation's own lineage: the
        // target must still be a fast-forward continuation of what that
        // generation observed. A genuinely rewritten target (force-push,
        // deletion) fails the merge-base test and stays a conflict.
        let generation_tip =
            resolve_branch_tip(state.git_backend.as_ref(), repo_id, &mr.target_branch).await?;
        let pinned_lineage = generation_ref
            .as_deref()
            .zip(generation_observed.as_deref())
            .filter(|(generation_ref, _)| *generation_ref == target_ref.as_str())
            .and_then(|(_, observed)| Oid::new(observed).ok())
            .map(|observed| {
                let observed = observed.clone();
                let observed_for_compare = observed.clone();
                let git_backend = state.git_backend.clone();
                async move {
                    git_backend
                        .merge_base(repo_id, observed, generation_tip, None)
                        .await
                        .ok()
                        .is_some_and(|merge_base| merge_base == observed_for_compare)
                }
            });
        let pinned_lineage_continuous = match pinned_lineage {
            Some(check) => check.await,
            None => false,
        };
        if !pinned_lineage_continuous {
            return Err(Error::Conflict(format!(
                "spec-linked merge request target {target_ref:?} has broken or changed binding continuity"
            )));
        }
    }
    let expected_ref = format!("refs/heads/{}", mr.target_branch);
    if target_ref != expected_ref {
        return Err(Error::Conflict(format!(
            "merge request targets {expected_ref:?}, but its change is pinned to {target_ref:?}"
        )));
    }
    let default_ref = state
        .git_backend
        .resolve_head(repo_id)
        .await?
        .ok_or_else(|| Error::Conflict("repository has no default branch".into()))?;
    let default_ref = format!(
        "refs/heads/{}",
        default_ref.trim_start_matches("refs/heads/")
    );
    // An owner's primary-line decision authorizes the historical MR only on its pinned ref.
    let confirmed_historical_target = confirmed_primary
        && line_key == target_ref
        && generation_ref.as_deref() == Some(target_ref.as_str())
        && generation_id == current_generation
        && continuity == "CONTINUOUS";
    if target_ref != default_ref
        || !(matches!(line_key.as_str(), "main" | "legacy") || confirmed_historical_target)
    {
        return Err(Error::Conflict(
            "release merge requires line-aware execution and evidence, which are not yet available"
                .into(),
        ));
    }
    let target_tip =
        resolve_branch_tip(state.git_backend.as_ref(), repo_id, &mr.target_branch).await?;
    let base = Oid::new(base_sha)?;
    if state
        .git_backend
        .merge_base(repo_id, base.clone(), target_tip, None)
        .await?
        != base
    {
        return Err(Error::Conflict(format!(
            "merge request target {target_ref:?} moved outside its immutable snapshot history"
        )));
    }
    Ok(())
}

pub(crate) async fn merge_one(
    state: &AppState,
    claims: &auth::Claims,
    target_repo_id: RepoId,
    mr: &MergeRequest,
) -> Result<MergeRequest, MergeFailure> {
    let _ref_lock = metadata::ref_lock::acquire(&state.db_pool, target_repo_id.as_uuid())
        .await
        .map_err(|error| {
            Error::Other(format!(
                "failed to lock repository refs before merge: {error}"
            ))
        })?;
    let mr_id = mr.id;
    // Fail fast, with a message naming *why*, before doing any git work --
    // the final `merge_into` call re-checks this same precondition
    // atomically at the database layer (see this module's own doc for the
    // narrow race that check exists to bound).
    if mr.status != MergeRequestStatus::Open {
        return Err(Error::Conflict(format!("merge request {mr_id} is not open")).into());
    }
    ensure_spec_change_merge_target(state, target_repo_id, mr).await?;
    if mr.is_draft {
        return Err(Error::Conflict(format!("merge request {mr_id} is still a draft")).into());
    }

    // REQ-CR-006 (design.md P6 of `mr-mergeability-status`): the order
    // rule, checked before any git work -- cheaper, and the more specific
    // reason when it applies, regardless of whether the branches would
    // otherwise merge cleanly.
    if let Some(blocked_by_base) = resolve_stack_block(state, mr).await {
        return Err(MergeFailure::BlockedByBase {
            base_mr_id: blocked_by_base.merge_request_id,
            base_status: blocked_by_base.status,
        });
    }

    // P2-9's Merge Gate: approvals + checks, before any git work at all.
    // A real merge conflict (the gate's third dimension) is checked
    // further down, by the merge attempt itself -- see merge_gate's own
    // module doc for why this isn't a separate dry run.
    let gate_decision = evaluate_merge_gate_for(state, mr).await?;
    if !gate_decision.allowed {
        return Err(Error::Conflict(format!(
            "merge gate blocked: {}",
            gate_decision.reasons.join("; ")
        ))
        .into());
    }

    let target_ref_name = format!("refs/heads/{}", mr.target_branch);
    let target_tip = resolve_branch_tip(
        state.git_backend.as_ref(),
        target_repo_id,
        &mr.target_branch,
    )
    .await?;

    let source_tip = if mr.source_repo_id == target_repo_id {
        resolve_branch_tip(
            state.git_backend.as_ref(),
            mr.source_repo_id,
            &mr.source_branch,
        )
        .await?
    } else {
        // §4.6's cross-fork case: the source's tip is not resolvable in
        // the target's own object store via alternates alone (those only
        // let a fork see its *upstream*, never the reverse) -- import it
        // for real first.
        let source_ref_name = format!("refs/heads/{}", mr.source_branch);
        let dest_ref = format!("refs/mr-source/{mr_id}");
        state
            .git_backend
            .import_ref(
                target_repo_id,
                mr.source_repo_id,
                &source_ref_name,
                &dest_ref,
            )
            .await?
    };

    let base = state
        .git_backend
        .merge_base(target_repo_id, target_tip.clone(), source_tip.clone(), None)
        .await
        .map_err(|e| {
            Error::Conflict(format!(
                "{} and {} share no common ancestor: {e}",
                mr.target_branch, mr.source_branch
            ))
        })?;

    // REQ-CR-004's own race case: a read moments ago may have reported
    // `MERGEABLE` (`evaluate_mergeability_for`, called by the read path)
    // and the target since moved -- this is the real, live recomputation,
    // and its conflict list is what actually gets reported, not a stale
    // one carried over from that earlier read.
    let merge_result = state
        .git_backend
        .merge_trees(
            target_repo_id,
            base,
            target_tip.clone(),
            source_tip.clone(),
            MergeStrategy::Ort,
        )
        .await?;
    if !merge_result.conflicts.is_empty() {
        return Err(MergeFailure::Conflict {
            conflicting_paths: merge_result.conflicts,
        });
    }

    let author = Signature {
        name: claims.display_name().to_string(),
        email: format!("{}@platform.local", claims.subject),
    };
    let message = format!(
        "Merge '{}' into {}\n\n{}",
        mr.source_branch, mr.target_branch, mr.title
    );
    let new_commit = state
        .git_backend
        .create_commit(
            target_repo_id,
            merge_result.tree,
            &[target_tip.clone(), source_tip.clone()],
            author,
            &message,
        )
        .await?;

    state
        .git_backend
        .update_ref(
            target_repo_id,
            &target_ref_name,
            target_tip.clone(),
            new_commit.clone(),
        )
        .await
        .map_err(|e| {
            Error::Conflict(format!(
                "{} moved concurrently, please retry: {e}",
                mr.target_branch
            ))
        })?;

    // The same durability + read-model pipeline a real `git push`'s
    // `post-receive`/`reference-transaction` hooks produce -- so this
    // merge is indistinguishable, downstream, from one made by pushing
    // directly. Logged, not fatal to the request: the ref update above is
    // already real and durable on disk; a failure here is a (self-healing,
    // matching `reference_transaction`'s own "reconciliation, not
    // rollback" posture) read-model lag, not a failed merge.
    let updates = vec![(
        target_tip.as_str().to_string(),
        new_commit.as_str().to_string(),
        target_ref_name.clone(),
    )];
    if let Err(e) = outbox::record_push(&state.db_pool, target_repo_id.as_uuid(), &updates).await {
        tracing::error!(error = %e, mr_id = %mr_id, repo_id = %target_repo_id, "merge landed but failed to record the outbox row");
    }
    if let Err(e) = refs::mirror_transaction_with_fast_forwards(
        &state.db_pool,
        target_repo_id.as_uuid(),
        &updates,
        std::slice::from_ref(&target_ref_name),
    )
    .await
    {
        tracing::error!(error = %e, mr_id = %mr_id, repo_id = %target_repo_id, "merge landed but failed to mirror the REF read-model");
    }

    match state
        .merge_requests
        .merge_into(mr_id, new_commit.clone())
        .await
    {
        Ok(merged) => {
            tracing::info!(actor = %claims.subject, mr_id = %mr_id, repo_id = %target_repo_id, merge_commit = %new_commit, "merge request merged");
            record_provenance_outcome(&state.db_pool, mr_id, "merged").await;
            reconcile_agent_runs_waiting_on(state, mr_id).await;
            crate::validation_executions::stop_validations_of_merge_request(state, &merged).await;
            publish_mr_updated(state, &merged).await;
            if let Err(error) =
                crate::proposal_adoption::process_queued_proposal(state, mr_id).await
            {
                tracing::error!(%error, mr_id = %mr_id, "failed to process queued proposal adoption after merge");
            }
            // Stacking: telescope every open child stacked on this MR
            // onto its own real target. Log-and-continue on failure, same
            // posture as the outbox/refs-mirror side effects above this
            // function's own git-level merge -- pure bookkeeping, no
            // rollback needed (the read paths recompute live regardless).
            match state
                .merge_requests
                .retarget_stacked_children(mr_id, target_repo_id, &merged.target_branch)
                .await
            {
                Ok(children) => {
                    for child in &children {
                        tracing::info!(actor = %claims.subject, parent_mr_id = %mr_id, child_mr_id = %child.id, new_target_branch = %child.target_branch, "stacked merge request retargeted after its parent merged");
                        publish_mr_updated(state, child).await;
                    }
                }
                Err(e) => {
                    tracing::error!(error = %e, parent_mr_id = %mr_id, "merge request merged but failed to retarget its stacked children")
                }
            }
            Ok(merged)
        }
        Err(e) => {
            // See this module's doc comment: the git-level merge already
            // landed by this point. Not rolled back.
            tracing::error!(error = %e, mr_id = %mr_id, repo_id = %target_repo_id, merge_commit = %new_commit, "merge landed on the target branch but the merge request row could not be updated to reflect it");
            Err(e.into())
        }
    }
}

// ------------------------------------------------------------------
// P2-5: reviews + CODEOWNERS routing
// ------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct MrReviewResponse {
    pub id: Uuid,
    pub mr_id: Uuid,
    pub reviewer_subject: String,
    pub state: &'static str,
    /// NF-41: recorded, not yet consulted by anything that decides
    /// whether an MR can merge — see
    /// `metadata::ReviewAuthorKind`'s own doc.
    pub author_kind: &'static str,
    pub submitted_at: DateTime<Utc>,
}

impl From<MrReview> for MrReviewResponse {
    fn from(r: MrReview) -> Self {
        Self {
            id: r.id,
            mr_id: r.mr_id,
            reviewer_subject: r.reviewer_subject,
            state: r.state.as_str(),
            author_kind: r.author_kind.as_str(),
            submitted_at: r.submitted_at,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct SubmitReviewRequest {
    /// `"approved"` or `"changes_requested"` — see `metadata::ReviewState`.
    pub state: String,
}

pub async fn submit_review(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<SubmitReviewRequest>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Read).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let mr = match get_owned(&state, repo_id, mr_id).await {
        Ok(mr) => mr,
        Err(e) => return error_response(e),
    };
    // A review only means something while the MR is still open for it --
    // once it's merged or closed the decision it would record no longer
    // has anywhere to land, same reasoning `merge_into`/`close` already
    // apply to every other post-terminal transition attempt.
    if mr.status != MergeRequestStatus::Open {
        return error_response(Error::Conflict(format!(
            "merge request {mr_id} is not open"
        )));
    }
    let review_state = match ReviewState::parse(&req.state) {
        Ok(s) => s,
        Err(_) => {
            return error_response(Error::InvalidInput(format!(
                "unknown review state {:?} (expected approved or changes_requested)",
                req.state
            )));
        }
    };

    // NF-41: REST has no kind-aware auth path yet (unlike MCP's
    // `authenticate_with_kind` -- `crates/agentgw`'s own `submit_review`
    // has the real `TokenKind` in hand at this point; REST doesn't
    // surface it to handlers at all today) -- a real, named, separate
    // follow-up, not attempted here. `Human` is the honest value for
    // every review this route can currently produce, not a guess: `POST
    // /pats` never mints an `agent`-kind PAT yet either (`NF-4`'s own
    // documented gap), so no REST-submitted review is actually
    // agent-authored today.
    // evidence-producers REQ-EVP-002: the decision is also a statement about the head the merge request has now. A head that cannot be read
    // leaves the decision without one, and that is logged: the review itself must not depend on it.
    let head = match resolve_branch_tip(
        state.git_backend.as_ref(),
        mr.source_repo_id,
        &mr.source_branch,
    )
    .await
    {
        Ok(tip) => Some(tip),
        Err(error) => {
            tracing::error!(%error, %mr_id, "review submitted without a head commit to make a statement about");
            None
        }
    };
    match state
        .mr_reviews
        .submit_review(
            Uuid::new_v4(),
            mr_id,
            &claims.subject,
            review_state,
            metadata::ReviewAuthorKind::Human,
            head.as_ref().map(|tip| tip.as_str()),
        )
        .await
    {
        Ok(review) => {
            tracing::info!(actor = %claims.subject, mr_id = %mr_id, state = review.state.as_str(), "merge request review submitted");
            let payload = events::ReviewSubmitted {
                mr_id: mr_id.to_string(),
                repo_id: repo_id.to_string(),
                reviewer_subject: review.reviewer_subject.clone(),
                state: review.state.as_str().to_string(),
                agent_run_id: None,
            };
            let value = serde_json::to_value(&payload)
                .expect("ReviewSubmitted always serializes to a valid JSON value");
            if let Err(e) = outbox::record_event(
                &state.db_pool,
                repo_id.as_uuid(),
                events::REVIEW_SUBMITTED_TOPIC,
                &review.id.to_string(),
                &value,
            )
            .await
            {
                tracing::error!(error = %e, mr_id = %mr_id, review_id = %review.id, "review submitted but failed to record its outbox event");
            }
            if review.state.as_str() == "changes_requested" {
                crate::agent_tasks::create_review_follow_up_task(
                    &state,
                    repo_id,
                    mr_id,
                    &mr.author_subject,
                )
                .await;
            }
            (StatusCode::OK, Json(MrReviewResponse::from(review))).into_response()
        }
        Err(e) => error_response(e),
    }
}

pub async fn list_reviews(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    if let Err(e) = get_owned(&state, repo_id, mr_id).await {
        return error_response(e);
    }
    match state.mr_reviews.list_reviews(mr_id).await {
        Ok(reviews) => Json(
            reviews
                .into_iter()
                .map(MrReviewResponse::from)
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => error_response(e),
    }
}

// ------------------------------------------------------------------
// Backlog item 4 (tasks/impove_05_09.md): requested reviewers -- who is
// *expected* to review, distinct from `mr_reviews` above (who *has*).
// `Action::Read` for all three, the identical bar `submit_review`'s own
// doc already sets for review *submission* itself -- requesting a
// review is the same class of participation, not a structural change to
// the repository.
// ------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct RequestedReviewersResponse {
    pub subjects: Vec<String>,
}

pub async fn list_requested_reviewers(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    if let Err(e) = get_owned(&state, repo_id, mr_id).await {
        return error_response(e);
    }
    match state.mr_requested_reviewers.list(mr_id).await {
        Ok(subjects) => Json(RequestedReviewersResponse { subjects }).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Debug, Deserialize)]
pub struct AddRequestedReviewerRequest {
    pub subject: String,
}

pub async fn add_requested_reviewer(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<AddRequestedReviewerRequest>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    if let Err(e) = get_owned(&state, repo_id, mr_id).await {
        return error_response(e);
    }
    if req.subject.trim().is_empty() {
        return error_response(Error::InvalidInput("subject must not be empty".to_string()));
    }
    if let Err(e) = state
        .mr_requested_reviewers
        .add(mr_id, req.subject.trim())
        .await
    {
        return error_response(e);
    }
    match state.mr_requested_reviewers.list(mr_id).await {
        Ok(subjects) => (
            StatusCode::CREATED,
            Json(RequestedReviewersResponse { subjects }),
        )
            .into_response(),
        Err(e) => error_response(e),
    }
}

pub async fn remove_requested_reviewer(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id, subject)): Path<(Uuid, Uuid, String)>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    if let Err(e) = get_owned(&state, repo_id, mr_id).await {
        return error_response(e);
    }
    match state.mr_requested_reviewers.remove(mr_id, &subject).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error_response(e),
    }
}

/// GitHub's own documented `CODEOWNERS` lookup order: repo root, then
/// `.github/`, then `docs/` — the first one present wins, the other two
/// are never consulted once one is found.
const CODEOWNERS_LOCATIONS: &[&str] = &["CODEOWNERS", ".github/CODEOWNERS", "docs/CODEOWNERS"];

/// Resolves both sides of an MR's diff. For an **open or closed** MR,
/// this is the target branch's real, *live* tip and the source branch's
/// real, *live* tip -- either resolved directly (a same-repo MR) or
/// imported into the target's own store first (a cross-fork MR, since
/// `diff_tree`/blob reads are scoped to one `RepoId` and a fork's tip
/// isn't a real object in its upstream's own store without a real
/// transfer first, §4.6). Live tips are exactly right there: an open
/// MR's diff is supposed to track every further push.
///
/// **For an already-`merged` MR, live tips are exactly wrong** -- found
/// live, user-reported (`tasks/errors.md`, UI-4h): `target_branch` has,
/// by definition, moved past this MR's own merge point (this MR's merge
/// commit, plus everything merged after it), so re-resolving it live
/// shows a diff against a state this MR never actually merged against,
/// frequently near-empty or nonsensical for an old MR. The real,
/// permanent record of what this MR changed is its own merge commit's
/// two parents (`create_commit`'s own call in `merge_merge_request`
/// below: `&[target_tip, source_tip]`, in that order) -- `diff_tree`
/// between them is the exact same two-sided diff a reviewer saw right
/// before merging, frozen forever, the same convention GitHub's own
/// "Files changed" tab uses for a merged PR. Falls back to live-tip
/// resolution if `merge_commit_oid` is unset or doesn't have the real
/// two-parent shape (a defensive case, not expected through this
/// platform's own real merge path -- some tests mint a bogus single-
/// parent merge_commit_oid as a shortcut, see `RationaleGraph`'s own
/// fixtures).
///
/// Shared by `get_codeowners_for_mr` (UI-4a's own first caller,
/// extracted from it rather than duplicated), `get_mr_diff`,
/// `get_mr_commits`, and `get_mr_comments` -- all four need exactly
/// this, and diverging would risk disagreeing about which two commits
/// an MR's diff is even between.
pub(crate) async fn resolve_mr_diff_tips(
    state: &AppState,
    target_repo_id: RepoId,
    mr: &MergeRequest,
    mr_id: Uuid,
) -> Result<(Oid, Oid), Error> {
    if mr.status == MergeRequestStatus::Merged
        && let Some(merge_commit_oid) = &mr.merge_commit_oid
    {
        let commits = state
            .git_backend
            .commit_log_page(target_repo_id, merge_commit_oid.clone(), 1)
            .await?;
        if let Some(merge_commit) = commits.into_iter().next()
            && let [target_tip, source_tip] = &merge_commit.parents[..]
        {
            return Ok((target_tip.clone(), source_tip.clone()));
        }
    }

    let target_tip = resolve_branch_tip(
        state.git_backend.as_ref(),
        target_repo_id,
        &mr.target_branch,
    )
    .await?;
    let source_tip = if mr.source_repo_id == target_repo_id {
        resolve_branch_tip(
            state.git_backend.as_ref(),
            mr.source_repo_id,
            &mr.source_branch,
        )
        .await?
    } else {
        let source_ref_name = format!("refs/heads/{}", mr.source_branch);
        let dest_ref = format!("refs/mr-source/{mr_id}");
        state
            .git_backend
            .import_ref(
                target_repo_id,
                mr.source_repo_id,
                &source_ref_name,
                &dest_ref,
            )
            .await?
    };
    Ok((target_tip, source_tip))
}

async fn read_codeowners(
    state: &AppState,
    repo_id: RepoId,
    commit: Oid,
) -> Result<Option<String>, Error> {
    for path in CODEOWNERS_LOCATIONS {
        if let Some(bytes) = state
            .git_backend
            .read_blob_at_path(repo_id, commit.clone(), path)
            .await?
        {
            return Ok(Some(String::from_utf8_lossy(&bytes).into_owned()));
        }
    }
    Ok(None)
}

#[derive(Debug, Serialize)]
pub struct CodeownersForMrResponse {
    /// The distinct union of owners across every changed path — "who
    /// needs to review this MR at all".
    pub required_reviewers: Vec<String>,
    /// Per-path detail: which rule's owners cover each changed path.
    /// Paths matched by no rule are simply absent, same as
    /// `codeowners::route`'s own contract.
    pub routed: BTreeMap<String, Vec<String>>,
    /// `false` when no `CODEOWNERS` file was found at any of the three
    /// standard locations on the target branch — distinct from "found,
    /// but no rule matched any changed path" (`required_reviewers` would
    /// be empty in both cases, so this is what actually tells them apart).
    pub codeowners_file_found: bool,
}

pub async fn get_codeowners_for_mr(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
) -> impl IntoResponse {
    let target_repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, target_repo_id, Action::Read).await {
        return response;
    }
    let mr = match get_owned(&state, target_repo_id, mr_id).await {
        Ok(mr) => mr,
        Err(e) => return error_response(e),
    };

    let (target_tip, source_tip) =
        match resolve_mr_diff_tips(&state, target_repo_id, &mr, mr_id).await {
            Ok(tips) => tips,
            Err(e) => return error_response(e),
        };
    // Live stand 2026-10-07: routing must see only what this MR actually touches. `target_tip` can be
    // ahead of the fork by commits this branch never saw; diffing straight against it made an
    // unrelated path target received afterward look like something this MR's own diff routes.
    let diff_base = match state
        .git_backend
        .merge_base(target_repo_id, target_tip.clone(), source_tip.clone(), None)
        .await
    {
        Ok(base) => base,
        Err(e) => return error_response(e),
    };

    // REQ-OPS-011: routing only ever needs the changed paths, never their
    // content -- `diff_tree_paths` reads no blob at all, unlike `diff_tree`
    // (whose hunks were built here and immediately discarded below).
    let changed_paths: Vec<String> = match state
        .git_backend
        .diff_tree_paths(target_repo_id, diff_base, source_tip)
        .await
    {
        Ok(paths) => paths.into_iter().map(|p| p.path).collect(),
        Err(e) => return error_response(e),
    };

    let codeowners_content = match read_codeowners(&state, target_repo_id, target_tip).await {
        Ok(content) => content,
        Err(e) => return error_response(e),
    };
    let codeowners_file_found = codeowners_content.is_some();
    let rules = codeowners_content
        .map(|c| codeowners::parse(&c))
        .unwrap_or_default();
    let routed = codeowners::route(&rules, &changed_paths);
    let required_reviewers = codeowners::required_reviewers(&rules, &changed_paths);

    Json(CodeownersForMrResponse {
        required_reviewers,
        routed,
        codeowners_file_found,
    })
    .into_response()
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChangeKindResponse {
    Added,
    Deleted,
    Modified,
    Renamed {
        from: String,
        similarity_percent: u8,
    },
    Copied {
        from: String,
        similarity_percent: u8,
    },
}

impl From<git::ChangeKind> for ChangeKindResponse {
    fn from(kind: git::ChangeKind) -> Self {
        match kind {
            git::ChangeKind::Added => Self::Added,
            git::ChangeKind::Deleted => Self::Deleted,
            git::ChangeKind::Modified => Self::Modified,
            git::ChangeKind::Renamed {
                from,
                similarity_percent,
            } => Self::Renamed {
                from,
                similarity_percent,
            },
            git::ChangeKind::Copied {
                from,
                similarity_percent,
            } => Self::Copied {
                from,
                similarity_percent,
            },
        }
    }
}

#[derive(Debug, Serialize)]
pub struct DiffLineResponse {
    /// `"context"` / `"added"` / `"removed"` -- same `&'static str`
    /// convention `CheckRunResponse::status`/`conclusion` already use for
    /// a fixed-set-of-values enum, rather than a second serde tag scheme
    /// alongside `ChangeKindResponse`'s (which needs one, since its
    /// variants carry data and this one's don't).
    pub kind: &'static str,
    pub content: String,
}

impl From<git::DiffLine> for DiffLineResponse {
    fn from(line: git::DiffLine) -> Self {
        let kind = match line.kind {
            git::DiffLineKind::Context => "context",
            git::DiffLineKind::Added => "added",
            git::DiffLineKind::Removed => "removed",
        };
        Self {
            kind,
            content: line.content,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct DiffHunkResponse {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<DiffLineResponse>,
}

impl From<git::DiffHunk> for DiffHunkResponse {
    fn from(hunk: git::DiffHunk) -> Self {
        Self {
            old_start: hunk.old_start,
            old_lines: hunk.old_lines,
            new_start: hunk.new_start,
            new_lines: hunk.new_lines,
            lines: hunk.lines.into_iter().map(DiffLineResponse::from).collect(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct FileChangeResponse {
    pub path: String,
    #[serde(flatten)]
    pub kind: ChangeKindResponse,
    pub old_oid: Option<String>,
    pub new_oid: Option<String>,
    pub is_binary: bool,
    pub hunks: Vec<DiffHunkResponse>,
    /// REQ-OPS-010: this file's own content was left out because
    /// `DiffBudget` was already spent -- `hunks` is empty for the same
    /// reason a binary file's is, so a caller must check this before
    /// rendering "no content changes".
    pub truncated: bool,
}

impl From<git::FileChange> for FileChangeResponse {
    fn from(change: git::FileChange) -> Self {
        Self {
            path: change.path,
            kind: change.kind.into(),
            old_oid: change.old_oid.map(|o| o.to_string()),
            new_oid: change.new_oid.map(|o| o.to_string()),
            is_binary: change.is_binary,
            hunks: change
                .hunks
                .into_iter()
                .map(DiffHunkResponse::from)
                .collect(),
            truncated: change.truncated,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct MrDiffResponse {
    pub target_oid: String,
    pub source_oid: String,
    pub files: Vec<FileChangeResponse>,
    /// REQ-OPS-010: at least one file's line content was left out because
    /// `DiffBudget` was already spent. The file list itself is always
    /// complete, so this is the only way a caller can tell "nothing more
    /// changed" apart from "we stopped paying for content."
    pub truncated: bool,
    /// Content was loaded for a window of files; this is the offset of the
    /// next window, `null` when the whole list was covered. The file list
    /// itself is complete on every page.
    pub next_offset: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
pub struct DiffQuery {
    #[serde(default)]
    pub offset: Option<usize>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct DiffFileQuery {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub target_oid: Option<String>,
    #[serde(default)]
    pub source_oid: Option<String>,
    pub offset: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct DiffFilePageResponse {
    pub content: String,
    pub next_offset: Option<usize>,
}

/// `GET /repos/{id}/merge-requests/{mr_id}/diff` (UI-4a) — the one real
/// gap UI-4's own entry check found: `GitBackend::diff_tree` (P2-3) has
/// been a real, tested primitive since Phase 2, and `get_codeowners_for_mr`
/// already computes an MR's diff internally for its own changed-paths
/// list, but nothing ever exposed the actual diff *content* to a caller.
/// Shares `resolve_mr_diff_tips` with that handler, so the two can never
/// disagree about which two commits an MR's diff is between.
pub async fn get_mr_diff(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<DiffQuery>,
) -> impl IntoResponse {
    let target_repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, target_repo_id, Action::Read).await {
        return response;
    }
    let mr = match get_owned(&state, target_repo_id, mr_id).await {
        Ok(mr) => mr,
        Err(e) => return error_response(e),
    };

    let (target_tip, source_tip) =
        match resolve_mr_diff_tips(&state, target_repo_id, &mr, mr_id).await {
            Ok(tips) => tips,
            Err(e) => return error_response(e),
        };
    // Live stand 2026-10-07: `target_tip` can be ahead of the fork point by commits this branch
    // never saw (another MR merged into target meanwhile). Diffing straight against it showed those
    // unrelated commits as part of this MR's own diff; the diff must be against the fork, like
    // `get_mr_commits`'s `target..source` walk already is.
    let diff_base = match state
        .git_backend
        .merge_base(target_repo_id, target_tip.clone(), source_tip.clone(), None)
        .await
    {
        Ok(base) => base,
        Err(e) => return error_response(e),
    };

    let offset = query.offset.unwrap_or(0);
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    // REQ-OPS-010: the real, live-measured OOM source this whole change
    // exists to close (`design.md`'s own smaps_rollup trace) -- a diff
    // touching a large vendored tree used to materialize every line of
    // every file for this one request. `DiffBudget::default()`, not
    // `unlimited()`: the file list stays complete regardless (`diff_tree`'s
    // own contract), only content beyond the budget is left out and
    // surfaced via `truncated`.
    match state
        .git_backend
        .diff_tree_page(
            target_repo_id,
            diff_base,
            source_tip.clone(),
            git::DiffBudget::new(state.mr_diff_max_content_bytes),
            offset,
            limit,
        )
        .await
    {
        Ok(diff) => {
            let truncated = diff.truncated;
            let total = diff.files.len();
            let next_offset =
                (offset.saturating_add(limit) < total).then_some(offset.saturating_add(limit));
            let files: Vec<FileChangeResponse> = diff
                .files
                .into_iter()
                .map(FileChangeResponse::from)
                .collect();
            Json(MrDiffResponse {
                target_oid: target_tip.to_string(),
                source_oid: source_tip.to_string(),
                files,
                truncated,
                next_offset,
            })
            .into_response()
        }
        Err(e) => error_response(e),
    }
}

/// A bounded page of the selected file's unified patch.
pub async fn get_mr_diff_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<DiffFileQuery>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    if query.path.is_empty() || query.path.contains('\0') {
        return (
            StatusCode::BAD_REQUEST,
            "path must be non-empty and contain no NUL",
        )
            .into_response();
    }
    let mr = match get_owned(&state, repo_id, mr_id).await {
        Ok(mr) => mr,
        Err(error) => return error_response(error),
    };
    let (target_tip, source_tip) = match resolve_mr_diff_tips(&state, repo_id, &mr, mr_id).await {
        Ok(tips) => tips,
        Err(error) => return error_response(error),
    };
    if query.target_oid.as_deref() != Some(target_tip.as_str())
        || query.source_oid.as_deref() != Some(source_tip.as_str())
    {
        return (
            StatusCode::CONFLICT,
            "merge request diff moved; reload the review",
        )
            .into_response();
    }
    let diff_base = match state
        .git_backend
        .merge_base(repo_id, target_tip, source_tip.clone(), None)
        .await
    {
        Ok(base) => base,
        Err(error) => return error_response(error),
    };
    match state
        .git_backend
        .diff_file_page(
            repo_id,
            diff_base,
            source_tip,
            &query.path,
            query.offset.unwrap_or(0),
            256 * 1024,
        )
        .await
    {
        Ok(page) => Json(DiffFilePageResponse {
            content: page.content,
            next_offset: page.next_offset,
        })
        .into_response(),
        Err(error) => error_response(error),
    }
}

/// `GET /repos/{id}/merge-requests/{mr_id}/commits` — the actual set of
/// commits this MR would add to `target_branch`: `commit_log(exclude =
/// target_tip, include = source_tip)`, the same `git log target..source`
/// range a real `Merge` button acts on, newest first (`GitBackend::
/// commit_log`'s own walk order). Shares `resolve_mr_diff_tips` with
/// `get_mr_diff`/`get_codeowners_for_mr` for the same reason those two
/// already do: the three must never disagree about which two commits an
/// MR actually spans.
pub async fn get_mr_commits(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
) -> impl IntoResponse {
    let target_repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, target_repo_id, Action::Read).await {
        return response;
    }
    let mr = match get_owned(&state, target_repo_id, mr_id).await {
        Ok(mr) => mr,
        Err(e) => return error_response(e),
    };

    let (target_tip, source_tip) =
        match resolve_mr_diff_tips(&state, target_repo_id, &mr, mr_id).await {
            Ok(tips) => tips,
            Err(e) => return error_response(e),
        };

    match state
        .git_backend
        .commit_log(target_repo_id, Some(target_tip), source_tip)
        .await
    {
        Ok(commits) => {
            let commits: Vec<CommitInfoResponse> =
                commits.into_iter().map(CommitInfoResponse::from).collect();
            Json(commits).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// `GET /repos/{id}/merge-requests/{mr_id}/comments` — every inline or
/// general comment left anywhere across this MR's own commit range
/// (`target..source`, the same range `get_mr_commits` walks), not just
/// the ones anchored at the *current* source tip, **plus** every comment
/// posted on the MR itself (`agent-task-orchestration` task 4.1's
/// `mr_id`-anchored shape, `create_mr_comment` below) — one merged,
/// chronological thread rather than two separate lists a caller would
/// have to interleave itself.
///
/// Found live: `commit_comments.create_comment` anchors a comment at
/// whatever `source_oid` was current the moment it was posted
/// (`DiffView`'s own `sha` prop); a later push moves the MR's source tip
/// forward, and a caller that only ever fetched comments for *today's*
/// tip (`get_mr_diff`'s `source_oid`) made every comment from an earlier
/// revision silently vanish from the diff -- not deleted, just
/// unreachable through the one sha the UI ever asked about. Every prior
/// tip is still a real ancestor of the current one (this MR's history is
/// linear pushes, never a rebase), so it is always inside `target..
/// source` and this walk always finds it. A comment's own `file_path`/
/// `line` isn't re-anchored to the current diff's line numbers if the
/// file changed in between (a real limitation, same class every code
/// review tool solves with diff-position remapping) — but for the
/// common case of a file untouched by later commits, the old line
/// number is still the right one. `review-work-items` task 2.1 adds a
/// real diff anchor an agent/UI can compose against explicitly
/// (`create_mr_comment` below); this walk's own remapping limitation is
/// unchanged and unaffected -- a new anchored comment is never inferred
/// from a bare sha the way this listing's own union already is.
pub async fn get_mr_comments(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
) -> impl IntoResponse {
    let target_repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, target_repo_id, Action::Read).await {
        return response;
    }
    let mr = match get_owned(&state, target_repo_id, mr_id).await {
        Ok(mr) => mr,
        Err(e) => return error_response(e),
    };

    let (target_tip, source_tip) =
        match resolve_mr_diff_tips(&state, target_repo_id, &mr, mr_id).await {
            Ok(tips) => tips,
            Err(e) => return error_response(e),
        };

    let commits = match state
        .git_backend
        .commit_log(target_repo_id, Some(target_tip.clone()), source_tip.clone())
        .await
    {
        Ok(commits) => commits,
        Err(e) => return error_response(e),
    };

    let mut comments = Vec::new();
    for commit in &commits {
        match state
            .commit_comments
            .list_comments(target_repo_id, &commit.oid)
            .await
        {
            Ok(sha_comments) => comments.extend(sha_comments),
            Err(e) => return error_response(e),
        }
    }
    match state.commit_comments.list_comments_for_mr(mr_id).await {
        Ok(mr_comments) => comments.extend(mr_comments),
        Err(e) => return error_response(e),
    }
    comments.sort_by_key(|c| c.created_at);

    // Bounded tree loading (design.md R1): inline at most
    // `MAX_INLINE_REPLIES_PER_ROOT` (oldest) replies per root; the root
    // carries `reply_count` so a client can page the rest through
    // `GET /repos/{id}/comments/{comment_id}/replies`.
    const MAX_INLINE_REPLIES_PER_ROOT: usize = 20;
    let mut reply_totals: std::collections::HashMap<Uuid, i64> = std::collections::HashMap::new();
    for c in &comments {
        if let Some(root_id) = c.root_id {
            *reply_totals.entry(root_id).or_default() += 1;
        }
    }
    let mut inlined: std::collections::HashMap<Uuid, usize> = std::collections::HashMap::new();
    comments.retain(|c| match c.root_id {
        Some(root_id) => {
            let n = inlined.entry(root_id).or_default();
            *n += 1;
            *n <= MAX_INLINE_REPLIES_PER_ROOT
        }
        None => true,
    });

    let ai_finding_ids: Vec<Uuid> = comments.iter().map(|comment| comment.id).collect();
    let ai_finding_status: std::collections::HashMap<Uuid, (bool, bool)> = match sqlx::query_as::<_, (Uuid, bool, bool)>(
        "SELECT finding.comment_id, finding.confirmed_at IS NOT NULL,
                COALESCE(rule.enabled AND rule.follow_up_tasks AND finding.category = ANY(rule.auto_fix_categories), false)
         FROM ai_review_finding finding
         JOIN ai_review_run review ON review.id = finding.review_run_id
         LEFT JOIN ai_review_rule rule ON rule.repo_id = review.repo_id
         WHERE finding.comment_id = ANY($1)",
    )
    .bind(&ai_finding_ids)
    .fetch_all(&state.db_pool)
    .await
    {
        Ok(rows) => rows.into_iter().map(|(id, confirmed, eligible)| (id, (confirmed, eligible))).collect(),
        Err(error) => return error_response(Error::Other(format!("failed to read AI review finding status: {error}"))),
    };

    // `review-work-items` task 2.2: place each diff-anchored comment in the
    // current diff. One diff per distinct (recorded, current) pair.
    let mut diffs: std::collections::HashMap<(String, String), Option<Vec<git::FileChange>>> =
        std::collections::HashMap::new();
    let mut out = Vec::with_capacity(comments.len());
    for comment in comments {
        let position = match (
            &comment.diff_base_sha,
            &comment.diff_head_sha,
            comment.side,
            &comment.file_path,
            comment.line,
        ) {
            (Some(base), Some(head), Some(side), Some(path), Some(line))
                if comment.mr_id.is_some() =>
            {
                let (recorded, current) = match side {
                    metadata::DiffSide::New => (head.clone(), source_tip.clone()),
                    metadata::DiffSide::Old => (base.clone(), target_tip.clone()),
                };
                let key = (recorded.as_str().to_string(), current.as_str().to_string());
                if !diffs.contains_key(&key) {
                    let files = if recorded == current {
                        Some(Vec::new())
                    } else {
                        state
                            .git_backend
                            .diff_tree(
                                target_repo_id,
                                recorded.clone(),
                                current.clone(),
                                git::DiffBudget::default(),
                            )
                            .await
                            .ok()
                            .map(|d| d.files)
                    };
                    diffs.insert(key.clone(), files);
                }
                match diffs.get(&key).and_then(|f| f.as_ref()) {
                    Some(files) => {
                        let change = crate::anchor_remap::find_change(files, path);
                        let start = u32::try_from(line).unwrap_or(0);
                        let end = comment.line_end.and_then(|e| u32::try_from(e).ok());
                        Some(crate::anchor_remap::remap_range(change, start, end))
                    }
                    None => Some(crate::anchor_remap::Remap::Outdated),
                }
            }
            _ => None,
        };
        let comment_id = comment.id;
        let mut response = crate::commit_comments::CommitCommentResponse::from(comment);
        response.position = position;
        response.reply_count = reply_totals.get(&comment_id).copied();
        if let Some((confirmed, eligible)) = ai_finding_status.get(&comment_id) {
            response.ai_review_finding = true;
            response.ai_review_confirmed = *confirmed;
            response.ai_review_fix_eligible = *eligible;
        }
        out.push(response);
    }
    Json(out).into_response()
}

/// True when `line..=line_end` is a real position range on `side` of
/// some hunk of `path` in `files` — i.e. the anchor names an actual row
/// of the diff, not just a number inside its file. Unified-diff hunk
/// headers already give a side's positions as one contiguous run
/// (`old_start..old_start+old_lines`, `new_start..new_start+new_lines`:
/// `old_lines`/`new_lines` count exactly the context+removed / context
/// +added lines respectively), so containment within one hunk's own
/// range is sufficient — no need to walk individual lines. Deliberately
/// requires both ends inside the *same* hunk: a range that only looks
/// contiguous by jumping hunks would anchor to a stretch of the file the
/// diff never actually showed as one piece.
fn anchor_range_in_diff(
    files: &[git::FileChange],
    path: &str,
    side: DiffSide,
    line: i32,
    line_end: i32,
) -> bool {
    files.iter().filter(|f| f.path == path).any(|f| {
        f.hunks.iter().any(|h| {
            let (start, len) = match side {
                DiffSide::Old => (h.old_start, h.old_lines),
                DiffSide::New => (h.new_start, h.new_lines),
            };
            if len == 0 {
                return false;
            }
            let start = start as i32;
            let end = start + len as i32 - 1;
            line >= start && line_end <= end
        })
    })
}

/// `POST /repos/{id}/merge-requests/{mr_id}/comments` — a comment on the
/// merge request as a whole (`agent-task-orchestration` task 4.1), or,
/// since `review-work-items` task 2.1, one anchored to a specific line
/// of a specific diff: `file_path`/`line`(`line_end`) plus `diff_base_sha`
/// /`diff_head_sha`/`side` together (`commit_comments::parse_anchor_fields`).
/// Sibling of `commit_comments::create_comment`, sharing its request/
/// response shapes; only the target differs (`CommentTarget::MergeRequest`
/// here, `Commit` there).
///
/// The anchor is verified against the real diff between the given base
/// and head, computed fresh here (not assumed to be the MR's *current*
/// tips — a reviewer may still be looking at an earlier push): the path
/// must appear in it, and the line (range) must be a real position on
/// the given side of one of its hunks (`anchor_range_in_diff`). An
/// unresolvable base/head pair (never imported, or since garbage
/// collected) is refused the same as any other invalid anchor, not
/// silently accepted — this is a known limit, not yet the full
/// diff-position remapping across a later push that task 2.2 owns.
///
/// `file_path`/`line` without a full anchor, or an anchor without
/// `file_path`/`line`, are both refused — see `parse_anchor_fields` and
/// the checks below for exactly which combinations are accepted.
pub async fn create_mr_comment(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<crate::commit_comments::CreateCommentRequest>,
) -> impl IntoResponse {
    let target_repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, target_repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let mr = match get_owned(&state, target_repo_id, mr_id).await {
        Ok(mr) => mr,
        Err(e) => return error_response(e),
    };
    if req.body.is_empty() {
        return error_response(Error::InvalidInput("body must not be empty".to_string()));
    }
    if req.file_path.is_some() != req.line.is_some() {
        return error_response(Error::InvalidInput(
            "file_path and line must both be set (an anchored comment) or both omitted (a merge-request-level comment)".to_string(),
        ));
    }
    let anchor_fields = match crate::commit_comments::parse_anchor_fields(&req) {
        Ok(parsed) => parsed,
        Err(e) => return error_response(e),
    };
    if anchor_fields.base_sha.is_some() != req.file_path.is_some() {
        return error_response(Error::InvalidInput(
            "an anchor (diff_base_sha/diff_head_sha/side) requires file_path and line, and vice versa".to_string(),
        ));
    }
    let (category, severity) = match crate::commit_comments::parse_classification(
        req.category.as_deref(),
        req.severity.as_deref(),
    ) {
        Ok(parsed) => parsed,
        Err(e) => return error_response(e),
    };

    let anchor = match (
        &anchor_fields.base_sha,
        &anchor_fields.head_sha,
        anchor_fields.side,
    ) {
        (Some(base_sha), Some(head_sha), Some(side)) => {
            let line = req.line.expect("checked above: file_path.is_some() == line.is_some(), and anchor requires file_path");
            let line_end = req.line_end.unwrap_or(line);
            let diff = match state
                .git_backend
                .diff_tree(
                    target_repo_id,
                    base_sha.clone(),
                    head_sha.clone(),
                    git::DiffBudget::default(),
                )
                .await
            {
                Ok(diff) => diff,
                Err(e) => {
                    return error_response(Error::InvalidInput(format!(
                        "diff anchor could not be resolved (diff_base_sha {base_sha}, diff_head_sha {head_sha}): {e}"
                    )));
                }
            };
            let path = req
                .file_path
                .as_deref()
                .expect("checked above: anchor requires file_path");
            if !anchor_range_in_diff(&diff.files, path, side, line, line_end) {
                return error_response(Error::InvalidInput(format!(
                    "diff_base_sha/diff_head_sha's diff has no {side_str} line {line}..={line_end} at {path:?}",
                    side_str = side.as_str()
                )));
            }
            Some(metadata::DiffAnchor {
                base_sha,
                head_sha,
                side,
                line_end: req.line_end,
            })
        }
        _ => None,
    };

    let reply_to = match crate::commit_comments::resolve_reply_to(
        &state,
        req.parent_id,
        metadata::CommentTarget::MergeRequest(mr_id),
    )
    .await
    {
        Ok(reply_to) => reply_to,
        Err(e) => return error_response(e),
    };

    match state
        .commit_comments
        .create_comment(
            Uuid::new_v4(),
            target_repo_id,
            metadata::CommentTarget::MergeRequest(mr_id),
            &claims.subject,
            &req.body,
            req.file_path.as_deref(),
            req.line,
            category,
            severity,
            anchor,
            Some(crate::commit_comments::attribution_from_claims(&claims)),
            reply_to,
        )
        .await
    {
        Ok(comment) => {
            tracing::info!(actor = %claims.subject, repo_id = %target_repo_id, mr_id = %mr_id, "merge request comment created");
            crate::commit_comments::publish_comment_posted(&state, target_repo_id, &comment).await;
            if comment
                .category
                .as_ref()
                .is_some_and(|category| category.as_str() == "issue")
            {
                crate::agent_tasks::create_review_follow_up_task(
                    &state,
                    target_repo_id,
                    mr_id,
                    &mr.author_subject,
                )
                .await;
            }
            (
                StatusCode::CREATED,
                Json(crate::commit_comments::CommitCommentResponse::from(comment)),
            )
                .into_response()
        }
        Err(e) => error_response(e),
    }
}

#[cfg(test)]
mod anchor_tests {
    use super::*;

    fn hunk(old_start: u32, old_lines: u32, new_start: u32, new_lines: u32) -> git::DiffHunk {
        git::DiffHunk {
            old_start,
            old_lines,
            new_start,
            new_lines,
            lines: Vec::new(),
        }
    }

    fn file(path: &str, hunks: Vec<git::DiffHunk>) -> git::FileChange {
        git::FileChange {
            path: path.to_string(),
            kind: git::ChangeKind::Modified,
            old_oid: None,
            new_oid: None,
            is_binary: false,
            hunks,
            truncated: false,
        }
    }

    /// `f.txt` changed at old line 2 / new line 2, one line of context on
    /// either side (`@@ -1,3 +1,3 @@`, matching the real `f.txt` change
    /// `get_mr_diff_over_budget_...`'s own fixture already uses).
    fn single_hunk_files() -> Vec<git::FileChange> {
        vec![file("f.txt", vec![hunk(1, 3, 1, 3)])]
    }

    #[test]
    fn a_line_inside_the_hunk_on_the_requested_side_is_a_real_position() {
        let files = single_hunk_files();
        assert!(anchor_range_in_diff(&files, "f.txt", DiffSide::New, 2, 2));
        assert!(anchor_range_in_diff(&files, "f.txt", DiffSide::Old, 2, 2));
        // The full 3-line hunk range, both ends inclusive.
        assert!(anchor_range_in_diff(&files, "f.txt", DiffSide::New, 1, 3));
    }

    #[test]
    fn a_line_number_outside_every_hunk_is_not_a_real_position() {
        let files = single_hunk_files();
        assert!(
            !anchor_range_in_diff(&files, "f.txt", DiffSide::New, 4, 4),
            "line 4 is past this hunk's own new_start+new_lines-1"
        );
        assert!(
            !anchor_range_in_diff(&files, "f.txt", DiffSide::Old, 0, 0),
            "line 0 is before this hunk's own old_start"
        );
    }

    #[test]
    fn a_range_spanning_past_one_hunk_into_the_next_is_rejected_even_though_each_end_is_individually_valid()
     {
        // Two separate hunks in the same file: lines 1-2 and lines 10-11
        // (new side). Line 2 and line 10 are each individually real
        // positions, but 2..=10 never appeared as one contiguous piece of
        // the diff -- the whole point of requiring both ends in the same
        // hunk.
        let files = vec![file("f.txt", vec![hunk(1, 2, 1, 2), hunk(9, 2, 9, 2)])];
        assert!(anchor_range_in_diff(&files, "f.txt", DiffSide::New, 1, 2));
        assert!(anchor_range_in_diff(&files, "f.txt", DiffSide::New, 9, 10));
        assert!(!anchor_range_in_diff(&files, "f.txt", DiffSide::New, 2, 10));
    }

    #[test]
    fn a_pure_addition_has_no_old_side_position_at_all() {
        // A newly added file: `git diff` hunk header `@@ -0,0 +1,3 @@`.
        let files = vec![file("new.txt", vec![hunk(0, 0, 1, 3)])];
        assert!(anchor_range_in_diff(&files, "new.txt", DiffSide::New, 1, 3));
        assert!(
            !anchor_range_in_diff(&files, "new.txt", DiffSide::Old, 1, 1),
            "an added file's diff has no old-side line at all (old_lines = 0)"
        );
    }

    #[test]
    fn the_wrong_path_never_matches_another_files_hunks() {
        let files = single_hunk_files();
        assert!(!anchor_range_in_diff(
            &files,
            "other.txt",
            DiffSide::New,
            2,
            2
        ));
    }
}
