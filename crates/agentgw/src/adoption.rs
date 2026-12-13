//! One adoption surface for REST and MCP, over the approved immutable source
//! (REQ-MAR-003, `managed-agent-operability` 4.1, design D3).
//!
//! The MCP tool `adopt_spec_change` and the REST route
//! `POST /systems/{id}/spec/changes/{slug}/repositories/{repo_id}/adopt` both go through
//! [`preview_adoption`] and [`apply_adoption`]: one reading of the approval fence, one
//! content check of `tasks.md` at the pinned commit, one DAG diff — never two copies that
//! drift. The merge-time reconciler (`apps/server/src/proposal_adoption.rs`) keeps its own
//! body: it is an existing, independently proven surface, and this module matches its
//! semantics for the deleted-branch case instead of replacing it.
//!
//! What the fence checks, in order, every time:
//! 1. the latest `proposal_created` provenance event names a merged Merge Request whose
//!    merge commit contains the approved commit (`merge_base(approved, merge) == approved`),
//!    so the merged MR identity — not the branch name — is what proves the adoption;
//! 2. when the source branch is gone, every approved proposal file (`artifact_paths`) is the
//!    same bytes at the approved commit and at the merge commit, so a deleted branch cannot
//!    smuggle different content through the merge;
//! 3. the checklist rows the store carries equal a fresh parse of `tasks.md` at the selected
//!    source commit — the store is never trusted where Git can be re-read. Adoption itself
//!    requires the caller's System Write authorization; proposal execution approval is a separate gate.
//!
//! The source branch is a navigation name ([`AdoptionIdentity::navigation`]), never the
//! authority. Internal proposals use their conversation-approved commit; external MR imports
//! use a merged MR only when its first-parent diff changed this change's `tasks.md`. Legacy
//! direct-push imports keep `created_from_sha` without inventing an MR approval. Apply refuses
//! a caller-supplied pin ([`AdoptionApplyPin`]) that is no longer current.

use common::{Error, Oid, RepoId};
use git::GitBackend;
use metadata::{AgentTaskRepository, MergeRequestRepository};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// What adoption is read and applied against. Borrowed, so the server and the gateway pass
/// their own handles without cloning them (the `ChangeTraceSource` pattern).
pub struct AdoptionSourceCtx<'a> {
    pub spec: &'a spec::SpecStore,
    pub metadata: &'a dyn metadata::MetadataRepository,
    pub agent_tasks: &'a dyn AgentTaskRepository,
    pub merge_requests: &'a dyn MergeRequestRepository,
    pub git_backend: &'a dyn GitBackend,
    pub db_pool: &'a PgPool,
}

/// The caller pins what it saw. `None` means "adopt the current source"; a value that is no
/// longer the selected source commit is refused, so a stale preview can never apply.
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct AdoptionApplyPin {
    pub pinned_commit: Option<String>,
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct AdoptionIdentity {
    /// Repository the change was created from (where its proposal lives).
    pub source_repo_id: Uuid,
    /// The proposal branch, when the change came from a conversation proposal; informative
    /// only — the authority is the selected source snapshot.
    pub branch: Option<String>,
    /// The exact source commit whose tasks.md was checked for adoption.
    pub source_commit: Option<String>,
    /// The merged MR whose merge commit supplies source_commit, when one was identified.
    pub source_merge_request_id: Option<Uuid>,
    /// The original conversationally approved proposal commit, when one exists.
    pub approved_commit: Option<String>,
    /// How the pin was reached: `branch_at_tip` (the branch still names the approved commit),
    /// `branch_deleted_verified_by_merge` (branch gone; verified through the merge commit),
    /// `branch_moved` (branch advanced; the approved commit itself is what was checked),
    /// `branch_unmerged` (the proposal Merge Request is not merged),
    /// `accepted_merge_request` (the source snapshot is a recorded merged MR commit), or
    /// `created_from_sha` (legacy source import without proposal provenance).
    pub navigation: String,
    pub intent_sha: Option<String>,
    pub spec_sha: Option<String>,
    pub proposal_merge_request_id: Option<Uuid>,
    /// `merged`, `not_merged`, or `none` (no proposal provenance).
    pub proposal_state: String,
    /// The durable execution plan, when one is already bound to the approved version.
    pub execution_plan_id: Option<Uuid>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AdoptionBlocker {
    /// Stable code a caller keys on, including source lookup and MR/change association failures.
    /// See the OpenSpec change for the complete blocker contract.
    pub code: String,
    pub detail: String,
}

/// One line of the checklist the apply would materialize this run.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct PlannedTask {
    pub spec_change_task_id: Option<Uuid>,
    pub number: Option<String>,
    /// The checklist text, verbatim after the checkbox and the ordinal.
    pub text: String,
    pub done: bool,
    /// Checklist ordinals this line declares itself dependent on.
    pub depends_on: Vec<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ExistingTask {
    pub task_id: Uuid,
    pub spec_change_task_id: Option<Uuid>,
    pub number: Option<String>,
    pub status: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AdoptionEdge {
    /// Checklist ordinal of the dependent line (`"2.1"`).
    pub from: String,
    /// Checklist ordinal of the blocking line.
    pub to: String,
    /// True when the blocker line is not a bound line of this repository (it belongs to
    /// another repository of the change).
    pub cross_repository: bool,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AdoptionPlan {
    /// Checklist lines the apply would create queue rows for.
    pub added: Vec<PlannedTask>,
    /// Lines already materialized in this repository, with their live queue status.
    pub existing: Vec<ExistingTask>,
    /// Adopted queue rows whose checklist line no longer exists in the store: worked work a
    /// re-import replaced. Never deleted silently; shown so a reconcile is a decision.
    pub orphaned: Vec<ExistingTask>,
    /// The dependency edges among the repository's adopted tasks, as adoption maintains them.
    pub edges: Vec<AdoptionEdge>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AdoptionPreview {
    pub slug: String,
    pub repo_id: Uuid,
    pub repository_change_id: Uuid,
    /// The D15 lifecycle state of this repository's change (`in_progress`, …).
    pub repository_change_status: String,
    pub identity: Option<AdoptionIdentity>,
    pub blockers: Vec<AdoptionBlocker>,
    pub plan: AdoptionPlan,
}

/// What an apply verified and materialized. REST and MCP take the repository's
/// own row and `tasks` and map each to its own response shape, so neither
/// hard-codes the other's serialization.
#[derive(Debug)]
pub struct AdoptionApplied {
    /// The whole repository-change row the apply transitioned (D15 lifecycle).
    pub repository_change: spec::StoredRepositoryChange,
    pub tasks: Vec<metadata::AgentTask>,
    /// The identity the apply verified, so the caller can carry it into the next preview.
    pub identity: Option<AdoptionIdentity>,
}

/// Provenance row for the proposal revision carried by a merged source MR.
#[derive(sqlx::FromRow)]
struct ProposalProvenanceRow {
    session_id: Uuid,
    action: String,
    branch: String,
    proposal_commit: String,
    intent_sha: String,
    spec_sha: String,
    mr_status: String,
    mr_id: Uuid,
}

/// The durable facts one fence resolution produces.
struct Fence {
    identity: Option<AdoptionIdentity>,
    /// What the checklist is checked against: the provenance-approved commit, or the source
    /// import sha for changes that never had a proposal.
    pinned_commit: Option<String>,
    approved_commit: Option<String>,
    approved_intent_sha: Option<String>,
    approved_spec_sha: Option<String>,
}

/// The change and the repository whose queue adoption is about, resolved once per call.
async fn scoped(
    source: &AdoptionSourceCtx<'_>,
    system_id: Uuid,
    slug: &str,
    repo_id: RepoId,
) -> Result<(spec::StoredChange, spec::StoredRepositoryChange), Error> {
    let change = source
        .spec
        .get_change(system_id, slug)
        .await?
        .ok_or_else(|| Error::NotFound(format!("spec change {slug:?} is not available")))?;
    let repository_change = source
        .spec
        .list_repository_changes(system_id, slug)
        .await?
        .into_iter()
        .find(|row| row.repo_id == repo_id)
        .ok_or_else(|| Error::NotFound(format!("repository {repo_id} is not in change {slug:?} scope")))?;
    Ok((change, repository_change))
}

/// Read-only: what adopting this repository would do, before anything is applied.
pub async fn preview_adoption(source: &AdoptionSourceCtx<'_>, system_id: Uuid, slug: &str, repo_id: RepoId) -> Result<AdoptionPreview, Error> {
    let (change, repository_change) = scoped(source, system_id, slug, repo_id).await?;
    let (fence, mut blockers) = resolve_fence(source, &change, repository_change.spec_change_id).await;
    blockers.extend(content_blockers(source, system_id, repository_change.spec_change_id, &change.source_repo_id, &change.slug, repo_id, &fence).await);
    if let Some(blocker) = uncertain_target_blocker(source, repository_change.spec_change_id).await? {
        blockers.push(blocker);
    }

    let snapshot_ids = snapshot_task_ids(source, repository_change.spec_change_id, &change.source_repo_id, &change.slug, fence.pinned_commit.as_deref()).await;
    match source.spec.tasks_bound_to_repository_change(source.metadata, system_id, slug, repository_change.id).await {
        Ok(bound_ids) if !bound_ids.iter().any(|id| snapshot_ids.contains(id)) => blockers.push(AdoptionBlocker {
            code: "no_tasks_bound".to_owned(),
            detail: "no task line of the change binds to this repository in the pinned tasks.md".to_owned(),
        }),
        Ok(bound_ids) => {
            let bound_ids: Vec<_> = bound_ids.into_iter().filter(|id| snapshot_ids.contains(id)).collect();
            // The queue rows this repository already carries decide added vs existing; rows
            // bound to checklist lines that vanished from the store are laid out separately
            // so a reconcile is a decision, never a silent drop.
            let adopted = adopted_into(source, repo_id, repository_change.id).await;
            // A cancelled task no longer holds its line: the line's work is still ahead, so it
            // is a line this re-adopt materializes a fresh task for (`metadata`'s adopt detaches
            // the cancelled link), not one already carried. A done or in-progress task keeps its
            // line.
            let adopted_line_ids: HashSet<Uuid> = adopted
                .iter()
                .filter(|row| row.status != metadata::AgentTaskStatus::Cancelled)
                .filter_map(|row| row.spec_change_task_id)
                .collect();
            let bound_set: HashSet<Uuid> = bound_ids.iter().copied().collect();

            let mut added = Vec::new();
            let mut edges = Vec::new();
            // The plan states what adoption materializes: the imported snapshot's stored
            // checkbox (`adopt`'s CASE reads `spec_change_task.done`), not the live
            // agent-task progress `change.tasks` carries -- before adoption nothing is
            // materialized, so that projection reads `false` for a checked source line.
            let stored_done: HashMap<Uuid, bool> = checklist_rows(source, repository_change.spec_change_id)
                .await
                .into_iter()
                .map(|row| (row.id, row.done))
                .collect();
            for line_id in &bound_ids {
                let Some(task) = change.task(*line_id) else { continue };
                if !adopted_line_ids.contains(line_id) {
                    added.push(PlannedTask {
                        spec_change_task_id: task.id,
                        number: task.number.clone(),
                        text: task.text.clone(),
                        done: task.id.as_ref().and_then(|id| HashMap::get(&stored_done, id)).copied().unwrap_or(task.done),
                        depends_on: task.fields.depends_on.clone(),
                    });
                }
                for dependency in &task.fields.depends_on {
                    let Some(target) = change.tasks.iter().find(|t| t.number.as_deref() == Some(dependency.as_str())) else { continue };
                    edges.push(AdoptionEdge {
                        from: task.number.clone().unwrap_or_else(unknown_line),
                        to: target.number.clone().unwrap_or_else(unknown_line),
                        cross_repository: !bound_set.contains(&target.id.unwrap_or_default()),
                    });
                }
            }

            let existing: Vec<ExistingTask> = adopted
                .iter()
                .filter(|row| row.spec_change_task_id.is_some_and(|id| bound_set.contains(&id)))
                .map(|row| ExistingTask {
                    task_id: row.id,
                    spec_change_task_id: row.spec_change_task_id,
                    number: row.spec_change_task_id.and_then(|id| change.task(id)).and_then(|task| task.number.clone()),
                    status: row.status.as_str().to_owned(),
                })
                .collect();
            let orphaned: Vec<ExistingTask> = adopted
                .iter()
                .filter(|row| row.spec_change_task_id.is_some_and(|id| !change.tasks.iter().any(|task| task.id == Some(id))))
                .map(|row| ExistingTask {
                    task_id: row.id,
                    spec_change_task_id: row.spec_change_task_id,
                    number: None,
                    status: row.status.as_str().to_owned(),
                })
                .collect();

            return Ok(AdoptionPreview {
                slug: slug.to_owned(),
                repo_id: repo_id.as_uuid(),
                repository_change_id: repository_change.id,
                repository_change_status: repository_change.status.as_str().to_owned(),
                identity: fence.identity,
                blockers,
                plan: AdoptionPlan { added, existing, orphaned, edges },
            });
        }
        Err(e) => blockers.push(AdoptionBlocker {
            code: "task_binding_refused".to_owned(),
            detail: format!("the change's checklist cannot be placed: {e}"),
        }),
    }

    // The resting shape: no bindings (or a binding refusal) leaves the plan structurally empty.
    Ok(AdoptionPreview {
        slug: slug.to_owned(),
        repo_id: repo_id.as_uuid(),
        repository_change_id: repository_change.id,
        repository_change_status: repository_change.status.as_str().to_owned(),
        identity: fence.identity,
        blockers,
        plan: AdoptionPlan { added: vec![], existing: vec![], orphaned: vec![], edges: vec![] },
    })
}

/// Applies the adoption: the fence and the content check run again, the caller's source pin is
/// verified against what they name, the durable execution plan is established, and then the
/// checklist materializes into the repository's queue (idempotent — `adopt` does not
/// duplicate rows and does not reopen work already in flight).
pub async fn apply_adoption(
    source: &AdoptionSourceCtx<'_>,
    subject: &str,
    system_id: Uuid,
    slug: &str,
    repo_id: RepoId,
    pin: Option<AdoptionApplyPin>,
) -> Result<AdoptionApplied, Error> {
    let (change, repository_change) = scoped(source, system_id, slug, repo_id).await?;
    if let Some(blocker) = uncertain_target_blocker(source, repository_change.spec_change_id).await? {
        return Err(Error::Conflict(format!("adoption is blocked: [{}] {}", blocker.code, blocker.detail)));
    }
    let (fence, mut blockers) = resolve_fence(source, &change, repository_change.spec_change_id).await;
    blockers.extend(content_blockers(source, system_id, repository_change.spec_change_id, &change.source_repo_id, &change.slug, repo_id, &fence).await);
    if !blockers.is_empty() {
        let detail = blockers
            .iter()
            .map(|blocker| format!("[{}] {}", blocker.code, blocker.detail))
            .collect::<Vec<_>>()
            .join("; ");
        return Err(Error::Conflict(format!("adoption is blocked: {detail}")));
    }

    // CAS on the source: the caller pinned an identity, so anything else is refused, with the
    // two identities named — the same shape the proposal queue uses for approval fences.
    if let Some(pinned_commit) = pin.and_then(|pin_value| pin_value.pinned_commit) {
        let current = fence.pinned_commit.clone();
        match current {
            Some(current_commit) if current_commit != pinned_commit => {
                return Err(Error::Conflict(format!(
                    "adoption refused: pinned_commit {pinned_commit} is not the current source commit {current_commit}; run the preview again"
                )));
            }
            Some(_) => {}
            None => {
                return Err(Error::Conflict("adoption refused: the source has no pinned commit to verify against".to_owned()));
            }
        }
    }

    let identity = fence.identity.as_ref().ok_or_else(|| Error::Other("the adoption fence resolved no identity".to_owned()))?;
    if let (Some(mr_id), Some(intent_sha), Some(spec_sha), Some(approved_commit)) =
        (identity.proposal_merge_request_id, fence.approved_intent_sha.clone(), fence.approved_spec_sha.clone(), fence.approved_commit.clone())
    {
        // One plan per approved version; a different version re-opens approval instead of
        // silently re-pinning the running plan (the uniqueness the store enforces).
        source.spec.ensure_execution_plan(repository_change.spec_change_id, mr_id, &intent_sha, &spec_sha, &approved_commit).await?;
    }

    let snapshot_ids = snapshot_task_ids(source, repository_change.spec_change_id, &change.source_repo_id, &change.slug, fence.pinned_commit.as_deref()).await;
    let bound_ids = source.spec.tasks_bound_to_repository_change(source.metadata, system_id, slug, repository_change.id).await?
        .into_iter()
        .filter(|id| snapshot_ids.contains(id))
        .collect::<Vec<_>>();
    if bound_ids.is_empty() {
        return Err(Error::InvalidInput("the change has no tasks to adopt from the pinned tasks.md".to_owned()));
    }
    let tasks = source.agent_tasks.adopt(repository_change.spec_change_id, repository_change.id, repo_id, slug, subject, &bound_ids).await?;
    if tasks.is_empty() {
        return Err(Error::InvalidInput("the change has no tasks to adopt".to_owned()));
    }
    let revision = match fence.pinned_commit.as_deref().and_then(|sha| Oid::new(sha.to_owned()).ok()) {
        Some(task_plan) => binding_revision(source, &change, repository_change.spec_change_id, &task_plan).await,
        None => BindingRevision::Unproven("the change has no approved task plan to resolve bindings against".to_owned()),
    };
    let updates = evidence_binding_updates(source, repository_change.spec_change_id, &change.source_repo_id, slug, fence.pinned_commit.as_deref(), &revision, &tasks).await;
    let tasks = if updates.is_empty() {
        tasks
    } else {
        source.agent_tasks.apply_evidence_bindings(repository_change.id, &updates).await?;
        let mut moved = Vec::with_capacity(tasks.len());
        for task in &tasks {
            moved.push(source.agent_tasks.get(task.id).await?);
        }
        moved
    };
    let active = source.spec.mark_repository_change_in_progress(system_id, slug, repo_id).await?;
    Ok(AdoptionApplied {
        repository_change: active,
        tasks,
        identity: fence.identity,
    })
}

async fn uncertain_target_blocker(source: &AdoptionSourceCtx<'_>, spec_change_id: Uuid) -> Result<Option<AdoptionBlocker>, Error> {
    let row: (String, Uuid, Option<Uuid>, Uuid) = sqlx::query_as(
        "SELECT historical_target_state, line_id, active_target_line_id, system_id FROM spec_change WHERE id = $1",
    )
    .bind(spec_change_id)
    .fetch_one(source.db_pool)
    .await
    .map_err(|e| Error::Other(format!("failed to resolve change target status: {e}")))?;
    let (historical_state, line_id, active_target, system_id) = row;
    // D-02: the owner may confirm the primary line, the line execution already
    // uses (each repository's default branch). Any other confirmed line still
    // waits for line-aware execution.
    let primary_line: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'main'",
    )
    .bind(system_id)
    .fetch_optional(source.db_pool)
    .await
    .map_err(|e| Error::Other(format!("failed to resolve the primary line: {e}")))?;
    let targets_primary = active_target.is_some() && active_target == primary_line;
    if !targets_primary && ((historical_state == "UNCERTAIN" && active_target != Some(line_id)) || active_target.is_some_and(|target| target != line_id)) {
        return Ok(Some(AdoptionBlocker {
            code: "uncertain_target".to_owned(),
            detail: "the change's historical target is uncertain or owner-confirmed for another line; adoption is disabled until execution supports that line".to_owned(),
        }));
    }
    Ok(None)
}

/// The accepted specification revision evidence bindings may be resolved against: the merge
/// commit of an accepted amendment of this change.
struct AcceptedRevision {
    oid: Oid,
    /// Why this revision differs from the approved task plan; `None` when it is the same one.
    advanced: Option<String>,
}

/// Which revision the evidence bindings of one change are resolved against. The approved task plan
/// stays the adoption fence; the delta spec and `.platform/tasks.yaml` may come from the change's
/// own later accepted amendment -- but only when that amendment is provable through the records
/// the platform already keeps.
enum BindingRevision {
    /// No later accepted amendment exists: the approved task plan is still the current revision.
    Plan,
    /// A later accepted amendment was proven; bindings resolve against it.
    Accepted(AcceptedRevision),
    /// A later accepted amendment exists, but its revision cannot be proven. The plan's bindings
    /// stay readable, yet they are not current -- the task must not look resolved.
    Unproven(String),
}

/// The pure half of the acceptance proof, so every rejection is a test case rather than an untested
/// branch. Any rejection means "stay with the approved task plan" (fail closed).
fn advanced_revision_verdict(
    is_accepted: bool,
    plan_is_ancestor: bool,
    delta_requirements: &[String],
    change_requirements: &[String],
) -> Result<(), &'static str> {
    if !is_accepted {
        return Err("the revision is not the merge commit of a merged amendment on its confirmed development line");
    }
    if !plan_is_ancestor {
        return Err("the approved task plan is not an ancestor of the revision");
    }
    if delta_requirements.is_empty() {
        return Err("the revision carries no delta spec for this change");
    }
    if !delta_requirements.iter().any(|wanted| change_requirements.iter().any(|known| known == wanted)) {
        return Err("the delta spec at the revision names no requirement of this change");
    }
    Ok(())
}

fn requirement_ids(capabilities: &[spec::Capability]) -> Vec<String> {
    capabilities
        .iter()
        .flat_map(|capability| capability.requirements.iter())
        .map(|requirement| match &requirement.id {
            spec::RequirementId::Stable(value) => value.clone(),
            spec::RequirementId::Provisional(value) => value.clone(),
        })
        .collect()
}

/// Resolves which revision the evidence bindings of this change belong to, from records the
/// platform already keeps. `created_from_sha` is mutable imported state, so it is never the revision
/// bindings are read at: it only says where to start looking for the newest merged amendment on this
/// change's spec path. Bindings then resolve against that amendment's merge commit (proven
/// accepted), or against the approved task plan when no amendment exists.
async fn binding_revision(
    source: &AdoptionSourceCtx<'_>,
    change: &spec::StoredChange,
    _spec_change_id: Uuid,
    task_plan: &Oid,
) -> BindingRevision {
    let spec_path = format!("openspec/changes/{}/specs", change.slug);
    let Some((commit, merge_request_id)) =
        latest_accepted_tasks_snapshot(source, &change.source_repo_id, &change.created_from_sha, &spec_path).await
    else {
        return BindingRevision::Plan;
    };
    let Ok(amendment) = Oid::new(commit) else {
        return BindingRevision::Unproven("the accepted amendment's merge commit does not resolve to a commit".to_owned());
    };
    if amendment == *task_plan {
        return BindingRevision::Plan;
    }
    let merged = matches!(
        source.merge_requests.get(merge_request_id).await,
        Ok(mr) if mr.status == metadata::MergeRequestStatus::Merged
    );
    let plan_is_ancestor = matches!(
        source.git_backend.merge_base(change.source_repo_id, task_plan.clone(), amendment.clone(), None).await,
        Ok(base) if base == *task_plan
    );
    let delta = read_capabilities(source, &change.source_repo_id, &amendment, &spec_path).await;
    let delta_requirements = requirement_ids(&delta);
    // "Names a requirement of this change" is read from the approved plan's own delta, so the check
    // does not lean on a mutable projection table: the amendment must still speak about a
    // requirement the approved task plan was written against.
    let plan_delta = read_capabilities(source, &change.source_repo_id, task_plan, &spec_path).await;
    let change_requirements = requirement_ids(&plan_delta);
    match advanced_revision_verdict(merged, plan_is_ancestor, &delta_requirements, &change_requirements) {
        Ok(()) => BindingRevision::Accepted(AcceptedRevision {
            oid: amendment.clone(),
            advanced: Some(format!(
                "evidence bindings resolved against the accepted amendment {amendment} while the approved task plan is {task_plan}"
            )),
        }),
        Err(reason) => {
            tracing::warn!(slug = %change.slug, amendment = %amendment, task_plan = %task_plan, reason, "evidence binding: keeping the approved task plan");
            BindingRevision::Unproven(format!("{reason} (amendment {amendment})"))
        }
    }
}

/// scenario-evidence-contract REQ-SEC-001: what each adopted task proves, resolved from the delta specs, the accepted specs and
/// `.platform/tasks.yaml` at the pinned commit. Nothing that cannot be read fails the adoption: an unreadable source reads as
/// absent, so a scenario a task names stays unresolved and blocks that task, never the whole change.
async fn evidence_binding_updates(
    source: &AdoptionSourceCtx<'_>,
    spec_change_id: Uuid,
    source_repo_id: &RepoId,
    slug: &str,
    pinned: Option<&str>,
    revision: &BindingRevision,
    tasks: &[metadata::AgentTask],
) -> Vec<metadata::EvidenceBindingUpdate> {
    let Some(pin_oid) = pinned.and_then(|commit| Oid::new(commit.to_owned()).ok()) else { return Vec::new() };
    // The approved task plan stays the fence; the delta and the task graph come from the accepted
    // amendment when one was proven, and from the plan revision otherwise.
    let (evidence_oid, advanced, unproven) = match revision {
        BindingRevision::Plan => (pin_oid.clone(), None, None),
        BindingRevision::Accepted(row) => (row.oid.clone(), row.advanced.clone(), None),
        BindingRevision::Unproven(reason) => (pin_oid.clone(), None, Some(reason.clone())),
    };
    let read_at = |oid: Oid, path: String| async move {
        source.git_backend.read_blob_at_path(*source_repo_id, oid, &path).await.ok().flatten()
    };
    let Some(tasks_md) = read_at(pin_oid.clone(), format!("openspec/changes/{slug}/tasks.md")).await else { return Vec::new() };
    let Ok(parsed) = spec::parse_tasks(&String::from_utf8_lossy(&tasks_md)) else { return Vec::new() };
    let delta = read_capabilities(source, source_repo_id, &evidence_oid, &format!("openspec/changes/{slug}/specs")).await;
    let accepted = read_capabilities(source, source_repo_id, &evidence_oid, "openspec/specs").await;
    let task_graph = read_at(evidence_oid.clone(), ".platform/tasks.yaml".to_owned()).await;

    let rows: Vec<(Uuid, String)> = sqlx::query_as("SELECT id, text FROM spec_change_task WHERE spec_change_id = $1")
        .bind(spec_change_id)
        .fetch_all(source.db_pool)
        .await
        .unwrap_or_default();
    let mut updates = Vec::new();
    for task in tasks {
        let Some(task_id) = task.spec_change_task_id else { continue };
        let Some((_, text)) = rows.iter().find(|(id, _)| *id == task_id) else { continue };
        let Some(line) = parsed.iter().find(|line| line.text == *text) else { continue };
        let mut binding = spec::bind_task_evidence(&line.fields, &delta, &accepted, task_graph.as_deref());
        if let Some(reason) = &unproven {
            binding.unresolved.push(spec::UnresolvedScenario {
                requirement_id: None,
                scenario_name: None,
                reason: format!("{reason}; the approved task plan's bindings are not current"),
                blocking: true,
            });
        }
        if !binding.is_empty() {
            binding.sources = Some(spec::EvidenceSources {
                task_plan_sha: pin_oid.to_string(),
                evidence_source_sha: evidence_oid.to_string(),
                advanced: advanced.clone(),
            });
        }
        updates.push(metadata::EvidenceBindingUpdate {
            spec_change_task_id: task_id,
            blocking: binding.blocking_reason().is_some(),
            binding: if binding.is_empty() { None } else { serde_json::to_value(&binding).ok() },
        });
    }
    updates
}

/// Every `<dir>/<capability>/spec.md` that parses, at `commit`.
async fn read_capabilities(source: &AdoptionSourceCtx<'_>, repo: &RepoId, commit: &Oid, dir: &str) -> Vec<spec::Capability> {
    let Ok(Some(entries)) = source.git_backend.list_tree(*repo, commit.clone(), dir).await else { return Vec::new() };
    let mut out = Vec::new();
    for entry in entries.into_iter().filter(|entry| entry.is_dir) {
        let path = format!("{dir}/{}/spec.md", entry.name);
        if let Ok(Some(blob)) = source.git_backend.read_blob_at_path(*repo, commit.clone(), &path).await
            && let Ok(capability) = spec::parse(&entry.name, &String::from_utf8_lossy(&blob))
        {
            out.push(capability);
        }
    }
    out
}

fn unknown_line() -> String {
    "item".to_owned()
}

/// The queue rows this repository already carries for one repository change.
async fn adopted_into(source: &AdoptionSourceCtx<'_>, repo_id: RepoId, repository_change_id: Uuid) -> Vec<metadata::AgentTask> {
    source
        .agent_tasks
        .list_for_repo(repo_id, None)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|row| row.repository_change_id == Some(repository_change_id))
        .collect()
}

/// Reads the fence for a merged conversation proposal — or the absence of one. Never
/// mutates: the same resolution answers previews and CAS-checks applies.
async fn resolve_fence(source: &AdoptionSourceCtx<'_>, change: &spec::StoredChange, spec_change_id: Uuid) -> (Fence, Vec<AdoptionBlocker>) {
    let mut blockers: Vec<AdoptionBlocker> = Vec::new();
    let mut fence = Fence {
        identity: None,
        pinned_commit: Some(change.created_from_sha.clone()),
        approved_commit: None,
        approved_intent_sha: None,
        approved_spec_sha: None,
    };
    // A conversation-produced change is fenced by its own provenance, never by
    // `created_from_sha`: the importer rewrites that column on every push to the default
    // branch, so keying the MR off it would lose the proposal after any later merge.
    let proposal_row: Result<Option<ProposalProvenanceRow>, sqlx::Error> = sqlx::query_as(
        "SELECT ce.session_id AS session_id, ce.payload->>'action' AS action, ce.payload->>'branch' AS branch, ce.payload->>'commit' AS proposal_commit, ce.payload->>'intent_sha' AS intent_sha, ce.payload->>'spec_sha' AS spec_sha, mr.status AS mr_status, mr.id AS mr_id \
         FROM conversation_event ce \
         JOIN conversation_session cs ON cs.id = ce.session_id \
         JOIN merge_request mr ON mr.id = (ce.payload->>'merge_request_id')::uuid \
         WHERE cs.repo_id = $1 AND ce.kind = 'provenance' \
           AND ce.payload->>'action' IN ('proposal_created', 'proposal_updated') \
           AND COALESCE(ce.payload->>'change_slug', substring(ce.payload->>'branch' from '^agent/proposal/[^/]+/([^/]+)')) = $2 \
           AND ce.id = (SELECT latest.id FROM conversation_event latest WHERE latest.session_id = cs.id AND latest.kind = 'provenance' AND latest.payload->>'merge_request_id' = mr.id::text AND latest.payload->>'action' IN ('proposal_created', 'proposal_updated') ORDER BY latest.sequence DESC LIMIT 1) \
         ORDER BY ce.created_at DESC, ce.sequence DESC LIMIT 1",
    )
    .bind(change.source_repo_id.as_uuid())
    .bind(&change.slug)
    .fetch_optional(source.db_pool)
    .await;
    let proposal_row = match proposal_row {
        Ok(row) => row,
        Err(error) => {
            blockers.push(AdoptionBlocker {
                code: "source_lookup_failed".to_owned(),
                detail: format!("conversation provenance could not be resolved: {error}"),
            });
            return (fence, blockers);
        }
    };

    let Some(ProposalProvenanceRow { session_id, action, branch, proposal_commit, intent_sha: proposal_intent_sha, spec_sha: proposal_spec_sha, mr_status, mr_id }) = proposal_row else {
        // No conversation produced this change. The accepted source is the latest
        // merged MR that actually changed this change's tasks.md; the commit the
        // importer last saw is often just the newest unrelated merge on the branch.
        // A direct push import without such an MR keeps created_from_sha.
        let path = format!("openspec/changes/{}/tasks.md", change.slug);
        let (source_commit, source_merge_request_id, navigation) =
            match latest_accepted_tasks_snapshot(source, &change.source_repo_id, &change.created_from_sha, &path).await {
                Some((commit, id)) => (commit, Some(id), "accepted_merge_request"),
                None => (change.created_from_sha.clone(), None, "created_from_sha"),
            };
        fence.pinned_commit = Some(source_commit.clone());
        fence.identity = Some(AdoptionIdentity {
            source_repo_id: change.source_repo_id.as_uuid(),
            branch: None,
            source_commit: Some(source_commit),
            source_merge_request_id,
            approved_commit: None,
            navigation: navigation.to_owned(),
            intent_sha: None,
            spec_sha: None,
            proposal_merge_request_id: None,
            proposal_state: "none".to_owned(),
            execution_plan_id: None,
        });
        return (fence, blockers);
    };

    let (approved_commit, intent_sha, spec_sha) = if action == "proposal_created" {
        (proposal_commit.clone(), proposal_intent_sha.clone(), proposal_spec_sha.clone())
    } else {
        let approval: Result<Option<(String, String, String)>, sqlx::Error> = sqlx::query_as(
            "SELECT payload->>'commit', payload->>'intent_sha', payload->>'spec_sha' \
             FROM conversation_event \
             WHERE session_id = $1 AND kind = 'provenance' AND payload->>'action' = 'proposal_created' \
               AND COALESCE(payload->>'change_slug', substring(payload->>'branch' from '^agent/proposal/[^/]+/([^/]+)')) = $2 \
             ORDER BY sequence ASC LIMIT 1",
        )
        .bind(session_id)
        .bind(&change.slug)
        .fetch_optional(source.db_pool)
        .await;
        let approval = match approval {
            Ok(Some(approval)) => approval,
            Ok(None) => {
                blockers.push(AdoptionBlocker {
                    code: "conversation_approval_missing".to_owned(),
                    detail: "the updated proposal has no original conversation approval to preserve".to_owned(),
                });
                return (fence, blockers);
            }
            Err(error) => {
                blockers.push(AdoptionBlocker {
                    code: "source_lookup_failed".to_owned(),
                    detail: format!("original conversation approval could not be resolved: {error}"),
                });
                return (fence, blockers);
            }
        };
        if proposal_intent_sha != approval.1 || proposal_spec_sha != approval.2 {
            blockers.push(AdoptionBlocker {
                code: "conversation_approval_out_of_date".to_owned(),
                detail: "the updated proposal refers to a different intent/spec version than the original conversation approval".to_owned(),
            });
            return (fence, blockers);
        }
        approval
    };

    // The proposal version carried by this MR must be part of the merge that adopted it;
    // an amendment's content review does not overwrite the original conversation approval.
    let merge_commit = match source.merge_requests.get(mr_id).await {
        Ok(mr) => mr.merge_commit_oid.map(|oid| oid.to_string()),
        Err(error) => {
            blockers.push(AdoptionBlocker {
                code: "source_lookup_failed".to_owned(),
                detail: format!("proposal merge request {mr_id} could not be read: {error}"),
            });
            None
        }
    };

    let navigation = if mr_status != "merged" {
        blockers.push(AdoptionBlocker {
            code: "proposal_not_merged".to_owned(),
            detail: format!("the approved proposal merge request is {mr_status}, not merged"),
        });
        "branch_unmerged".to_owned()
    } else {
        match (merge_commit.clone(), Oid::new(proposal_commit.clone())) {
            (Some(merge_hex), Ok(proposal_oid)) => match Oid::new(merge_hex.clone()) {
                Ok(merge_oid) => match source.git_backend.merge_base(change.source_repo_id, proposal_oid.clone(), merge_oid, None).await {
                    Ok(base) if base == proposal_oid => {}
                    Ok(_) => blockers.push(AdoptionBlocker {
                        code: "approved_commit_not_in_merge".to_owned(),
                        detail: format!("proposal commit {proposal_commit} is not contained in merge request {mr_id}'s merge commit"),
                    }),
                    Err(e) => blockers.push(AdoptionBlocker {
                        code: "approved_commit_not_in_merge".to_owned(),
                        detail: format!("proposal commit {proposal_commit} cannot be proven contained in merge request {mr_id}'s merge commit: {e}"),
                    }),
                },
                Err(e) => blockers.push(AdoptionBlocker {
                    code: "merge_commit_missing".to_owned(),
                    detail: format!("stored merge commit of merge request {mr_id} is invalid: {e}"),
                }),
            },
            (Some(_), Err(e)) => blockers.push(AdoptionBlocker {
                code: "merge_commit_missing".to_owned(),
                detail: format!("stored proposal commit is invalid: {e}"),
            }),
            (None, _) => blockers.push(AdoptionBlocker {
                code: "merge_commit_missing".to_owned(),
                detail: format!("merge request {mr_id} has no merge commit recorded"),
            }),
        }

        // The branch is navigation. Its only remaining use: when it is gone, the proposal
        // version submitted to this MR is re-read at its merge commit and compared bytewise.
        let refs = source.git_backend.list_refs(change.source_repo_id).await.unwrap_or_default();
        let branch_tip = refs.iter().find(|r| r.name == format!("refs/heads/{branch}")).map(|r| r.target.clone());
        match branch_tip {
            Some(tip) if tip.as_str() == proposal_commit => "branch_at_tip".to_owned(),
            Some(_) => "branch_moved".to_owned(),
            None => {
                if merge_artifacts_divergent(source, &change.source_repo_id, mr_id, &proposal_commit).await {
                    blockers.push(AdoptionBlocker {
                        code: "proposal_content_changed_after_merge".to_owned(),
                        detail: format!("proposal files in merge request {mr_id}'s merge commit differ from the submitted proposal commit {proposal_commit}"),
                    });
                }
                "branch_deleted_verified_by_merge".to_owned()
            }
        }
    };

    // The merge fence above establishes the approved proposal identity and immutable source.
    // The authorized System Write adoption call is the explicit approval to enqueue its tasks;
    // no Conversation approval row is required for imported or conversation-originated changes.

    // A later ordinary MR that extended tasks.md is an accepted snapshot too:
    // the change is routinely amended by reviewed docs MRs after its proposal,
    // and those edits are not conversation `proposal_updated` events. The
    // original approval still fences the intent/spec; this only moves the pin.
    let (source_commit, source_merge_request_id) = match latest_accepted_tasks_snapshot(
        source,
        &change.source_repo_id,
        &change.created_from_sha,
        &format!("openspec/changes/{}/tasks.md", change.slug),
    )
    .await
    {
        Some((commit, id)) => (commit, id),
        None => (merge_commit.clone().unwrap_or_else(|| change.created_from_sha.clone()), mr_id),
    };
    fence.pinned_commit = Some(source_commit.clone());
    fence.approved_commit = Some(approved_commit.clone());
    fence.approved_intent_sha = Some(intent_sha.clone());
    fence.approved_spec_sha = Some(spec_sha.clone());
    fence.identity = Some(AdoptionIdentity {
        source_repo_id: change.source_repo_id.as_uuid(),
        branch: Some(branch),
        source_commit: Some(source_commit),
        source_merge_request_id: Some(source_merge_request_id),
        approved_commit: Some(approved_commit),
        navigation,
        intent_sha: Some(intent_sha),
        spec_sha: Some(spec_sha),
        proposal_merge_request_id: Some(mr_id),
        proposal_state: mr_status,
        execution_plan_id: source.spec.get_execution_plan(spec_change_id).await.ok().flatten().map(|plan| plan.id),
    });
    (fence, blockers)
}

#[cfg(test)]
mod revision_verdict_tests {
    use super::advanced_revision_verdict;

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    /// The accepted precondition: an amendment on the confirmed line, descended from the approved
    /// plan, still naming a requirement of this change.
    #[test]
    fn an_amendment_on_the_confirmed_line_is_accepted() {
        assert_eq!(
            advanced_revision_verdict(true, true, &ids(&["REQ-SDEL-001", "REQ-SDEL-002"]), &ids(&["REQ-SDEL-001"])),
            Ok(())
        );
    }

    /// A candidate the lifecycle never accepted (no merged amendment) must never lift a binding.
    #[test]
    fn a_candidate_outside_the_accepted_lifecycle_is_refused() {
        assert!(advanced_revision_verdict(false, true, &ids(&["REQ-SDEL-001"]), &ids(&["REQ-SDEL-001"])).is_err());
    }

    /// An amendment that does not descend from the approved plan cannot be the later accepted state
    /// of this plan.
    #[test]
    fn a_revision_that_does_not_descend_from_the_task_plan_is_refused() {
        assert!(advanced_revision_verdict(true, false, &ids(&["REQ-SDEL-001"]), &ids(&["REQ-SDEL-001"])).is_err());
    }

    /// A revision carrying no delta for this change proves nothing about this change.
    #[test]
    fn a_revision_without_the_change_delta_is_refused() {
        assert!(advanced_revision_verdict(true, true, &ids(&[]), &ids(&["REQ-SDEL-001"])).is_err());
    }

    /// A delta that names requirements this change never had belongs to another change (or to a
    /// rewrite), and must not resolve this change's bindings.
    #[test]
    fn a_delta_naming_foreign_requirements_is_refused() {
        assert!(advanced_revision_verdict(true, true, &ids(&["REQ-OTHER-009"]), &ids(&["REQ-SDEL-001"])).is_err());
    }

    /// The decision is a pure function of its proofs, so a repeated reconciliation reaches the same
    /// revision rather than drifting.
    #[test]
    fn the_decision_is_deterministic() {
        let first = advanced_revision_verdict(true, true, &ids(&["REQ-SDEL-001"]), &ids(&["REQ-SDEL-001"]));
        let second = advanced_revision_verdict(true, true, &ids(&["REQ-SDEL-001"]), &ids(&["REQ-SDEL-001"]));
        assert_eq!(first, second);
    }
}

/// The latest merged MR whose first-parent diff changed this change's
/// `tasks.md` and whose merge commit the imported projection already contains.
/// This is how a later reviewed MR that extends the checklist becomes the
/// accepted source snapshot without pretending it was a conversation amendment.
async fn latest_accepted_tasks_snapshot(
    source: &AdoptionSourceCtx<'_>,
    repo_id: &RepoId,
    created_from_sha: &str,
    path: &str,
) -> Option<(String, Uuid)> {
    let created = Oid::new(created_from_sha.to_owned()).ok()?;
    // The candidate set is the handful of commits on the imported branch's own
    // line that touched this file, not every merged MR in the repository: the
    // former is one git walk with a pathspec, the latter is a git read per MR.
    let touching = source.git_backend.first_parent_commits_touching_path(*repo_id, created, path).await.ok()?;
    for merge_oid in touching {
        if let Ok(Some(mr)) = source.merge_requests.find_by_merge_commit(*repo_id, &merge_oid).await {
            return Some((merge_oid.to_string(), mr.id));
        }
    }
    None
}

/// With the branch gone, the merge is the only copy of the submitted proposal left in Git;
/// the fence requires its artifact bytes to survive into that merge unchanged.
async fn merge_artifacts_divergent(source: &AdoptionSourceCtx<'_>, source_repo_id: &RepoId, mr_id: Uuid, proposal_commit: &str) -> bool {
    let row: Option<(Option<String>, Option<serde_json::Value>)> = sqlx::query_as(
        "SELECT mr.merge_commit_oid, ce.payload->'artifact_paths' FROM conversation_event ce \
         JOIN merge_request mr ON mr.id = (ce.payload->>'merge_request_id')::uuid \
         WHERE ce.payload->>'merge_request_id' = $1 AND ce.kind = 'provenance' AND ce.payload->>'action' IN ('proposal_created', 'proposal_updated') \
           AND ce.id = (SELECT latest.id FROM conversation_event latest WHERE latest.session_id = ce.session_id AND latest.kind = 'provenance' AND latest.payload->>'merge_request_id' = $1 AND latest.payload->>'action' IN ('proposal_created', 'proposal_updated') ORDER BY latest.sequence DESC LIMIT 1) \
         ORDER BY ce.sequence DESC LIMIT 1",
    )
    .bind(mr_id.to_string())
    .fetch_optional(source.db_pool)
    .await
    .ok()
    .flatten();
    let Some((Some(merge_hex), artifact_paths)) = row else {
        return true; // cannot verify: refuse rather than weaken the fence
    };
    let (Ok(proposal_oid), Ok(merge_oid)) = (Oid::new(proposal_commit.to_owned()), Oid::new(merge_hex)) else {
        return true;
    };
    for path in artifact_paths.as_ref().and_then(serde_json::Value::as_array).unwrap_or(&Vec::new()).iter().filter_map(serde_json::Value::as_str) {
        let proposal_blob = source.git_backend.read_blob_at_path(*source_repo_id, proposal_oid.clone(), path).await;
        let merged_blob = source.git_backend.read_blob_at_path(*source_repo_id, merge_oid.clone(), path).await;
        if !matches!((proposal_blob, merged_blob), (Ok(Some(a)), Ok(Some(b))) if a == b) {
            return true;
        }
    }
    false
}

/// The checklist rows the store carries, in checklist order: the content check compares a
/// fresh parse of the approved file against exactly these. A row whose every task is cancelled
/// is left out: the projection keeps such a row for history after its line leaves `tasks.md`,
/// and it is not a line the approved file still asks for. A row with any live task stays.
/// One stored checklist row with the flag that decides its place in the drift comparison: a row
/// whose `agent_task` links are all cancelled is RETIRED. The work the line names is still
/// ahead, so a retired row is invisible to the comparison in BOTH directions -- absent from
/// `tasks.md` it is not a dropped line (the projection keeps it as history), present in
/// `tasks.md` it is not drift either: a re-adopt gives the line a fresh task while the
/// cancelled one retires its line link (`metadata`'s own adopt does the detaching). A row with
/// any non-cancelled task stays visible in both directions.
#[derive(sqlx::FromRow)]
struct ChecklistRow {
    id: Uuid,
    section: Option<String>,
    number: Option<String>,
    text: String,
    done: bool,
    retired: bool,
}

async fn checklist_rows(source: &AdoptionSourceCtx<'_>, spec_change_id: Uuid) -> Vec<ChecklistRow> {
    sqlx::query_as(
        "SELECT sct.id, sct.section, sct.number, sct.text, sct.done, \
                (EXISTS (SELECT 1 FROM agent_task at WHERE at.spec_change_task_id = sct.id) \
                 AND NOT EXISTS (SELECT 1 FROM agent_task at WHERE at.spec_change_task_id = sct.id AND at.status <> 'cancelled')) AS retired \
         FROM spec_change_task sct \
         WHERE sct.spec_change_id = $1 \
         ORDER BY sct.position",
    )
        .bind(spec_change_id)
        .fetch_all(source.db_pool)
        .await
        .unwrap_or_default()
}

/// The rows represented by the immutable checklist snapshot. Retired rows remain in the
/// projection for history, but a removed line must not return to the queue on re-adoption.
async fn snapshot_task_ids(source: &AdoptionSourceCtx<'_>, spec_change_id: Uuid, source_repo_id: &RepoId, slug: &str, pinned: Option<&str>) -> HashSet<Uuid> {
    let Some(pinned) = pinned.and_then(|commit| Oid::new(commit.to_owned()).ok()) else { return HashSet::new() };
    let path = format!("openspec/changes/{slug}/tasks.md");
    let Ok(Some(blob)) = source.git_backend.read_blob_at_path(*source_repo_id, pinned, &path).await else { return HashSet::new() };
    let Ok(tasks) = spec::parse_tasks(&String::from_utf8_lossy(&blob)) else { return HashSet::new() };
    checklist_rows(source, spec_change_id).await
        .into_iter()
        .filter(|row| tasks.iter().any(|task| {
            task.section == row.section && task.number == row.number && task.text == row.text
        }))
        .map(|row| row.id)
        .collect()
}

async fn content_blockers(source: &AdoptionSourceCtx<'_>, system_id: Uuid, spec_change_id: Uuid, source_repo_id: &RepoId, slug: &str, repo_id: RepoId, fence: &Fence) -> Vec<AdoptionBlocker> {
    let Some(pinned) = fence.pinned_commit.clone() else {
        return vec![AdoptionBlocker {
            code: "source_content_unavailable".to_owned(),
            detail: "the change carries no pinned commit to verify against".to_owned(),
        }];
    };
    let mut blockers = pin_content_blockers(source, spec_change_id, source_repo_id, slug, &pinned).await;
    blockers.extend(scope_blockers(source, system_id, source_repo_id, slug, repo_id, &pinned).await);
    blockers
}

/// The other half of the approval fence: `scope.yaml` at the pinned commit is
/// what the approved proposal declared, while the importer keeps moving the
/// repository rows to the current default branch. Without this check a
/// repository added to the scope after approval becomes adoptable although no
/// approved artifact ever named it.
async fn scope_blockers(source: &AdoptionSourceCtx<'_>, system_id: Uuid, source_repo_id: &RepoId, slug: &str, repo_id: RepoId, pinned: &str) -> Vec<AdoptionBlocker> {
    let path = format!("openspec/changes/{slug}/scope.yaml");
    let Ok(pin_oid) = Oid::new(pinned.to_owned()) else {
        return Vec::new(); // an invalid pin is already `source_content_unavailable`
    };
    let blob = match source.git_backend.read_blob_at_path(*source_repo_id, pin_oid, &path).await {
        Ok(Some(blob)) => blob,
        Ok(None) => return Vec::new(), // legacy change: no declared scope at the approved commit
        Err(e) => {
            return vec![AdoptionBlocker {
                code: "scope_content_unavailable".to_owned(),
                detail: format!("{path} at the pinned commit {pinned} cannot be read: {e}"),
            }];
        }
    };
    let pinned_scope = match spec::parse_scope_file(&String::from_utf8_lossy(&blob)) {
        Ok(ids) => ids,
        Err(e) => {
            return vec![AdoptionBlocker {
                code: "scope_content_unavailable".to_owned(),
                detail: format!("{path} at the pinned commit {pinned} does not parse: {e}"),
            }];
        }
    };
    let imported_scope = match source.spec.change_scope(system_id, slug).await {
        Ok(ids) => ids,
        Err(e) => {
            return vec![AdoptionBlocker {
                code: "scope_content_unavailable".to_owned(),
                detail: format!("the imported scope of {slug} cannot be read: {e}"),
            }];
        }
    };
    let imported_ids: Vec<Uuid> = imported_scope.iter().map(|repo| repo.as_uuid()).collect();
    let mut blockers = Vec::new();
    if pinned_scope != imported_ids {
        let pinned_set: HashSet<Uuid> = pinned_scope.iter().copied().collect();
        let imported_set: HashSet<Uuid> = imported_ids.iter().copied().collect();
        let mut added = Vec::new();
        for id in imported_ids.iter().filter(|id| !pinned_set.contains(id)) {
            added.push(repository_label(source, *id).await);
        }
        let mut removed = Vec::new();
        for id in pinned_scope.iter().filter(|id| !imported_set.contains(id)) {
            removed.push(repository_label(source, *id).await);
        }
        let detail = if added.is_empty() && removed.is_empty() {
            format!("{path} at the pinned commit {pinned} declares the same repositories in a different order than the imported change")
        } else {
            let mut parts = Vec::new();
            if !added.is_empty() {
                parts.push(format!("added after approval: {}", added.join(", ")));
            }
            if !removed.is_empty() {
                parts.push(format!("removed after approval: {}", removed.join(", ")));
            }
            format!("{path} at the pinned commit {pinned} disagrees with the imported change ({}); the approved proposal named only [{}]", parts.join("; "), pinned_scope.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(", "))
        };
        blockers.push(AdoptionBlocker { code: "scope_out_of_sync".to_owned(), detail });
    }
    if !pinned_scope.contains(&repo_id.as_uuid()) {
        blockers.push(AdoptionBlocker {
            code: "repository_outside_approved_scope".to_owned(),
            detail: format!("repository {} is not named by {path} at the pinned commit {pinned}; the import added it after approval, so no approved proposal covers adopting work into it", repository_label(source, repo_id.as_uuid()).await),
        });
    }
    blockers
}

async fn repository_label(source: &AdoptionSourceCtx<'_>, id: Uuid) -> String {
    match source.metadata.get_repository(RepoId::new(id)).await {
        Ok(repository) => format!("{} ({id})", repository.path.as_str()),
        Err(_) => id.to_string(),
    }
}

/// A checklist line the parser could not number keeps its ordinal in the text
/// (`1a.2 ...`). When a later commit renumbers it (`1.6 ...`), the stored row is
/// the same line, not drift.
fn normalized_line_text(text: &str) -> &str {
    let trimmed = text.trim_start();
    let Some((token, rest)) = trimmed.split_once(char::is_whitespace) else { return trimmed };
    let mut parts = token.split('.');
    let (Some(major), Some(minor), None) = (parts.next(), parts.next(), parts.next()) else { return trimmed };
    let major_ok = !major.is_empty() && major.chars().all(|character| character.is_ascii_alphanumeric()) && major.chars().any(|character| character.is_ascii_digit());
    let minor_ok = !minor.is_empty() && minor.chars().all(|character| character.is_ascii_digit());
    if major_ok && minor_ok { rest.trim_start() } else { trimmed }
}

async fn pin_content_blockers(source: &AdoptionSourceCtx<'_>, spec_change_id: Uuid, source_repo_id: &RepoId, slug: &str, pinned: &str) -> Vec<AdoptionBlocker> {
    let path = format!("openspec/changes/{slug}/tasks.md");
    let Ok(pin_oid) = Oid::new(pinned.to_owned()) else {
        return vec![AdoptionBlocker {
            code: "source_content_unavailable".to_owned(),
            detail: format!("the pinned commit {pinned} is not a valid commit name"),
        }];
    };
    let blob = match source.git_backend.read_blob_at_path(*source_repo_id, pin_oid.clone(), &path).await {
        Ok(Some(blob)) => blob,
        Ok(None) => {
            return vec![AdoptionBlocker {
                code: "source_content_unavailable".to_owned(),
                detail: format!("{path} does not exist at the pinned commit {pinned}"),
            }];
        }
        Err(e) => {
            return vec![AdoptionBlocker {
                code: "source_content_unavailable".to_owned(),
                detail: format!("{path} at the pinned commit {pinned} cannot be read: {e}"),
            }];
        }
    };
    let parsed = match spec::parse_tasks(&String::from_utf8_lossy(&blob)) {
        Ok(tasks) => tasks,
        Err(e) => {
            return vec![AdoptionBlocker {
                code: "source_content_unavailable".to_owned(),
                detail: format!("{path} at the pinned commit {pinned} does not parse as a checklist: {e}"),
            }];
        }
    };
    // Every row of the store must be exactly what the approved file parses to, on both sides of
    // the retirement rule: a retired row (all its tasks cancelled) is invisible in both
    // directions, so a line that stays in the file is not drift, and a row the file dropped is
    // not a dropped line either. Where the visible halves disagree, adopting would materialize
    // content no approval ever covered.
    let rows = checklist_rows(source, spec_change_id).await;
    let retired: HashSet<(Option<&str>, Option<&str>)> = rows
        .iter()
        .filter(|row| row.retired)
        .map(|row| (row.section.as_deref(), row.number.as_deref()))
        .collect();
    let mut visible: Vec<_> = parsed
        .iter()
        .filter(|task| !retired.contains(&(task.section.as_deref(), task.number.as_deref())))
        .collect();
    visible.sort_by(|a, b| (&a.section, &a.number, &a.text).cmp(&(&b.section, &b.number, &b.text)));
    let parsed_texts: HashSet<&str> = visible.iter().map(|task| normalized_line_text(&task.text)).collect();
    let mut stored: Vec<_> = rows
        .iter()
        .filter(|row| !row.retired)
        .filter(|row| {
            // A row the pinned file no longer carries under this number, but whose
            // text is still present, is a renumbered line, not a dropped one.
            let number_present = visible.iter().any(|task| task.number.as_deref() == row.number.as_deref());
            number_present || !parsed_texts.contains(normalized_line_text(&row.text))
        })
        .collect();
    stored.sort_by(|a, b| (&a.section, &a.number, &a.text).cmp(&(&b.section, &b.number, &b.text)));
    let mismatch = visible.len() != stored.len()
        || visible.iter().zip(stored.iter()).any(|(task, row)| {
            task.section != row.section || task.number != row.number || task.text != row.text || task.done != row.done
        });
    if mismatch {
        return vec![AdoptionBlocker {
            code: "source_out_of_sync".to_owned(),
            detail: format!("{path} at the pinned commit {pinned} is not what the change stored"),
        }];
    }
    vec![]
}
