//! The Postgres projection of a System's parsed OpenSpec tree (task 9a-4,
//! `db/changelogs/0065-spec-projection.sql`). Owns `spec_source`/
//! `spec_capability`/`spec_requirement`/`spec_scenario`/`spec_finding`
//! directly — the same "domain-specific tables, not routed through
//! `metadata`" convention `crates/architecture` and `crates/secrets`
//! already established. See `0065`'s own migration comment for why the
//! schema is shaped the way it is, in particular why `requirement_key`
//! carries a *second* uniqueness constraint keyed on `repo_id` alone —
//! that is decision **D5** (a requirement id is claimed once across a
//! whole System's spec repository) enforced as a database guarantee, not
//! only by `crate::check_unique_ids` at parse time.
//!
//! **Git is the source of truth; this is a pure projection.** Every row
//! here is fully determined by the current spec tree, so
//! [`SpecStore::replace_specs`] deletes and reinserts wholesale in one
//! transaction — the same discipline [`crate::store`]'s sibling
//! `crates/architecture::ArchitectureStore::replace_model` already uses,
//! and deliberately *unlike* the planned `repository_change` (task 9b-2,
//! decision **D19**), which mixes git-declared scope with
//! agent-mutated execution state and must be reconciled instead of
//! replaced. `spec_requirement` has no such mutable half (yet), so it
//! doesn't need that machinery.
//!
//! [`SpecStore::record_import_error`] and [`SpecStore::replace_specs`]
//! both key off `repo_id` alone (`spec_source`'s own primary key) —
//! §9's "reimport by fact, not by monotonicity," matching
//! `ArchitectureStore`'s own module doc: a caller compares the pushed
//! commit sha against [`SpecStore::current_source_sha`] and acts on any
//! divergence; this module does not try to reconstruct history itself.

use crate::{Capability, ChangeDelta, ChangeOperation, ChangeTask, Finding, FindingKind, ParsedProductProcess, ProductProcessAdapter, ProductProcessDefinition, ProductProcessDiscoveryOutcome, ProductProcessDiscoveryResult, ProductProcessDiscoverySource, ProductProcessExecutionBackend, ProductProcessExecutionMode, ProductProcessSkillsetBinding, ProductProcessTrack, Requirement, RequirementId, Scenario};
use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use regex::Regex;
use serde::Serialize;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use uuid::Uuid;

async fn pin_process_skillsets(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    organization_id: Option<Uuid>,
    process_slug: &str,
    stage_id: &str,
    bindings: &[ProductProcessSkillsetBinding],
) -> Result<serde_json::Value> {
    let Some(organization_id) = organization_id else {
        if bindings.is_empty() {
            return Ok(serde_json::json!([]));
        }
        return Err(Error::Conflict(format!("product-process {process_slug:?} stage {stage_id:?} has skillsets but repository has no organization catalog")));
    };
    let mut pins = Vec::with_capacity(bindings.len());
    for binding in bindings {
        let version = i32::try_from(binding.version)
            .map_err(|_| Error::InvalidInput(format!("skill set {:?} version exceeds the catalog range", binding.skillset)))?;
        let row: Option<(Uuid, String, i32, serde_json::Value)> = sqlx::query_as(
            "SELECT entity.id, entity.slug, selected.version, selected.body
               FROM catalog_entity entity
               JOIN catalog_entity_version selected ON selected.entity_id = entity.id AND selected.version = $3
               JOIN catalog_entity_version current ON current.entity_id = entity.id AND current.version = entity.current_version
              WHERE entity.org_id = $1 AND entity.kind = 'skillset' AND entity.slug = $2
                AND COALESCE((current.body->>'deleted')::boolean, false) = false
              FOR SHARE OF entity",
        )
        .bind(organization_id)
        .bind(&binding.skillset)
        .bind(version)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|error| Error::Other(format!("failed to pin skill set {:?} version {}: {error}", binding.skillset, binding.version)))?;
        let Some((entity_id, slug, version, content)) = row else {
            return Err(Error::Conflict(format!("product-process {process_slug:?} stage {stage_id:?} cannot pin skill set {:?} version {} in the repository organization", binding.skillset, binding.version)));
        };
        let bytes = serde_json::to_vec(&content).map_err(|error| Error::Other(format!("failed to hash skill set content: {error}")))?;
        use sha2::{Digest, Sha256};
        let content_hash: String = Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect();
        pins.push(serde_json::json!({
            "entity_id": entity_id,
            "skillset": slug,
            "version": version,
            "content_hash": content_hash,
            "content": content,
        }));
    }
    Ok(serde_json::Value::Array(pins))
}

#[derive(sqlx::FromRow)]
struct ProductProcessExecutionRow {
    id: Uuid,
    repo_id: Uuid,
    repository_change_id: Uuid,
    process_slug: String,
    definition_sha: String,
    content_sha: String,
    schema_version: i32,
    definition: serde_json::Value,
    current_stage_id: String,
    status: String,
    revision: i64,
    started_by: String,
    created_at: DateTime<Utc>,
    conversation_session_id: Option<Uuid>,
    source_conversation_session_id: Option<Uuid>,
    git_source_sha: Option<String>,
    git_change_slug: Option<String>,
    explore_task_id: Option<Uuid>,
    resolved_profile_id: Option<String>,
    resolved_profile_version: Option<i32>,
    resolved_skillsets: serde_json::Value,
}
type ProductProcessVisitRow = (String, i32, i32, String, Option<String>, String, String, String, Option<String>, DateTime<Utc>);
type ProductProcessDiscoveryRow = (Uuid, Uuid, String, String, String, String, Option<String>, Option<String>, String, serde_json::Value, String, Option<Uuid>, Option<i32>, DateTime<Utc>);
type GitDiscoveryExecutionKeyRow = (Uuid, String, Option<Uuid>, Option<Uuid>, bool, Option<String>, Option<String>, Option<String>, String);
type GitDiscoverySessionRow = (Uuid, String, String, Option<String>, Option<String>, Option<String>, String);

/// `^[A-Z][A-Z0-9]*$` — matches [`crate::parser`]'s own `STABLE_ID`
/// segment shape. No hyphens: an allocation is always for one flat prefix
/// segment (`REL`), never a pre-composed multi-segment id.
static ALLOCATION_PREFIX_PATTERN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z][A-Z0-9]*$").expect("static regex"));

/// A sane tripwire, not a real ceiling any legitimate capability area name
/// would approach.
pub const MAX_ALLOCATION_PREFIX_LEN: usize = 32;

pub const DEFAULT_ALLOCATION_COUNT: i64 = 1;

/// An agent authoring a change usually needs several ids at once, but a
/// single request handing out an unbounded batch is a real abuse/misuse
/// vector against `spec_requirement_id_allocation.next_number` for no
/// legitimate benefit — one atomic call already beats N round-trips.
pub const MAX_ALLOCATION_COUNT: i64 = 50;

/// Validates a requirement-id allocation `prefix` — shared by
/// `apps/server`'s `POST /systems/{id}/spec/requirement-ids` and
/// `crates/agentgw`'s `allocate_requirement_ids` MCP tool, kept in one
/// place (rather than duplicated per surface, which was the original
/// shape) so the two cannot silently drift apart on what counts as a
/// legal prefix. Returns a ready-to-surface message, not a typed error:
/// both call sites turn this straight into their own transport's
/// "bad request" shape and neither needs to pattern-match on *why*.
pub fn validate_allocation_prefix(prefix: &str) -> std::result::Result<(), String> {
    if prefix.is_empty() || prefix.len() > MAX_ALLOCATION_PREFIX_LEN || !ALLOCATION_PREFIX_PATTERN.is_match(prefix) {
        return Err(format!("prefix must match ^[A-Z][A-Z0-9]*$ and be at most {MAX_ALLOCATION_PREFIX_LEN} characters, got {prefix:?}"));
    }
    Ok(())
}

/// Validates (and defaults) a requirement-id allocation `count`. See
/// [`validate_allocation_prefix`] for why this is shared rather than
/// duplicated per surface.
pub fn validate_allocation_count(count: Option<i64>) -> std::result::Result<i64, String> {
    let count = count.unwrap_or(DEFAULT_ALLOCATION_COUNT);
    if !(1..=MAX_ALLOCATION_COUNT).contains(&count) {
        return Err(format!("count must be between 1 and {MAX_ALLOCATION_COUNT}, got {count}"));
    }
    Ok(count)
}

/// Distinguishes the two ways a repository ends up carrying a
/// `spec_source` row (**D14**), matching `spec_source.scope`'s own `CHECK`
/// constraint: a System's dedicated `role = 'SPEC'` repository
/// (`system_repository`, `0064`) versus a single ordinary repository
/// carrying its own `openspec/` directory for its own use. Application
/// logic decides which case a given push is — this store only records
/// the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecScope {
    System,
    Repository,
}

impl SpecScope {
    fn as_db_str(self) -> &'static str {
        match self {
            SpecScope::System => "SYSTEM",
            SpecScope::Repository => "REPOSITORY",
        }
    }

    /// The inverse of [`SpecScope::as_db_str`] — every value this ever
    /// needs to parse back was written by `as_db_str` itself in the same
    /// migration's own column, so an unrecognized string here means the
    /// schema and this match fell out of sync, not a real runtime input
    /// to validate defensively against.
    fn from_db_str(raw: &str) -> SpecScope {
        match raw {
            "SYSTEM" => SpecScope::System,
            "REPOSITORY" => SpecScope::Repository,
            other => unreachable!("spec_source.scope {other:?} was never written by SpecScope::as_db_str"),
        }
    }
}

impl FindingKind {
    fn as_db_str(self) -> &'static str {
        match self {
            FindingKind::MissingId => "MISSING_ID",
            FindingKind::MisplacedId => "MISPLACED_ID",
            FindingKind::MalformedId => "MALFORMED_ID",
        }
    }

    /// The inverse of [`FindingKind::as_db_str`] — same "never written by
    /// anything but our own match arm" guarantee as [`SpecScope::from_db_str`].
    fn from_db_str(raw: &str) -> FindingKind {
        match raw {
            "MISSING_ID" => FindingKind::MissingId,
            "MISPLACED_ID" => FindingKind::MisplacedId,
            "MALFORMED_ID" => FindingKind::MalformedId,
            other => unreachable!("spec_finding.kind {other:?} was never written by FindingKind::as_db_str"),
        }
    }
}

impl ChangeOperation {
    fn as_db_str(self) -> &'static str {
        match self {
            ChangeOperation::Added => "ADDED",
            ChangeOperation::Modified => "MODIFIED",
            ChangeOperation::Removed => "REMOVED",
        }
    }

    /// Same "never written by anything but our own match arm" guarantee
    /// as [`SpecScope::from_db_str`]/[`FindingKind::from_db_str`].
    fn from_db_str(raw: &str) -> ChangeOperation {
        match raw {
            "ADDED" => ChangeOperation::Added,
            "MODIFIED" => ChangeOperation::Modified,
            "REMOVED" => ChangeOperation::Removed,
            other => unreachable!("spec_change_delta.operation {other:?} was never written by ChangeOperation::as_db_str"),
        }
    }
}

/// Execution lifecycle for one repository participating in a system-level
/// change (D15). This is deliberately separate from the Git-authored
/// `spec_change` projection: scope is reconciled from `scope.yaml`, while
/// this status is mutated by execution and must survive a reimport (D19).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RepositoryChangeStatus {
    Planned,
    Ready,
    InProgress,
    Completed,
    Verified,
    Merged,
}

impl RepositoryChangeStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "PLANNED",
            Self::Ready => "READY",
            Self::InProgress => "IN_PROGRESS",
            Self::Completed => "COMPLETED",
            Self::Verified => "VERIFIED",
            Self::Merged => "MERGED",
        }
    }

    fn from_db_str(raw: &str) -> Self {
        match raw {
            "PLANNED" => Self::Planned,
            "READY" => Self::Ready,
            "IN_PROGRESS" => Self::InProgress,
            "COMPLETED" => Self::Completed,
            "VERIFIED" => Self::Verified,
            "MERGED" => Self::Merged,
            other => unreachable!("repository_change.status {other:?} was never written by RepositoryChangeStatus::as_str"),
        }
    }

    fn can_advance_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Planned, Self::Ready)
                | (Self::Ready, Self::InProgress)
                | (Self::InProgress, Self::Completed)
                | (Self::Completed, Self::Verified)
                | (Self::Verified, Self::Merged)
        )
    }
}

/// One repository's execution state for a system-level change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRepositoryChange {
    pub id: Uuid,
    pub spec_change_id: Uuid,
    pub repo_id: RepoId,
    pub status: RepositoryChangeStatus,
}

/// Immutable proof that a System change crossed the human-approved, merged
/// proposal boundary. Repository/task rows are projections below this row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredExecutionPlan {
    pub id: Uuid,
    pub spec_change_id: Uuid,
    pub proposal_merge_request_id: Uuid,
    pub approved_intent_sha: String,
    pub approved_spec_sha: String,
    pub approved_proposal_commit_sha: String,
    pub created_at: DateTime<Utc>,
}

type StoredExecutionPlanVersionRow = (Uuid, Uuid, String, String, String, DateTime<Utc>, i32);

/// The standing per-repository `operations` change
/// (`SpecStore::ensure_operations_change`, REQ-AGENT-SDD-036). It has no
/// `spec_change_id` and no `system_id`/`slug`, so it never appears in a
/// System's change listing or reconciliation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OperationsChange {
    pub id: Uuid,
    pub repo_id: RepoId,
}

/// Durable facts used to reconcile one scoped repository change. Counts are
/// deliberately derived from the task, provenance, check-run, and merge
/// request tables instead of being maintained as mutable counters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryChangeProgress {
    pub repository_change: StoredRepositoryChange,
    pub task_count: usize,
    pub completed_task_count: usize,
    pub artifact_count: usize,
    pub verified_artifact_count: usize,
    pub merge_request_count: usize,
    pub merged_merge_request_count: usize,
}

/// Input for taking the immutable baseline of one repository participating
/// in a system-level change. The caller resolves `base_sha` from the real
/// repository default branch; this crate stores the resulting fact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeSnapshotSourceInput {
    pub environment_name: String,
    pub layer_index: i32,
    pub path: String,
    pub repo_id: RepoId,
    pub source_ref: String,
    pub sha: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeSnapshotInput {
    pub repo_id: RepoId,
    pub base_sha: String,
    pub target_ref: String,
    pub sources: Vec<ChangeSnapshotSourceInput>,
}

/// One immutable baseline row for a system-level change (D16).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredChangeSnapshot {
    pub spec_change_id: Uuid,
    pub repo_id: RepoId,
    pub base_sha: String,
    pub target_ref: Option<String>,
    pub binding_generation_id: Option<Uuid>,
    pub taken_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct ChangeSnapshotRow {
    spec_change_id: Uuid,
    repo_id: Uuid,
    base_sha: String,
    target_ref: Option<String>,
    binding_generation_id: Option<Uuid>,
    taken_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FutureTargetDecisionInput {
    pub repo_id: RepoId,
    pub target_ref: String,
    pub observed_sha: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingRestoreDecisionInput {
    pub target: FutureTargetDecisionInput,
    pub generation_id: Uuid,
    pub expected_observed_sha: String,
}

/// One `openspec/changes/<slug>/` (or its archived counterpart), ready for
/// [`SpecStore::replace_changes`] — the store-facing input shape,
/// mirroring [`SpecStore::replace_specs`]'s own `&[Capability]` parameter:
/// the caller (`apps/server/src/spec_import.rs`) assembles this from
/// several separately-read files (`proposal.md`, `tasks.md`, one
/// `specs/<capability>/spec.md` per capability, via [`crate::change`]'s
/// own per-file parse functions) before handing it to the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedChangeInput {
    pub slug: String,
    pub title: Option<String>,
    pub proposal: Option<String>,
    pub created_from_sha: String,
    /// The archival fact read from the `openspec/changes/archive/
    /// <YYYY-MM-DD>-<slug>/` directory name (`crate::change::
    /// parse_archived_dir_name`), at midnight UTC — `None` for a change
    /// that is still active. **The identity is `slug`, never the
    /// directory basename** — see `0067`'s own migration comment.
    pub archived_at: Option<DateTime<Utc>>,
    /// Repository ids declared by the optional platform-owned
    /// `scope.yaml`. An empty list means the change has no implementation
    /// scope yet; the parser/importer keeps that valid so a draft can be
    /// projected before planning is complete.
    pub repository_ids: Vec<Uuid>,
    /// D-01 (REQ-SDEL-001): the declared classification; `None` (or an
    /// absent `change.yaml`) is `functional`, the historical default.
    pub change_class: Option<String>,
    pub deltas: Vec<ChangeDelta>,
    pub tasks: Vec<ChangeTask>,
}

impl ParsedChangeInput {
    pub fn same_catalog_entry(&self, other: &Self) -> bool {
        // The import SHA identifies the projection, not the catalog entry.
        let mut other = other.clone();
        other.created_from_sha.clone_from(&self.created_from_sha);
        self == &other
    }
}

/// [`SpecStore::get_changes`]'s own row shape — a summary, not the full
/// deltas/tasks (that's [`SpecStore::get_change`], one change at a time;
/// task 9b-4 is expected to flesh the read side out further).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredChangeSummary {
    /// Repository whose OpenSpec tree produced this change. For a System
    /// change this is the SPEC repository, not necessarily an implementation
    /// repository named in `scope.yaml`.
    pub source_repo_id: RepoId,
    pub slug: String,
    pub title: Option<String>,
    pub created_from_sha: String,
    pub archived_at: Option<DateTime<Utc>>,
    pub delta_count: usize,
    pub task_count: usize,
    /// Number of checklist tasks marked `[x]` in the projected `tasks.md`.
    /// This is intentionally a count, not a requirement-level status: the
    /// OpenSpec task file is flat and has no FK to a particular delta.
    pub completed_task_count: usize,
}

/// One change, in full — [`SpecStore::get_change`]'s own return shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredChange {
    pub source_repo_id: RepoId,
    pub slug: String,
    pub title: Option<String>,
    pub proposal: Option<String>,
    pub created_from_sha: String,
    pub archived_at: Option<DateTime<Utc>>,
    /// D-01 (REQ-SDEL-001): the projected classification (`functional` …),
    /// separate from `repository_change.kind`.
    pub change_class: String,
    /// REQ-SDEL-002: the projected correction artifacts, `None` for a change that declares none.
    pub correction: Option<serde_json::Value>,
    pub deltas: Vec<ChangeDelta>,
    pub tasks: Vec<ChangeTask>,
}

impl StoredChange {
    /// The checklist line an adopted `agent_task` points at through its
    /// `spec_change_task_id` -- the one join REST and MCP both use to give an
    /// adopted task the fields of its `tasks.md` line (REQ-SVW-001).
    pub fn task(&self, spec_change_task_id: Uuid) -> Option<&ChangeTask> {
        self.tasks.iter().find(|task| task.id == Some(spec_change_task_id))
    }
}

/// The current Git projection of one product-process document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoredProcessDefinition {
    pub slug: String,
    pub schema_version: i32,
    pub source_sha: String,
    pub content_sha: String,
    pub document: serde_json::Value,
}

/// One durable launch, pinned to the exact definition imported from Git.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoredProductProcessExecution {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub repository_change_id: Uuid,
    pub process_slug: String,
    pub definition_sha: String,
    pub content_sha: String,
    pub schema_version: i32,
    /// Derived from the pinned schema version so legacy rows remain explicitly observational.
    pub execution_mode: ProductProcessExecutionMode,
    pub definition: serde_json::Value,
    pub current_stage_id: String,
    pub status: String,
    pub revision: i64,
    pub started_by: String,
    pub created_at: DateTime<Utc>,
    /// Present for a controller-driven Git Discovery launch.
    pub conversation_session_id: Option<Uuid>,
    pub source_conversation_session_id: Option<Uuid>,
    pub git_source_sha: Option<String>,
    pub git_change_slug: Option<String>,
    pub explore_task_id: Option<Uuid>,
    /// Immutable controller binding selected for this execution, separate from the Git definition hashes.
    pub resolved_profile_id: Option<String>,
    pub resolved_profile_version: Option<i32>,
    /// Immutable catalog entity/version/hash and full content selected by the active stage.
    pub resolved_skillsets: serde_json::Value,
    /// Durable per-phase invocation state; empty for legacy executions.
    pub phase_invocations: Vec<StoredProductProcessPhaseInvocation>,
    pub discovery_results: Vec<ProductProcessDiscoveryResult>,
    pub delivery_stages: Vec<StoredProductProcessDeliveryStage>,
    pub history: Vec<ProductProcessExecutionHistoryEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct StoredProductProcessPhaseInvocation {
    pub id: Uuid,
    pub stage_id: String,
    pub visit_number: i32,
    pub phase: String,
    pub phase_order: i32,
    pub attempt_number: i32,
    pub status: String,
    pub resolved_profile_id: Option<String>,
    pub resolved_profile_version: Option<i32>,
    pub resolved_skillsets: serde_json::Value,
    pub input: serde_json::Value,
    pub result: Option<serde_json::Value>,
    pub agent_task_id: Option<Uuid>,
    pub agent_run_id: Option<Uuid>,
    pub reason: String,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProductProcessExecutionHistoryEvent {
    pub event_type: String,
    pub from_status: String,
    pub to_status: String,
    pub reason: String,
    pub actor_subject: String,
    pub created_at: DateTime<Utc>,
}

/// One managed execution object that the controller must stop before a
/// product-process cancellation can be confirmed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct ProductProcessCancellationWork {
    pub repo_id: Uuid,
    pub execution_id: Uuid,
    pub operation_key: Option<String>,
    pub run_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoredProductProcessDeliveryStage {
    pub stage_id: String,
    pub adapter: String,
    pub state: String,
    pub reason: String,
    pub visits: Vec<StoredProductProcessStageVisit>,
    pub tasks: Vec<ProductProcessTaskEvidence>,
    pub attempts: Vec<ProductProcessAttemptEvidence>,
    pub checkpoints: Vec<ProductProcessCheckpointEvidence>,
    pub artifacts: Vec<ProductProcessArtifactEvidence>,
    pub checks: Vec<ProductProcessCheckEvidence>,
    pub dev_verifications: Vec<ProductProcessDevEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoredProductProcessStageVisit {
    pub visit_number: i32,
    pub event_number: i32,
    pub event_type: String,
    pub from_state: Option<String>,
    pub state: String,
    pub reason: String,
    pub source_kind: String,
    pub source_ref: Option<String>,
    pub occurred_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProductProcessTaskEvidence {
    pub id: Uuid,
    pub title: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProductProcessAttemptEvidence {
    pub id: Uuid,
    pub task_id: Uuid,
    pub parent_run_id: Option<Uuid>,
    pub status: String,
    pub outcome: Option<String>,
    pub summary: Option<String>,
    pub failure_class: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProductProcessCheckpointEvidence {
    pub id: Uuid,
    pub run_id: Uuid,
    pub task_id: Uuid,
    pub state: String,
    pub manifest_hash: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProductProcessArtifactEvidence {
    pub id: Uuid,
    pub task_id: Option<Uuid>,
    pub commit_sha: Option<String>,
    pub merge_request_id: Option<Uuid>,
    pub action: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProductProcessCheckEvidence {
    pub id: Uuid,
    pub sha: String,
    pub context: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub target_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProductProcessDevEvidence {
    pub id: Uuid,
    pub environment: String,
    pub status: String,
    pub desired_versions: serde_json::Value,
    pub actual_versions: Option<serde_json::Value>,
    pub evidence: serde_json::Value,
}

/// Why [`SpecStore::resolve_specs_for`] answered with the projection it did.
///
/// `REQ-AGENT-SDD-021`: a System has exactly one specification, and it lives
/// in the System's `role = 'SPEC'` repository. A repository that merely
/// implements the System reads that projection even when its own
/// `openspec/specs/` tree is still in its working copy -- the local tree is a
/// leftover, not a second authority. This enum is what makes that decision
/// visible to both the REST route and the MCP tool instead of leaving them to
/// guess from `scope`/`system_id` (which describe the projection's own
/// snapshot, not how it was chosen).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecResolution {
    /// The requested repository's own `openspec/specs/`: it is outside every
    /// System, or it is itself the `SPEC` member of its System(s).
    Own,
    /// The projection of the `SPEC` repository of the single System this
    /// repository belongs to.
    System { system_id: Uuid },
    /// This repository belongs to one System, but that System's `SPEC`
    /// member has no projection yet (not registered, or no push imported
    /// since registration). Its own tree is shown as a fallback until the
    /// System's specification exists.
    OwnFallback { system_id: Uuid },
}

impl SpecResolution {
    /// The stable string both the REST response and the MCP output carry.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Own => "own",
            Self::System { .. } => "system",
            Self::OwnFallback { .. } => "own_system_has_no_spec",
        }
    }

    /// The System involved in the decision, when there is one.
    pub fn system_id(&self) -> Option<Uuid> {
        match self {
            Self::Own => None,
            Self::System { system_id } | Self::OwnFallback { system_id } => Some(*system_id),
        }
    }
}

/// The full stored projection for one repo's spec tree, as
/// [`SpecStore::get_specs`] read it back — `spec_source`'s own metadata
/// plus the reconstructed capabilities and findings. A caller (9a-5's own
/// REST route) reads `parse_error`/`last_good_sha` to tell "healthy" from
/// "declared but currently broken" apart, the same distinction
/// `crates/architecture::StoredModel` already makes for `arch_source`.
///
/// `findings` is flat, not nested under each [`Capability`] — matching
/// `spec_finding`'s own schema (`repo_id`-scoped, no `capability_id`
/// column; see `0065`'s migration comment for why). Every [`Capability`]
/// returned here therefore comes back with an empty `findings` vec of its
/// own; the real findings for the whole import are this field.
/// Read-only answer to "what would moving this repository's own
/// `openspec/specs/` into its System involve". It never writes: the migration
/// itself is a change in the SPEC repository with human approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsolidationPreview {
    pub system_id: Uuid,
    /// `None` when the System has no `SPEC` repository yet: there is nowhere
    /// to migrate to.
    pub spec_repo_id: Option<RepoId>,
    pub local_source_sha: String,
    /// The sha of the System's current projection, when it has one.
    pub system_source_sha: Option<String>,
    /// Capabilities the System's projection does not have at all.
    pub new_capabilities: Vec<ConsolidationCapability>,
    /// Requirements the System's projection does not have, with the state of
    /// their id in that System.
    pub new_requirements: Vec<ConsolidationRequirement>,
    /// Requirements whose id and text already match the System's projection.
    pub identical_requirements: usize,
    /// Conflicts a person has to decide before the transfer.
    pub collisions: Vec<ConsolidationCollision>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredLineBinding {
    pub id: Uuid,
    pub ref_name: String,
    pub observed_sha: Option<String>,
    pub continuity: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsolidationCapability {
    pub key: String,
    pub title: Option<String>,
    pub requirement_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsolidationRequirement {
    pub capability_key: String,
    pub requirement_key: String,
    pub name: String,
    /// `false` for a provisional `PROV-…` key.
    pub stable: bool,
    /// The id is already allocated in this System (its counter or projection
    /// knows it), so the migration can keep it.
    pub id_issued: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsolidationCollision {
    pub capability_key: String,
    pub requirement_key: Option<String>,
    pub kind: ConsolidationCollisionKind,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsolidationCollisionKind {
    /// The same capability key has a different title or purpose.
    CapabilityMetadataDiffers,
    /// The same requirement id carries a different name or text.
    RequirementTextDiffers,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSpecs {
    pub system_id: Option<Uuid>,
    pub scope: SpecScope,
    pub source_sha: String,
    pub last_good_sha: Option<String>,
    pub parse_error: Option<String>,
    /// Which repository's rows this projection was read from. Equal to the
    /// requested repository for a direct [`SpecStore::get_specs`] read;
    /// equal to the System's `SPEC` member when
    /// [`SpecStore::resolve_specs_for`] answered from another repository.
    /// A caller that shows this projection must name this repository, so a
    /// person is never told the wrong tree is on screen.
    pub source_repo_id: RepoId,
    /// Why [`SpecStore::resolve_specs_for`] answered with this projection.
    /// [`SpecStore::get_specs`] always reports [`SpecResolution::Own`].
    pub resolution: SpecResolution,
    /// The requested repository still has its own `openspec/specs/`
    /// projection, but this answer came from its System's SPEC repository.
    /// The local tree is not the System's specification; a page must only
    /// claim it exists when this is true. Always `false` for
    /// [`SpecStore::get_specs`], for an own projection that is on screen, and
    /// for a repository outside every System.
    pub requested_repo_has_own_projection: bool,
    pub capabilities: Vec<Capability>,
    pub findings: Vec<Finding>,
    /// User-reported (2026-09-10): `system_id`/`scope` above are a
    /// **snapshot from the last successful import**, computed once by
    /// `spec_import::spec_scope` at push time — nothing re-derives them
    /// when `system_repository` changes on its own (unregistering,
    /// re-registering under a different System), since only a real git
    /// push triggers a reimport. A repository re-registered several times
    /// while sorting out which System it should belong to (the user's own
    /// words: "было много действий... в итоге произошла путаница") can
    /// end up reading a spec that is silently associated with a System it
    /// no longer belongs to (or vice versa) — no error, no "no spec"
    /// state, just a stale answer. `true` when [`Self::system_id`]
    /// disagrees with this repository's *current*, live `system_repository`
    /// `SPEC` membership (computed in [`SpecStore::get_specs`] the same
    /// way `spec_import::spec_scope` would on a fresh push) — a caller
    /// should surface this rather than trust `system_id`/the change
    /// history under it at face value, and a push (even a trivial one)
    /// resolves it by re-deriving both together.
    pub system_registration_out_of_date: bool,
}

// Row shapes for `get_specs`'s three `sqlx::query_as` reads — named
// instead of inlined, purely to keep clippy's `type_complexity` lint
// (correctly) quiet; each is used exactly once, right next to its query.
type CapabilityRow = (Uuid, String, Option<String>, Option<String>, i32);
type RequirementRow = (Uuid, Uuid, String, bool, String, String, i32);
type ScenarioRow = (Uuid, String, String, String, String, i32);
type ExecutionPlanRow = (Uuid, Uuid, Uuid, String, String, String, DateTime<Utc>);

impl From<ProductProcessExecutionRow> for StoredProductProcessExecution {
    fn from(row: ProductProcessExecutionRow) -> Self {
        Self {
            id: row.id,
            repo_id: row.repo_id,
            repository_change_id: row.repository_change_id,
            process_slug: row.process_slug,
            definition_sha: row.definition_sha,
            content_sha: row.content_sha,
            schema_version: row.schema_version,
            execution_mode: if row.schema_version == 2 {
                ProductProcessExecutionMode::ControllerDriven
            } else {
                ProductProcessExecutionMode::Observation
            },
            definition: row.definition,
            current_stage_id: row.current_stage_id,
            status: row.status,
            revision: row.revision,
            started_by: row.started_by,
            created_at: row.created_at,
            conversation_session_id: row.conversation_session_id,
            source_conversation_session_id: row.source_conversation_session_id,
            git_source_sha: row.git_source_sha,
            git_change_slug: row.git_change_slug,
            explore_task_id: row.explore_task_id,
            resolved_profile_id: row.resolved_profile_id,
            resolved_profile_version: row.resolved_profile_version,
            resolved_skillsets: row.resolved_skillsets,
            phase_invocations: Vec::new(),
            discovery_results: Vec::new(),
            delivery_stages: Vec::new(),
            history: Vec::new(),
        }
    }
}

const PRODUCT_PROCESS_EXECUTION_BY_KEY_QUERY: &str = "SELECT id, repo_id, repository_change_id, process_slug, definition_sha, content_sha, schema_version, definition, current_stage_id, status, revision, started_by, created_at, conversation_session_id, source_conversation_session_id, git_source_sha, git_change_slug, explore_task_id, resolved_profile_id, resolved_profile_version, resolved_skillsets FROM product_process_execution WHERE repo_id = $1 AND repository_change_id = $2 AND idempotency_key = $3";
const PRODUCT_PROCESS_EXECUTION_BY_ID_QUERY: &str = "SELECT id, repo_id, repository_change_id, process_slug, definition_sha, content_sha, schema_version, definition, current_stage_id, status, revision, started_by, created_at, conversation_session_id, source_conversation_session_id, git_source_sha, git_change_slug, explore_task_id, resolved_profile_id, resolved_profile_version, resolved_skillsets FROM product_process_execution WHERE id = $1";

async fn load_product_process_execution(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    repo_id: RepoId,
    repository_change_id: Uuid,
    idempotency_key: &str,
) -> Result<Option<StoredProductProcessExecution>> {
    sqlx::query_as::<_, ProductProcessExecutionRow>(PRODUCT_PROCESS_EXECUTION_BY_KEY_QUERY)
        .bind(repo_id.as_uuid())
        .bind(repository_change_id)
        .bind(idempotency_key)
        .fetch_optional(&mut **tx)
        .await
        .map(|row| row.map(Into::into))
        .map_err(|error| Error::Other(format!("failed to read idempotent product-process execution: {error}")))
}

/// `evidence-gated-transitions` 2.1 (REQ-EGT-002): the `requires` of `transition` that the Evidence of the execution's change does not
/// close. A transition without `requires` reads nothing. The commits are every commit the platform linked to the execution's change
/// through `agent_provenance` (EGT-D6), the set the delivery observation reads; the change is the execution's own, never the change of
/// the phase task, which for hook tasks is the repository's operations change and links other changes' work.
async fn unmet_transition_requirements(
    conn: &mut sqlx::PgConnection,
    ancestry: Option<&Arc<dyn CommitAncestry>>,
    repo_id: Uuid,
    repository_change_id: Uuid,
    transition: &crate::ProductProcessTransition,
) -> Result<Vec<crate::RequirementStatus>> {
    if transition.requires.is_empty() {
        return Ok(Vec::new());
    }
    let (commits, evidence) = change_commits_and_evidence(conn, repo_id, repository_change_id).await?;
    let coverage = review_coverage(ancestry, RepoId::new(repo_id), std::slice::from_ref(transition), &commits, &evidence).await;
    Ok(crate::unmet_requirements_covered(&transition.requires, &commits, &evidence, &coverage))
}

/// Which commits of a change contain which others, for the transitions that wait for `review_approved` (review-approval-covers-ancestors
/// EVR-D2). Only commits with decisions of reviewers can be the head that closes another, so only those are asked about; no question is
/// asked of git when no transition waits for the requirement or the store has no [`CommitAncestry`] (EVR-D6).
async fn review_coverage(
    ancestry: Option<&Arc<dyn CommitAncestry>>,
    repo_id: RepoId,
    transitions: &[crate::ProductProcessTransition],
    commits: &[String],
    evidence: &[metadata::evidence::Evidence],
) -> crate::ReviewCoverage {
    let mut coverage = crate::ReviewCoverage::new();
    let waits_for_review = transitions.iter().any(|transition| transition.requires.iter().any(|requirement| matches!(requirement, crate::ProductProcessRequirement::ReviewApproved {})));
    let Some(ancestry) = ancestry.filter(|_| waits_for_review) else {
        return coverage;
    };
    let heads: Vec<&String> = commits.iter().filter(|commit| evidence.iter().any(|row| row.predicate_type == "review.submitted" && row.subject_ref == **commit)).collect();
    for commit in commits {
        for head in heads.iter().copied().filter(|head| *head != commit) {
            if ancestry.is_ancestor_or_equal(repo_id, commit, head).await {
                coverage.entry(commit.clone()).or_default().push(head.clone());
            }
        }
    }
    coverage
}

/// The commits linked to a change through `agent_provenance` and every Evidence row about them, for the gate and for its explanation.
/// The reading of one transition over the commits and Evidence of a change: each requirement closed by which rows, or open with which gaps.
fn explain_transition(process: &ProductProcessDefinition, transition: &crate::ProductProcessTransition, execution_id: Uuid, commits: Vec<String>, evidence: &[metadata::evidence::Evidence], coverage: &crate::ReviewCoverage) -> TransitionExplanation {
    let requirements: Vec<RequirementExplanation> = crate::evaluate_requirements_covered(&transition.requires, &commits, evidence, coverage).into_iter().map(|status| match status.state {
        crate::RequirementState::Met { evidence_ids } => RequirementExplanation {
            requirement: status.requirement,
            closed: true,
            closed_by: evidence_ids.iter().filter_map(|id| evidence.iter().find(|row| row.id == *id)).map(|row| EvidenceRowRef {
                evidence_id: row.id, commit: row.subject_ref.clone(), predicate_type: row.predicate_type.clone(), produced_at: row.produced_at,
            }).collect(),
            gaps: Vec::new(),
        },
        crate::RequirementState::Unmet { gaps } => RequirementExplanation { requirement: status.requirement, closed: false, closed_by: Vec::new(), gaps },
    }).collect();
    TransitionExplanation {
        execution_id,
        transition_id: transition.id.clone(),
        from: transition.from.clone(),
        to: transition.to.clone(),
        enforcement: crate::transition_enforcement(process, transition),
        requirements_met: requirements.iter().all(|requirement| requirement.closed),
        commits,
        requirements,
    }
}

async fn change_commits_and_evidence(conn: &mut sqlx::PgConnection, repo_id: Uuid, repository_change_id: Uuid) -> Result<(Vec<String>, Vec<metadata::evidence::Evidence>)> {
    let commits: Vec<String> = sqlx::query_scalar(
        "SELECT commit_sha FROM agent_provenance
          WHERE repo_id = $1 AND repository_change_id = $2 AND commit_sha IS NOT NULL
          GROUP BY commit_sha ORDER BY min(created_at), commit_sha",
    ).bind(repo_id).bind(repository_change_id).fetch_all(&mut *conn).await
        .map_err(|error| Error::Other(format!("failed to read the commits of the change for transition requirements: {error}")))?;
    let evidence = metadata::evidence::list_for_commits(&mut *conn, RepoId::new(repo_id), &commits).await?;
    Ok((commits, evidence))
}

/// One requirement of a transition in the answer to "why is the transition allowed or not" (REQ-EGT-003).
#[derive(Debug, Clone, Serialize)]
pub struct RequirementExplanation {
    pub requirement: crate::ProductProcessRequirement,
    pub closed: bool,
    /// The Evidence rows that close it, one per commit. Empty while it is open.
    pub closed_by: Vec<EvidenceRowRef>,
    /// Why it is open: one gap per commit where it is not closed. Empty while it is closed.
    pub gaps: Vec<crate::RequirementGap>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EvidenceRowRef {
    pub evidence_id: Uuid,
    pub commit: String,
    pub predicate_type: String,
    pub produced_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TransitionExplanation {
    pub execution_id: Uuid,
    pub transition_id: String,
    pub from: String,
    pub to: String,
    pub enforcement: crate::TransitionEnforcement,
    /// Every requirement is closed. For an observed stage this does not mean the platform will advance it.
    pub requirements_met: bool,
    pub commits: Vec<String>,
    pub requirements: Vec<RequirementExplanation>,
}

/// The size bound of the lists in the release answer (REQ-RWA-005).
pub const DEFAULT_RELEASE_LIMIT: usize = 50;
pub const MAX_RELEASE_LIMIT: usize = 500;

/// A merge request that carried commits of a change, as `release-why-allowed` names it (REQ-RWA-001).
#[derive(Debug, Clone, Serialize)]
pub struct ReleaseMergeRequest {
    pub id: Uuid,
    pub status: String,
    pub merged_at: Option<DateTime<Utc>>,
    pub merge_commit_oid: Option<String>,
}

/// One Evidence row about a commit, as the release answer carries it.
#[derive(Debug, Clone, Serialize)]
pub struct ReleaseEvidence {
    pub evidence_id: Uuid,
    pub predicate_type: String,
    pub predicate: serde_json::Value,
    pub produced_at: DateTime<Utc>,
}

/// A decision a person made about the change, as the release answer carries it (evidence-human-kinds REQ-EVK-003): the approval of the
/// specification (`spec.approved`, about the approved proposal commit) or the acceptance of the change (`human.accepted`, about the accepted
/// commit). The commit is named here and not under `commits`, because it is not necessarily a commit the change wrote.
#[derive(Debug, Clone, Serialize)]
pub struct ReleaseDecision {
    pub evidence_id: Uuid,
    pub predicate_type: String,
    pub commit: String,
    pub predicate: serde_json::Value,
    pub produced_at: DateTime<Utc>,
}

/// Where a commit came from: the first write of it recorded in `agent_provenance` (REQ-RWA-003). A write made without a Run or a task
/// names neither, and that absence is part of the answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReleaseOrigin {
    pub subject: String,
    pub token_kind: String,
    pub action: String,
    pub agent_run_id: Option<Uuid>,
    pub agent_task_id: Option<Uuid>,
}

/// One commit of a change with the Evidence stated about it.
#[derive(Debug, Clone, Serialize)]
pub struct ReleaseCommit {
    pub commit: String,
    /// `provenance` for a commit written through the platform, `merge` for the merge commit of a merge request (RWA-D7).
    pub source: String,
    pub origin: Option<ReleaseOrigin>,
    pub evidence: Vec<ReleaseEvidence>,
}

/// One execution of a process over the change, with every transition of its pinned definition explained (REQ-RWA-002).
#[derive(Debug, Clone, Serialize)]
pub struct ReleaseExecution {
    pub execution_id: Uuid,
    pub process_slug: String,
    pub current_stage_id: String,
    pub transitions: Vec<TransitionExplanation>,
}

/// The answer to "why is this change merged and allowed": what was merged, what is stated about it and how the pinned process reads it.
#[derive(Debug, Clone, Serialize)]
pub struct ChangeReleaseExplanation {
    pub repository_change_id: Uuid,
    pub status: String,
    pub merged: bool,
    /// The last `limit` merge requests of the change; `merge_requests_total` names how many there are (RWA-D8).
    pub merge_requests: Vec<ReleaseMergeRequest>,
    pub merge_requests_total: usize,
    /// The last `limit` commits, provenance commits first and merge commits after them; `commits_total` names how many there are.
    pub commits: Vec<ReleaseCommit>,
    pub commits_total: usize,
    /// The approval of the specification and the acceptance of this change, oldest first (REQ-EVK-003). They are found by the change,
    /// not through its `agent_provenance` commits, and they are not cut by `limit`: a change has one row for each approved version of its
    /// specification and one for each commit a person accepted.
    pub decisions: Vec<ReleaseDecision>,
    pub executions: Vec<ReleaseExecution>,
}

/// The refusal of a transition whose `requires` are not closed: it names the transition and every unmet requirement with its gaps.
fn transition_requirements_refusal(transition: &crate::ProductProcessTransition, unmet: &[crate::RequirementStatus]) -> Error {
    let unmet = unmet.iter().map(|status| {
        let requirement = match &status.requirement {
            crate::ProductProcessRequirement::CheckPassed { context } => format!("check_passed {context}"),
            crate::ProductProcessRequirement::ValidationPassed {} => "validation_passed".to_owned(),
            crate::ProductProcessRequirement::DevVerified {} => "dev_verified".to_owned(),
            crate::ProductProcessRequirement::ReviewApproved {} => "review_approved".to_owned(),
        };
        let gaps = match &status.state {
            crate::RequirementState::Unmet { gaps } => gaps.iter().map(|gap| match gap {
                crate::RequirementGap::NoCommits => "the change has no linked commit".to_owned(),
                crate::RequirementGap::NoStatement { commit } => format!("no statement on {commit}"),
                crate::RequirementGap::NotPassed { commit, evidence_id } => format!("not passed on {commit} (evidence {evidence_id})"),
            }).collect::<Vec<_>>().join(", "),
            crate::RequirementState::Met { .. } => String::new(),
        };
        format!("{requirement} ({gaps})")
    }).collect::<Vec<_>>().join("; ");
    Error::Conflict(format!("transition {} from {} to {} waits for unmet requirements: {unmet}", transition.id, transition.from, transition.to))
}

async fn load_product_process_execution_by_id(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, id: Uuid) -> Result<StoredProductProcessExecution> {
    sqlx::query_as::<_, ProductProcessExecutionRow>(PRODUCT_PROCESS_EXECUTION_BY_ID_QUERY)
        .bind(id)
        .fetch_one(&mut **tx)
        .await
        .map(Into::into)
        .map_err(|error| Error::Other(format!("failed to read created product-process execution: {error}")))
}

/// REQ-ENC-004, decision D3 (outcome (ii)): the lines of an adopted change whose definition changed in Git make a new version of
/// the graph. The new version is a row (`work_graph_version`) that names the source it was read from. A task of a changed line that
/// has not started (`open`, `blocked`) takes the new definition in place and the new version; a task that is under way or finished
/// keeps what it was created from. Every such task gets a `definition_changed` event in its history. A changed line nobody has
/// adopted creates no version: there is no graph to version.
async fn record_definition_changes(conn: &mut sqlx::PgConnection, change_id: Uuid, slug: &str, source_sha: &str, changed_lines: &[Uuid]) -> Result<()> {
    if changed_lines.is_empty() {
        return Ok(());
    }
    let tasks: Vec<(Uuid, String)> = sqlx::query_as("SELECT id, status FROM agent_task WHERE spec_change_task_id = ANY($1) ORDER BY id")
        .bind(changed_lines)
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| Error::Other(format!("failed to read the tasks of the changed lines of change {slug:?}: {e}")))?;
    if tasks.is_empty() {
        return Ok(());
    }
    let version: i32 = sqlx::query_scalar(
        "INSERT INTO work_graph_version (spec_change_id, version, source_sha, reason) \
         SELECT $1, COALESCE(MAX(version), 1) + 1, $2, 'definition_changed' FROM work_graph_version WHERE spec_change_id = $1 \
         RETURNING version",
    )
    .bind(change_id)
    .bind(source_sha)
    .fetch_one(&mut *conn)
    .await
    .map_err(|e| Error::Other(format!("failed to record a new graph version of change {slug:?}: {e}")))?;
    for (task_id, status) in tasks {
        let in_place = matches!(status.as_str(), "open" | "blocked");
        if in_place {
            sqlx::query(
                "UPDATE agent_task t SET \
                    title = 'Implement OpenSpec task ' || COALESCE(sct.number, 'item') || \
                            CASE WHEN sct.text = '' THEN '' ELSE ': ' || left(regexp_replace(sct.text, '\\s+', ' ', 'g'), 180) END, \
                    description = 'Adopted from OpenSpec change ' || $2 || ': ' || sct.text, \
                    graph_version = $3, updated_at = now() \
                 FROM spec_change_task sct WHERE t.id = $1 AND sct.id = t.spec_change_task_id",
            )
            .bind(task_id)
            .bind(slug)
            .bind(version)
            .execute(&mut *conn)
            .await
            .map_err(|e| Error::Other(format!("failed to update task {task_id} to the new definition: {e}")))?;
        }
        sqlx::query("SELECT agent_task_event_add($1, 'definition_changed', NULL, NULL, jsonb_build_object('graph_version', $2::int, 'updated_in_place', $3::boolean))")
            .bind(task_id)
            .bind(version)
            .bind(in_place)
            .execute(&mut *conn)
            .await
            .map_err(|e| Error::Other(format!("failed to record the changed definition in the history of task {task_id}: {e}")))?;
    }
    Ok(())
}

/// The one question about git the evidence gate asks (review-approval-covers-ancestors EVR-D2): whether a commit of a change is contained
/// in another commit of it. `crates/spec` owns the boundary and has no dependency on `crates/git`; the server implements it.
#[async_trait::async_trait]
pub trait CommitAncestry: Send + Sync {
    /// Whether `ancestor` is `descendant` or an ancestor of it in the repository. A pair git cannot answer (the object is missing, the
    /// process failed) is `false` (EVR-D4): the gate decides against the requirement, and the implementation records the failure.
    async fn is_ancestor_or_equal(&self, repo_id: RepoId, ancestor: &str, descendant: &str) -> bool;
}

#[derive(Clone)]
pub struct SpecStore {
    db_pool: PgPool,
    /// `None` makes a commit contained only by itself (EVR-D6): the gate then behaves as before review-approval-covers-ancestors. The server
    /// always sets it; a store built without one is for tests that need no git.
    ancestry: Option<Arc<dyn CommitAncestry>>,
}

/// The projected `spec_change` row a reimport compares against, to keep
/// `created_from_sha` pointing at the commit the content actually came from.
#[derive(sqlx::FromRow)]
struct StoredChangeHeader {
    id: Uuid,
    repo_id: Uuid,
    title: Option<String>,
    proposal: Option<String>,
    created_from_sha: String,
    archived_at: Option<DateTime<Utc>>,
}

impl SpecStore {
    pub fn new(db_pool: PgPool) -> Self {
        Self { db_pool, ancestry: None }
    }

    /// The same store with the answer to "is this commit contained in that one" (EVR-D2).
    #[must_use]
    pub fn with_ancestry(mut self, ancestry: Arc<dyn CommitAncestry>) -> Self {
        self.ancestry = Some(ancestry);
        self
    }

    /// The pool, for the read models of this crate that live in their own module.
    pub(crate) fn pool(&self) -> &PgPool {
        &self.db_pool
    }

    /// The `source_sha` a `spec_source` row currently reflects (whether
    /// its last import attempt succeeded or not), or `None` if this repo
    /// has never had one. Lets a caller skip re-reading and re-parsing a
    /// tree it already knows is unchanged, without this module having to
    /// know anything about git itself.
    pub async fn current_source_sha(&self, repo_id: RepoId) -> Result<Option<String>> {
        sqlx::query_scalar("SELECT source_sha FROM spec_source WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .fetch_optional(&self.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to read the current spec source_sha: {e}")))
    }

    /// Reads the current product-process definitions projected from Git.
    pub async fn get_process_definitions(&self, repo_id: RepoId) -> Result<Vec<StoredProcessDefinition>> {
        let rows: Vec<(String, i32, String, String, serde_json::Value)> = sqlx::query_as(
            "SELECT slug, schema_version, source_sha, content_sha, document \
             FROM spec_process_definition WHERE repo_id = $1 ORDER BY slug",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read product-process definitions: {e}")))?;
        Ok(rows
            .into_iter()
            .map(|(slug, schema_version, source_sha, content_sha, document)| StoredProcessDefinition { slug, schema_version, source_sha, content_sha, document })
            .collect())
    }

    /// Starts a process for a repository change, or returns the original
    /// launch when the same idempotency key is retried. The definition is
    /// copied into the execution so a later Git import cannot retarget it.
    pub async fn start_product_process_execution(
        &self,
        repo_id: RepoId,
        repository_change_id: Uuid,
        process_slug: &str,
        idempotency_key: &str,
        started_by: &str,
    ) -> Result<(StoredProductProcessExecution, bool)> {
        let idempotency_key = idempotency_key.trim();
        if idempotency_key.is_empty() || idempotency_key.len() > 200 {
            return Err(Error::InvalidInput("idempotency_key must contain 1 to 200 bytes".into()));
        }
        if process_slug.trim().is_empty() || started_by.trim().is_empty() {
            return Err(Error::InvalidInput("process_slug and started_by must not be empty".into()));
        }

        let mut tx = self.db_pool.begin().await.map_err(|error| Error::Other(format!("failed to begin product-process execution: {error}")))?;
        if let Some(mut existing) = load_product_process_execution(&mut tx, repo_id, repository_change_id, idempotency_key).await? {
            if existing.process_slug != process_slug {
                return Err(Error::Conflict("idempotency_key was already used for a different product process".into()));
            }
            tx.commit().await.map_err(|error| Error::Other(format!("failed to finish product-process execution retry: {error}")))?;
            existing.discovery_results = self.list_product_process_discovery_results(existing.id).await?;
            existing.delivery_stages = self.list_product_process_delivery_stages(&existing).await?;
            existing.history = self.list_product_process_execution_history(existing.id).await?;
            return Ok((existing, false));
        }

        let definition: Option<(String, String, i32, serde_json::Value)> = sqlx::query_as(
            "SELECT d.source_sha, d.content_sha, d.schema_version, d.document
             FROM spec_process_definition d
             JOIN repository_change rc ON rc.repo_id = d.repo_id
             WHERE rc.id = $1 AND rc.repo_id = $2 AND d.slug = $3
             FOR SHARE OF d",
        )
        .bind(repository_change_id)
        .bind(repo_id.as_uuid())
        .bind(process_slug)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to read the published product-process definition: {error}")))?;
        let Some((definition_sha, content_sha, schema_version, document)) = definition else {
            return Err(Error::NotFound("repository change or published product process not found".into()));
        };
        if schema_version != 1 {
            return Err(Error::Conflict("controller-driven process requires a prepared working session and Git source".into()));
        }
        let current_stage_id = document
            .get("entry_stage")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Error::Other("published product-process definition has no entry_stage".into()))?
            .to_owned();
        let inserted: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO product_process_execution
                (id, repo_id, repository_change_id, process_slug, definition_sha, content_sha, schema_version, definition, current_stage_id, idempotency_key, started_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
             ON CONFLICT (repository_change_id, idempotency_key) DO NOTHING
             RETURNING id",
        )
        .bind(Uuid::new_v4())
        .bind(repo_id.as_uuid())
        .bind(repository_change_id)
        .bind(process_slug)
        .bind(&definition_sha)
        .bind(&content_sha)
        .bind(schema_version)
        .bind(&document)
        .bind(&current_stage_id)
        .bind(idempotency_key)
        .bind(started_by)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to create product-process execution: {error}")))?;

        let (execution, created) = match inserted {
            Some(id) => (load_product_process_execution_by_id(&mut tx, id).await?, true),
            None => {
                let existing = load_product_process_execution(&mut tx, repo_id, repository_change_id, idempotency_key)
                    .await?
                    .ok_or_else(|| Error::Other("idempotent product-process execution disappeared".into()))?;
                if existing.process_slug != process_slug {
                    return Err(Error::Conflict("idempotency_key was already used for a different product process".into()));
                }
                (existing, false)
            }
        };
        tx.commit().await.map_err(|error| Error::Other(format!("failed to commit product-process execution: {error}")))?;
        let mut execution = execution;
        execution.discovery_results = self.list_product_process_discovery_results(execution.id).await?;
        execution.delivery_stages = self.list_product_process_delivery_stages(&execution).await?;
        execution.history = self.list_product_process_execution_history(execution.id).await?;
        Ok((execution, created))
    }

    /// Starts the entry Discovery stage from an imported Git change. The
    /// session, task, Explore request and outbox event share one transaction:
    /// recovery cannot observe a launch without its dispatch instruction.
    // The source, actor and idempotency tuple must be checked together.
    #[allow(clippy::too_many_arguments)]
    pub async fn start_git_discovery_execution(
        &self,
        repo_id: RepoId,
        repository_change_id: Uuid,
        process_slug: &str,
        idempotency_key: &str,
        session_id: Option<Uuid>,
        source_conversation_session_id: Option<Uuid>,
        source_sha: &str,
        instruction: &str,
        started_by: &str,
    ) -> Result<(StoredProductProcessExecution, bool)> {
        let instruction = instruction.trim();
        if session_id.is_some() && source_conversation_session_id.is_some() ||
            instruction.is_empty() || instruction.len() > 4000 ||
            idempotency_key.trim().is_empty() || idempotency_key.len() > 200 ||
            source_sha.len() != 40 || !source_sha.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(Error::InvalidInput("Git Discovery needs an instruction, launch key and commit SHA".into()));
        }
        let mut tx = self.db_pool.begin().await.map_err(|error| Error::Other(format!("failed to begin Git Discovery launch: {error}")))?;
        let lock_key = format!("git-discovery:{repo_id}:{repository_change_id}:{idempotency_key}");
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(&lock_key).execute(&mut *tx).await.map_err(|error| Error::Other(format!("failed to lock Git Discovery launch: {error}")))?;
        let existing: Option<GitDiscoveryExecutionKeyRow> = sqlx::query_as(
            "SELECT id, process_slug, conversation_session_id, source_conversation_session_id, working_session_prepared, git_source_sha, git_change_slug, launch_instruction, started_by
               FROM product_process_execution WHERE repo_id = $1 AND repository_change_id = $2 AND idempotency_key = $3 FOR UPDATE",
        ).bind(repo_id.as_uuid()).bind(repository_change_id).bind(idempotency_key).fetch_optional(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to read Git Discovery retry: {error}")))?;
        if let Some((id, old_slug, old_session, old_source_session, old_session_prepared, old_sha, _, old_instruction, old_actor)) = existing {
            if old_slug != process_slug || old_session_prepared != session_id.is_some() ||
                session_id.is_some_and(|requested| old_session != Some(requested)) ||
                old_source_session != source_conversation_session_id || old_sha.as_deref() != Some(source_sha) ||
                old_instruction.as_deref() != Some(instruction) || old_actor != started_by {
                return Err(Error::Conflict("launch key is already bound to a different Git Discovery context".into()));
            }
            tx.commit().await.map_err(|error| Error::Other(format!("failed to finish Git Discovery retry: {error}")))?;
            return Ok((self.load_execution(repo_id, repository_change_id, id).await?, false));
        }
        if let Some(source_session_id) = source_conversation_session_id {
            let source_session: Option<(Uuid, String)> = sqlx::query_as(
                "SELECT repo_id, subject FROM conversation_session WHERE id = $1 FOR SHARE",
            ).bind(source_session_id).fetch_optional(&mut *tx).await
                .map_err(|error| Error::Other(format!("failed to read source conversation: {error}")))?;
            let Some((source_repo, source_owner)) = source_session else {
                return Err(Error::NotFound("source conversation not found".into()));
            };
            if source_repo != repo_id.as_uuid() || source_owner != started_by {
                return Err(Error::NotFound("source conversation not found".into()));
            }
        }
        let source: Option<(String, String)> = sqlx::query_as(
            "SELECT change.slug, source.source_sha FROM repository_change rc
               JOIN spec_change change ON change.id = rc.spec_change_id AND change.repo_id = rc.repo_id
               JOIN spec_source source ON source.repo_id = rc.repo_id
              WHERE rc.id = $1 AND rc.repo_id = $2",
        ).bind(repository_change_id).bind(repo_id.as_uuid()).fetch_optional(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to resolve imported Git change: {error}")))?;
        let Some((change_slug, imported_sha)) = source else {
            return Err(Error::NotFound("imported Git specification change not found".into()));
        };
        if imported_sha != source_sha {
            return Err(Error::Conflict("Git specification changed before Discovery was started".into()));
        }
        let definition: Option<(String, String, i32, serde_json::Value)> = sqlx::query_as(
            "SELECT source_sha, content_sha, schema_version, document FROM spec_process_definition WHERE repo_id = $1 AND slug = $2 FOR SHARE",
        ).bind(repo_id.as_uuid()).bind(process_slug).fetch_optional(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to read the imported process: {error}")))?;
        let Some((definition_sha, content_sha, schema_version, document)) = definition else {
            return Err(Error::NotFound("published product process not found".into()));
        };
        let parsed: ProductProcessDefinition = serde_json::from_value(document.clone())
            .map_err(|error| Error::Other(format!("published process is invalid: {error}")))?;
        let stage = parsed.stages.iter().find(|stage| stage.id == parsed.entry_stage)
            .ok_or_else(|| Error::Other("published process has no entry stage".into()))?;
        let agent = stage.agent.as_ref().ok_or_else(|| Error::Conflict("Discovery stage has no agent binding".into()))?;
        if schema_version != 2 || parsed.execution_mode != ProductProcessExecutionMode::ControllerDriven ||
            stage.track != ProductProcessTrack::Discovery || stage.adapter != ProductProcessAdapter::DiscussionIntent ||
            agent.backend != ProductProcessExecutionBackend::KubernetesJob {
            return Err(Error::Conflict("entry stage is not a runnable Kubernetes Discovery stage".into()));
        }
        let (organization_id, catalog) = metadata::agent_catalog::current_dispatch_catalog(&self.db_pool, repo_id).await?;
        let selection = metadata::agent_catalog::resolve_current_profile(
            &catalog, &agent.profile_id, agent.profile_version, repo_id, organization_id,
        ).map_err(|error| Error::Conflict(format!("Discovery profile {} is unavailable in the current agent catalog: {error:?}", agent.profile_id)))?;
        let resolved_profile_id = selection.profile.id.clone();
        let resolved_profile_version = selection.profile.version as i32;
        let resolved_skillsets = pin_process_skillsets(
            &mut tx,
            organization_id,
            process_slug,
            &stage.id,
            &agent.skillsets,
        ).await?;
        let mut phase_plan: Vec<(String, i32, Uuid, serde_json::Value)> = Vec::new();
        let mut phase_order = 0_i32;
        for (phase, bindings) in [("before", stage.before_skills.as_slice()), ("after", stage.after_skills.as_slice())] {
            for binding in bindings {
                let pins = pin_process_skillsets(
                    &mut tx,
                    organization_id,
                    process_slug,
                    &stage.id,
                    std::slice::from_ref(binding),
                ).await?;
                phase_plan.push((phase.to_string(), phase_order, Uuid::new_v4(), pins));
                phase_order += 1;
            }
            if phase == "before" {
                phase_plan.push(("main".into(), phase_order, Uuid::new_v4(), resolved_skillsets.clone()));
                phase_order += 1;
            }
        }
        let working_session_id = if let Some(session_id) = session_id {
            let session: Option<GitDiscoverySessionRow> = sqlx::query_as(
                "SELECT repo_id, subject, mode, intent_sha, spec_sha, client_key, status FROM conversation_session WHERE id = $1 FOR SHARE",
            ).bind(session_id).fetch_optional(&mut *tx).await
                .map_err(|error| Error::Other(format!("failed to read working Explore session: {error}")))?;
            let Some((session_repo, session_owner, mode, intent_sha, spec_sha, client_key, session_status)) = session else {
                return Err(Error::NotFound("working Explore session not found".into()));
            };
            if session_repo != repo_id.as_uuid() || session_owner != started_by {
                return Err(Error::NotFound("working Explore session not found".into()));
            }
            let expected_session_key = format!("{repository_change_id}:{process_slug}:{idempotency_key}");
            if mode != "explore" || intent_sha.is_some() || spec_sha.as_deref() != Some(source_sha) ||
                client_key.as_deref() != Some(expected_session_key.as_str()) || session_status != "open" {
                return Err(Error::Conflict("working session does not match the pinned Git Discovery launch".into()));
            }
            session_id
        } else {
            let session_id = Uuid::new_v4();
            let session_key = format!("{repository_change_id}:{process_slug}:{idempotency_key}");
            let title = format!("Git Discovery · {}", stage.id);
            sqlx::query(
                "INSERT INTO conversation_session (id, repo_id, subject, title, mode, spec_sha, client_key)
                 VALUES ($1,$2,$3,$4,'explore',$5,$6)",
            ).bind(session_id).bind(repo_id.as_uuid()).bind(started_by).bind(title)
                .bind(source_sha).bind(session_key).execute(&mut *tx).await
                .map_err(|error| Error::Other(format!("failed to create working Explore session: {error}")))?;
            session_id
        };
        let execution_id = Uuid::new_v4();
        let task_id = phase_plan.iter().find(|(phase, _, _, _)| phase == "main").map(|(_, _, task_id, _)| *task_id)
            .ok_or_else(|| Error::Other("Git Discovery phase plan has no main invocation".into()))?;
        sqlx::query(
            "INSERT INTO repository_change (id, repo_id, kind, status)
             VALUES (gen_random_uuid(), $1, 'operations', 'IN_PROGRESS')
             ON CONFLICT (repo_id) WHERE kind = 'operations' DO NOTHING",
        ).bind(repo_id.as_uuid()).execute(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to ensure operations trace for pre-DAG invocation: {error}")))?;
        let operations_change_id: Uuid = sqlx::query_scalar(
            "SELECT id FROM repository_change WHERE repo_id = $1 AND kind = 'operations'",
        ).bind(repo_id.as_uuid()).fetch_one(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to read operations trace for pre-DAG invocation: {error}")))?;
        let question = format!(
            "Explore the imported Git specification at commit {source_sha} under openspec/changes/{change_slug}/ for stage {}. Instruction: {instruction}",
            stage.id,
        );
        sqlx::query(
            "INSERT INTO product_process_execution
                (id, repo_id, repository_change_id, process_slug, definition_sha, content_sha, schema_version, definition,
                 current_stage_id, idempotency_key, started_by, conversation_session_id, source_conversation_session_id, git_source_sha, git_change_slug,
                 explore_task_id, launch_instruction, resolved_profile_id, resolved_profile_version, working_session_prepared, resolved_skillsets)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21)",
        ).bind(execution_id).bind(repo_id.as_uuid()).bind(repository_change_id).bind(process_slug)
            .bind(&definition_sha).bind(&content_sha).bind(schema_version).bind(&document)
            .bind(&stage.id).bind(idempotency_key).bind(started_by).bind(working_session_id).bind(source_conversation_session_id)
            .bind(source_sha).bind(&change_slug).bind(task_id).bind(instruction).bind(&resolved_profile_id).bind(resolved_profile_version)
            .bind(session_id.is_some()).bind(&resolved_skillsets)
            .execute(&mut *tx).await.map_err(|error| Error::Other(format!("failed to persist Git Discovery execution: {error}")))?;
        let tags = vec!["explore".to_string(), format!("product-process-profile:{}@{}", resolved_profile_id, resolved_profile_version)];
        let mut previous_task = None;
        for (index, (phase, order, phase_task_id, phase_skillsets)) in phase_plan.iter().enumerate() {
            let phase_status = if index == 0 { "open" } else { "blocked" };
            let phase_reason = if index == 0 { None } else { Some("dependencies") };
            let title = match phase.as_str() {
                "before" => format!("Before hook for Git Discovery: {}", stage.id),
                "after" => format!("After hook for Git Discovery: {}", stage.id),
                _ => format!("Explore Git Discovery: {}", stage.id),
            };
            let description = match phase.as_str() {
                "before" => format!("Prepare the inputs for stage {} from Git commit {}. Request: {}", stage.id, source_sha, instruction),
                "after" => format!("Verify and prepare the result for stage {} from Git commit {}. Request: {}", stage.id, source_sha, instruction),
                _ => question.clone(),
            };
            sqlx::query(
                "INSERT INTO agent_task (id, repo_id, title, description, status, blocked_reason, priority, author_subject, repository_change_id,
                     product_process_execution_id, skill_tags)
                 VALUES ($1,$2,$3,$4,$5,$6,'normal',$7,$8,$9,$10)",
            ).bind(phase_task_id).bind(repo_id.as_uuid()).bind(&title).bind(&description).bind(phase_status).bind(phase_reason)
                .bind(started_by).bind(operations_change_id).bind(execution_id).bind(&tags)
                .execute(&mut *tx).await.map_err(|error| Error::Other(format!("failed to create product-process phase task: {error}")))?;
            if let Some(blocking_task_id) = previous_task {
                sqlx::query("INSERT INTO agent_task_dependency (blocked_task_id, blocking_task_id, created_by) VALUES ($1,$2,$3)")
                    .bind(phase_task_id).bind(blocking_task_id).bind(started_by)
                    .execute(&mut *tx).await.map_err(|error| Error::Other(format!("failed to order product-process phase tasks: {error}")))?;
            }
            sqlx::query(
                "INSERT INTO product_process_phase_invocation
                    (id, execution_id, stage_id, visit_number, phase, phase_order, status, resolved_profile_id,
                     resolved_profile_version, resolved_skillsets, input, agent_task_id, reason)
                 VALUES ($1,$2,$3,1,$4,$5,'pending',$6,$7,$8,$9,$10,'queued behind the previous phase')",
            ).bind(Uuid::new_v4()).bind(execution_id).bind(&stage.id).bind(phase).bind(order)
                .bind(&resolved_profile_id).bind(resolved_profile_version).bind(phase_skillsets)
                .bind(serde_json::json!({"definition_sha": definition_sha, "source_sha": source_sha, "instruction": instruction, "stage_id": stage.id}))
                .bind(phase_task_id)
                .execute(&mut *tx).await.map_err(|error| Error::Other(format!("failed to persist product-process phase invocation: {error}")))?;
            previous_task = Some(*phase_task_id);
        }
        let sequence: i64 = sqlx::query_scalar(
            "UPDATE conversation_session SET next_sequence = next_sequence + 1, updated_at = now()
              WHERE id = $1 RETURNING next_sequence - 1",
        ).bind(working_session_id).fetch_one(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to reserve Explore question sequence: {error}")))?;
        sqlx::query(
            "INSERT INTO conversation_event (session_id, sequence, client_event_id, kind, actor_subject, payload)
             VALUES ($1,$2,$3,'message',$4,$5)",
        ).bind(working_session_id).bind(sequence).bind(format!("product-process:{idempotency_key}"))
            .bind(started_by).bind(serde_json::json!({"text": question, "git_source_sha": source_sha, "change_slug": change_slug}))
            .execute(&mut *tx).await.map_err(|error| Error::Other(format!("failed to record Explore question: {error}")))?;
        sqlx::query(
            "INSERT INTO conversation_explore_request (session_id, agent_task_id, client_event_id, requested_by, question)
             VALUES ($1,$2,$3,$4,$5)",
        ).bind(working_session_id).bind(task_id).bind(format!("product-process:{idempotency_key}"))
            .bind(started_by).bind(&question).execute(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to bind Explore task to working session: {error}")))?;
        sqlx::query(
            "INSERT INTO outbox (repo_id, topic, event_key, payload)
             SELECT repo_id, 'task-status-changed', id::text,
                    jsonb_build_object('task_id', id::text, 'repo_id', repo_id::text, 'title', title,
                      'old_status', 'created', 'new_status', status, 'claimed_by', claimed_by,
                      'skill_tags', to_jsonb(skill_tags), 'occurred_at', updated_at::text, 'openspec', NULL)
               FROM agent_task WHERE id = $1",
        ).bind(phase_plan[0].2).execute(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to enqueue Explore dispatch: {error}")))?;
        sqlx::query("SELECT record_product_process_stage_visit($1,$2,'running','Explore task queued','git_specification',$3)")
            .bind(execution_id).bind(&stage.id).bind(source_sha).execute(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to record Discovery visit: {error}")))?;
        tx.commit().await.map_err(|error| Error::Other(format!("failed to commit Git Discovery launch: {error}")))?;
        Ok((self.load_execution(repo_id, repository_change_id, execution_id).await?, true))
    }

    /// Lists launches for exactly one repository change.
    /// `evidence-gated-transitions` 2.2 (REQ-EGT-003): which `requires` of one transition of an execution the Evidence of its change
    /// closes (with the row that closes each) and which it does not (with the gap), and whether the platform applies them as a
    /// condition of advancing. Reads only; it decides nothing.
    pub async fn explain_product_process_transition(&self, repo_id: RepoId, repository_change_id: Uuid, execution_id: Uuid, transition_id: &str) -> Result<TransitionExplanation> {
        let execution = self.list_product_process_executions(repo_id, repository_change_id).await?
            .into_iter().find(|execution| execution.id == execution_id)
            .ok_or_else(|| Error::NotFound(format!("product-process execution {execution_id} not found")))?;
        let process: ProductProcessDefinition = serde_json::from_value(execution.definition.clone())
            .map_err(|error| Error::Other(format!("pinned product-process definition is invalid: {error}")))?;
        let transition = process.transitions.iter().find(|transition| transition.id == transition_id)
            .ok_or_else(|| Error::NotFound(format!("transition {transition_id} is not in the pinned definition of the execution")))?;
        let mut conn = self.db_pool.acquire().await.map_err(|error| Error::Other(format!("failed to acquire a connection: {error}")))?;
        let (commits, evidence) = change_commits_and_evidence(&mut conn, repo_id.as_uuid(), execution.repository_change_id).await?;
        let coverage = review_coverage(self.ancestry.as_ref(), repo_id, std::slice::from_ref(transition), &commits, &evidence).await;
        Ok(explain_transition(&process, transition, execution_id, commits, &evidence, &coverage))
    }

    /// `release-why-allowed` (REQ-RWA-001, REQ-RWA-002): one answer to why a change is merged and allowed. It sums what exists: the merge
    /// requests and commits of the change, the Evidence stated about the commits, and every transition of each pinned execution read by
    /// the same rule as `explain_product_process_transition`. A change that is not merged gets the same answer with `merged: false`
    /// (RWA-D5), and a change without an execution gets `executions: []` (RWA-D4).
    pub async fn explain_change_release(&self, repo_id: RepoId, repository_change_id: Uuid, limit: Option<usize>) -> Result<ChangeReleaseExplanation> {
        let limit = limit.unwrap_or(DEFAULT_RELEASE_LIMIT);
        if limit == 0 { return Err(Error::InvalidInput("limit must be at least 1".into())); }
        let limit = limit.min(MAX_RELEASE_LIMIT);
        let status: Option<String> = sqlx::query_scalar("SELECT status FROM repository_change WHERE id = $1 AND repo_id = $2")
            .bind(repository_change_id).bind(repo_id.as_uuid()).fetch_optional(&self.db_pool).await
            .map_err(|error| Error::Other(format!("failed to read the repository change: {error}")))?;
        let status = RepositoryChangeStatus::from_db_str(&status.ok_or_else(|| Error::NotFound(format!("repository change {repository_change_id} not found")))?);
        let mut merge_requests: Vec<ReleaseMergeRequest> = sqlx::query_as::<_, (Uuid, String, Option<DateTime<Utc>>, Option<String>)>(
            "SELECT mr.id, mr.status, mr.merged_at, mr.merge_commit_oid
               FROM merge_request mr
              WHERE mr.id IN (SELECT merge_request_id FROM agent_provenance WHERE repo_id = $1 AND repository_change_id = $2 AND merge_request_id IS NOT NULL)
              ORDER BY mr.created_at, mr.id",
        ).bind(repo_id.as_uuid()).bind(repository_change_id).fetch_all(&self.db_pool).await
            .map_err(|error| Error::Other(format!("failed to read the merge requests of the change: {error}")))?
            .into_iter().map(|(id, status, merged_at, merge_commit_oid)| ReleaseMergeRequest { id, status, merged_at, merge_commit_oid }).collect();
        // RWA-D6, RWA-D9: the status lags without a `reconcile`, the merge requests are the fact. One merged and none open; a request
        // closed without a merge is abandoned and stays in the list with its status.
        let merged = merge_requests.iter().any(|mr| mr.status == "merged") && merge_requests.iter().all(|mr| mr.status != "open");
        let mut conn = self.db_pool.acquire().await.map_err(|error| Error::Other(format!("failed to acquire a connection: {error}")))?;
        let (commit_shas, evidence) = change_commits_and_evidence(&mut conn, repo_id.as_uuid(), repository_change_id).await?;
        let origins: HashMap<String, ReleaseOrigin> = sqlx::query_as::<_, (String, String, String, String, Option<Uuid>, Option<Uuid>)>(
            "SELECT DISTINCT ON (commit_sha) commit_sha, subject, token_kind, action, agent_run_id, agent_task_id
               FROM agent_provenance
              WHERE repo_id = $1 AND repository_change_id = $2 AND commit_sha IS NOT NULL
              ORDER BY commit_sha, created_at, id",
        ).bind(repo_id.as_uuid()).bind(repository_change_id).fetch_all(&mut *conn).await
            .map_err(|error| Error::Other(format!("failed to read the origin of the commits of the change: {error}")))?
            .into_iter().map(|(commit, subject, token_kind, action, agent_run_id, agent_task_id)| (commit, ReleaseOrigin { subject, token_kind, action, agent_run_id, agent_task_id })).collect();
        // The merge commits of the merge requests are named too (RWA-D7): a change pushed with git has no commit in `agent_provenance`.
        // Transitions below keep reading the provenance commits only, as `explain_product_process_transition` does.
        let merge_shas: Vec<String> = merge_requests.iter().filter_map(|mr| mr.merge_commit_oid.clone()).filter(|oid| !commit_shas.contains(oid)).collect();
        // The merge requests come oldest first; a commit named twice keeps its first place.
        let mut seen = std::collections::HashSet::new();
        let merge_shas: Vec<String> = merge_shas.into_iter().filter(|oid| seen.insert(oid.clone())).collect();
        let merge_evidence = metadata::evidence::list_for_commits(&mut *conn, repo_id, &merge_shas).await?;
        let release_evidence = |commit: &str, rows: &[metadata::evidence::Evidence]| -> Vec<ReleaseEvidence> {
            rows.iter().filter(|row| row.subject_ref == commit).map(|row| ReleaseEvidence {
                evidence_id: row.id, predicate_type: row.predicate_type.clone(), predicate: row.predicate.clone(), produced_at: row.produced_at,
            }).collect()
        };
        let mut commits: Vec<ReleaseCommit> = commit_shas.iter().map(|commit| ReleaseCommit {
            commit: commit.clone(),
            source: "provenance".to_owned(),
            origin: origins.get(commit).cloned(),
            evidence: release_evidence(commit, &evidence),
        }).collect();
        commits.extend(merge_shas.iter().map(|commit| ReleaseCommit {
            commit: commit.clone(),
            source: "merge".to_owned(),
            origin: None,
            evidence: release_evidence(commit, &merge_evidence),
        }));
        // evidence-human-kinds REQ-EVK-003 (EVK-D2): `spec.approved` is about the approved proposal commit of a plan version and
        // `human.accepted` about the commit a person accepted; neither has to be a commit the change wrote, so neither is found through
        // `agent_provenance`. The approval is found through the commits of the change's plan versions in the spec repository (it uses
        // `evidence_subject_idx`) and kept only when it names this change; the acceptance carries the change as its link.
        let decisions: Vec<ReleaseDecision> = sqlx::query_as::<_, (Uuid, String, String, serde_json::Value, DateTime<Utc>)>(
            "SELECT e.id, e.predicate_type, e.subject_ref, e.predicate, e.produced_at
               FROM evidence e
              WHERE e.subject_kind = 'commit'
                AND ((e.predicate_type = 'spec.approved'
                      AND e.repo_id = (SELECT c.repo_id FROM spec_change c JOIN repository_change rc ON rc.spec_change_id = c.id WHERE rc.id = $2)
                      AND e.subject_ref IN (SELECT p.approved_proposal_commit_sha FROM spec_execution_plan p JOIN repository_change rc ON rc.spec_change_id = p.spec_change_id WHERE rc.id = $2)
                      AND e.predicate->>'spec_change_id' = (SELECT rc.spec_change_id::text FROM repository_change rc WHERE rc.id = $2))
                  OR (e.predicate_type = 'human.accepted' AND e.repo_id = $1 AND e.repository_change_id = $2))
              ORDER BY e.produced_at, e.id",
        ).bind(repo_id.as_uuid()).bind(repository_change_id).fetch_all(&mut *conn).await
            .map_err(|error| Error::Other(format!("failed to read the human decisions of the change: {error}")))?
            .into_iter().map(|(evidence_id, predicate_type, commit, predicate, produced_at)| ReleaseDecision { evidence_id, predicate_type, commit, predicate, produced_at }).collect();
        drop(conn);
        let mut executions = Vec::new();
        for execution in self.list_product_process_executions(repo_id, repository_change_id).await? {
            let process: ProductProcessDefinition = serde_json::from_value(execution.definition.clone())
                .map_err(|error| Error::Other(format!("pinned product-process definition is invalid: {error}")))?;
            let coverage = review_coverage(self.ancestry.as_ref(), repo_id, &process.transitions, &commit_shas, &evidence).await;
            let transitions = process.transitions.iter().map(|transition| explain_transition(&process, transition, execution.id, commit_shas.clone(), &evidence, &coverage)).collect();
            executions.push(ReleaseExecution { execution_id: execution.id, process_slug: execution.process_slug.clone(), current_stage_id: execution.current_stage_id.clone(), transitions });
        }
        // RWA-D8: `merged` and the transitions above read the whole lists, only what is returned is cut to the last `limit`.
        let (merge_requests_total, commits_total) = (merge_requests.len(), commits.len());
        let merge_requests = merge_requests.split_off(merge_requests_total.saturating_sub(limit));
        let commits = commits.split_off(commits_total.saturating_sub(limit));
        Ok(ChangeReleaseExplanation { repository_change_id, status: status.as_str().to_owned(), merged, merge_requests_total, merge_requests, commits_total, commits, decisions, executions })
    }

    pub async fn list_product_process_executions(&self, repo_id: RepoId, repository_change_id: Uuid) -> Result<Vec<StoredProductProcessExecution>> {
        let rows = sqlx::query_as::<_, ProductProcessExecutionRow>(
            "SELECT id, repo_id, repository_change_id, process_slug, definition_sha, content_sha, schema_version, definition, current_stage_id, status, revision, started_by, created_at, conversation_session_id, source_conversation_session_id, git_source_sha, git_change_slug, explore_task_id, resolved_profile_id, resolved_profile_version, resolved_skillsets
             FROM product_process_execution WHERE repo_id = $1 AND repository_change_id = $2 ORDER BY created_at, id",
        )
        .bind(repo_id.as_uuid())
        .bind(repository_change_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|error| Error::Other(format!("failed to list product-process executions: {error}")))?;
        let mut executions: Vec<StoredProductProcessExecution> = rows.into_iter().map(Into::into).collect();
        for execution in &mut executions {
            execution.phase_invocations = self.list_product_process_phase_invocations(execution.id).await?;
            execution.discovery_results = self.list_product_process_discovery_results(execution.id).await?;
            execution.delivery_stages = self.list_product_process_delivery_stages(execution).await?;
            execution.history = self.list_product_process_execution_history(execution.id).await?;
        }
        Ok(executions)
    }

    // This existing transaction binds execution scope, exact versions and actor attribution atomically.
    #[allow(clippy::too_many_arguments)]
    pub async fn command_product_process_execution(
        &self, repo_id: RepoId, repository_change_id: Uuid, execution_id: Uuid,
        action: &str, idempotency_key: &str, expected_revision: i64, reason: &str, actor_subject: &str,
    ) -> Result<StoredProductProcessExecution> {
        let key = idempotency_key.trim();
        let reason = reason.trim();
        if !matches!(action, "pause" | "resume" | "cancel") || key.is_empty() || key.len() > 200 || reason.is_empty() || reason.len() > 2000 {
            return Err(Error::InvalidInput("action, idempotency_key, and reason are required and must be within their limits".into()));
        }
        if expected_revision < 0 { return Err(Error::InvalidInput("expected_revision must not be negative".into())); }
        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        let current: Option<(String, i64)> = sqlx::query_as(
            "SELECT status, revision FROM product_process_execution WHERE id = $1 AND repo_id = $2 AND repository_change_id = $3 FOR UPDATE",
        ).bind(execution_id).bind(repo_id.as_uuid()).bind(repository_change_id)
            .fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        let Some((status, revision)) = current else { return Err(Error::NotFound("product-process execution not found".into())); };
        if let Some((old_action, old_reason)) = sqlx::query_as::<_, (String, String)>(
            "SELECT action, reason FROM product_process_execution_command WHERE execution_id = $1 AND idempotency_key = $2",
        ).bind(execution_id).bind(key).fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))? {
            if old_action != action || old_reason != reason { return Err(Error::Conflict("idempotency_key was already used for a different command".into())); }
            tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
            return self.load_execution(repo_id, repository_change_id, execution_id).await;
        }
        if expected_revision != revision { return Err(Error::Conflict(format!("stale product-process revision: expected {expected_revision}, current {revision}"))); }
        let (next, event_type) = match (action, status.as_str()) {
            ("pause", "active") => ("pausing", "pause_requested"),
            ("resume", "paused") => ("active", "resumed"),
            ("cancel", "active" | "pausing" | "paused") => ("cancelling", "cancel_requested"),
            _ => return Err(Error::Conflict(format!("cannot {action} product-process execution from {status}"))),
        };
        if action == "resume" {
            let specification_rework_pending: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                    SELECT 1 FROM product_process_stage_visit latest
                     WHERE latest.execution_id = $1 AND latest.stage_id = 'specification'
                       AND latest.visit_number = (SELECT max(visit_number) FROM product_process_stage_visit WHERE execution_id = $1 AND stage_id = 'specification')
                       AND latest.event_number = (SELECT max(event_number) FROM product_process_stage_visit WHERE execution_id = $1 AND stage_id = 'specification' AND visit_number = latest.visit_number)
                       AND latest.state <> 'succeeded'
                       AND EXISTS (
                           SELECT 1 FROM product_process_stage_visit rework
                            WHERE rework.execution_id = latest.execution_id AND rework.stage_id = latest.stage_id
                              AND rework.visit_number = latest.visit_number
                              AND rework.source_kind = 'mr_review'
                              AND rework.reason LIKE '%human_decision: specification_rework%'
                       )
                )",
            ).bind(execution_id).fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
            if specification_rework_pending {
                return Err(Error::Conflict("product-process specification rework needs a new approved Discovery version before resume".into()));
            }
        }
        let command_id = Uuid::new_v4();
        let result_revision = revision + 1;
        sqlx::query("INSERT INTO product_process_execution_command (id, repo_id, execution_id, idempotency_key, action, reason, expected_revision, result_revision, result_status, actor_subject) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
            .bind(command_id).bind(repo_id.as_uuid()).bind(execution_id).bind(key).bind(action).bind(reason).bind(expected_revision).bind(result_revision).bind(next).bind(actor_subject)
            .execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        sqlx::query("UPDATE product_process_execution SET status = $2, revision = $3 WHERE id = $1")
            .bind(execution_id).bind(next).bind(result_revision).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        sqlx::query("INSERT INTO product_process_execution_event (repo_id, execution_id, command_id, event_type, from_status, to_status, reason, actor_subject) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(repo_id.as_uuid()).bind(execution_id).bind(command_id).bind(event_type).bind(status).bind(next).bind(reason).bind(actor_subject)
            .execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        if action == "resume" {
            sqlx::query(
                "WITH inserted AS (
                    INSERT INTO outbox (repo_id, topic, event_key, payload)
                    SELECT task.repo_id, 'task-status-changed',
                           'product-process-resume:' || $2::text || ':' || task.id::text,
                           jsonb_build_object('task_id', task.id, 'repo_id', task.repo_id,
                             'old_status', 'paused', 'new_status', 'open', 'skill_tags', task.skill_tags,
                             'coding_ready', (task.spec_change_task_id IS NOT NULL OR task.merge_request_id IS NOT NULL),
                             'occurred_at', now())
                    FROM agent_task task
                    WHERE task.product_process_execution_id = $1 AND task.status = 'open'
                    RETURNING 1
                 ) SELECT pg_notify('platform_outbox', $3) FROM inserted",
            ).bind(execution_id).bind(command_id).bind(repo_id.to_string())
                .execute(&mut *tx).await.map_err(|e| Error::Other(format!("failed to queue product-process resume dispatch: {e}")))?;
        }
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        self.load_execution(repo_id, repository_change_id, execution_id).await
    }

    pub async fn list_pausing_product_process_executions(&self, repo_id: RepoId) -> Result<Vec<Uuid>> {
        sqlx::query_scalar("SELECT id FROM product_process_execution WHERE repo_id = $1 AND status = 'pausing' ORDER BY created_at, id")
            .bind(repo_id.as_uuid()).fetch_all(&self.db_pool).await.map_err(|e| Error::Other(e.to_string()))
    }

    pub async fn list_product_process_cancellation_work(&self) -> Result<Vec<ProductProcessCancellationWork>> {
        sqlx::query_as(
            "SELECT execution.repo_id, execution.id AS execution_id, intent.operation_key, intent.run_id
               FROM product_process_execution execution
               JOIN agent_task task ON task.product_process_execution_id = execution.id
               JOIN managed_job_intent intent ON intent.task_id = task.id
              WHERE execution.status = 'cancelling'
             UNION ALL
             SELECT execution.repo_id, execution.id AS execution_id, retry.operation_key, retry.child_run_id AS run_id
               FROM product_process_execution execution
               JOIN agent_task task ON task.product_process_execution_id = execution.id
               JOIN managed_job_retry retry ON retry.task_id = task.id
              WHERE execution.status = 'cancelling'
             UNION ALL
             SELECT execution.repo_id, execution.id AS execution_id, NULL::text AS operation_key, NULL::uuid AS run_id
               FROM product_process_execution execution
              WHERE execution.status = 'cancelling'
                AND NOT EXISTS (
                    SELECT 1 FROM agent_task task
                    JOIN managed_job_intent intent ON intent.task_id = task.id
                    WHERE task.product_process_execution_id = execution.id
                )
                AND NOT EXISTS (
                    SELECT 1 FROM agent_task task
                    JOIN managed_job_retry retry ON retry.task_id = task.id
                    WHERE task.product_process_execution_id = execution.id
                )
              ORDER BY 1, 2, 3",
        )
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to list product-process cancellation work: {e}")))
    }

    pub async fn acknowledge_product_process_pause(&self, repo_id: RepoId, execution_id: Uuid, actor_subject: &str) -> Result<bool> {
        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        let status: Option<String> = sqlx::query_scalar("SELECT status FROM product_process_execution WHERE id = $1 AND repo_id = $2 FOR UPDATE")
            .bind(execution_id).bind(repo_id.as_uuid()).fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        let Some(status) = status else { return Err(Error::NotFound("product-process execution not found".into())); };
        if status != "pausing" { tx.commit().await.map_err(|e| Error::Other(e.to_string()))?; return Ok(status == "paused"); }
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                SELECT 1 FROM agent_run r JOIN agent_task t ON t.id = r.agent_task_id
                 WHERE t.product_process_execution_id = $1
                   AND (r.status = 'running'
                        OR (r.status = 'created' AND NOT EXISTS (
                            SELECT 1 FROM managed_job_retry waiting
                             WHERE waiting.child_run_id = r.id AND waiting.state IN ('reserved','run_created'))))
             ) OR EXISTS (
                SELECT 1 FROM managed_job_retry mr JOIN agent_task t ON t.id = mr.task_id
                 WHERE t.product_process_execution_id = $1 AND mr.state = 'job_created'
             ) OR EXISTS (
                SELECT 1 FROM managed_job_intent intent JOIN agent_task t ON t.id = intent.task_id
                 WHERE t.product_process_execution_id = $1
                   AND intent.lease_owner IS NOT NULL AND intent.lease_expires_at > now()
                   AND intent.state IN ('pending','run_created','job_created')
             )",
        )
            .bind(execution_id).fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        if active { tx.commit().await.map_err(|e| Error::Other(e.to_string()))?; return Ok(false); }
        sqlx::query("UPDATE product_process_execution SET status = 'paused', revision = revision + 1 WHERE id = $1")
            .bind(execution_id).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        sqlx::query("INSERT INTO product_process_execution_event (repo_id, execution_id, event_type, from_status, to_status, reason, actor_subject) VALUES ($1,$2,'pause_confirmed','pausing','paused','safe boundary confirmed',$3)")
            .bind(repo_id.as_uuid()).bind(execution_id).bind(actor_subject).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(true)
    }

    pub async fn acknowledge_product_process_cancellation(&self, repo_id: RepoId, execution_id: Uuid, actor_subject: &str) -> Result<bool> {
        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        let status: Option<String> = sqlx::query_scalar("SELECT status FROM product_process_execution WHERE id = $1 AND repo_id = $2 FOR UPDATE")
            .bind(execution_id).bind(repo_id.as_uuid()).fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        let Some(status) = status else { return Err(Error::NotFound("product-process execution not found".into())); };
        if status != "cancelling" { tx.commit().await.map_err(|e| Error::Other(e.to_string()))?; return Ok(status == "cancelled"); }
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                SELECT 1 FROM agent_run run JOIN agent_task task ON task.id = run.agent_task_id
                 WHERE task.product_process_execution_id = $1
                   AND run.status NOT IN ('completed', 'failed', 'cancelled', 'timed_out')
                   AND NOT (run.status = 'created' AND EXISTS (
                       SELECT 1 FROM managed_job_retry waiting
                        WHERE waiting.child_run_id = run.id AND waiting.state IN ('reserved','run_created')))
             )",
        )
        .bind(execution_id).fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        if active { tx.commit().await.map_err(|e| Error::Other(e.to_string()))?; return Ok(false); }
        // Same effect as `AgentTaskRepository::cancel` has on a task's waiting retries (REQ-ACI-029); the shared helper
        // lives in `metadata`, which this crate already depends on.
        let task_ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM agent_task WHERE product_process_execution_id = $1")
            .bind(execution_id).fetch_all(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        metadata::cancel_pending_retries(&mut tx, &task_ids).await?;
        sqlx::query("UPDATE agent_task SET status = 'cancelled', updated_at = now() WHERE product_process_execution_id = $1 AND status IN ('open', 'in_progress')")
            .bind(execution_id).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        sqlx::query("UPDATE product_process_execution SET status = 'cancelled', revision = revision + 1 WHERE id = $1")
            .bind(execution_id).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        sqlx::query("INSERT INTO product_process_execution_event (repo_id, execution_id, event_type, from_status, to_status, reason, actor_subject) VALUES ($1,$2,'cancel_confirmed','cancelling','cancelled','owned work stopped',$3)")
            .bind(repo_id.as_uuid()).bind(execution_id).bind(actor_subject).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(true)
    }

    async fn load_execution(&self, repo_id: RepoId, repository_change_id: Uuid, execution_id: Uuid) -> Result<StoredProductProcessExecution> {
        let row = sqlx::query_as::<_, ProductProcessExecutionRow>(PRODUCT_PROCESS_EXECUTION_BY_ID_QUERY).bind(execution_id)
            .fetch_optional(&self.db_pool).await.map_err(|e| Error::Other(e.to_string()))?
            .filter(|row| row.repo_id == repo_id.as_uuid() && row.repository_change_id == repository_change_id)
            .ok_or_else(|| Error::NotFound("product-process execution not found".into()))?;
        let mut execution = StoredProductProcessExecution::from(row);
        execution.phase_invocations = self.list_product_process_phase_invocations(execution.id).await?;
        execution.discovery_results = self.list_product_process_discovery_results(execution.id).await?;
        execution.delivery_stages = self.list_product_process_delivery_stages(&execution).await?;
        execution.history = self.list_product_process_execution_history(execution.id).await?;
        Ok(execution)
    }

    async fn list_product_process_phase_invocations(&self, execution_id: Uuid) -> Result<Vec<StoredProductProcessPhaseInvocation>> {
        sqlx::query_as::<_, StoredProductProcessPhaseInvocation>(
            "SELECT id, stage_id, visit_number, phase, phase_order, attempt_number, status,
                    resolved_profile_id, resolved_profile_version, resolved_skillsets, input, result,
                    agent_task_id, agent_run_id, reason, started_at, finished_at, created_at, updated_at
               FROM product_process_phase_invocation
              WHERE execution_id = $1
              ORDER BY stage_id, visit_number, phase_order, attempt_number, id",
        )
        .bind(execution_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|error| Error::Other(format!("failed to read product-process phase invocations: {error}")))
    }

    async fn list_product_process_execution_history(&self, execution_id: Uuid) -> Result<Vec<ProductProcessExecutionHistoryEvent>> {
        let rows: Vec<(String, String, String, String, String, DateTime<Utc>)> = sqlx::query_as("SELECT event_type, from_status, to_status, reason, actor_subject, created_at FROM product_process_execution_event WHERE execution_id = $1 ORDER BY id")
            .bind(execution_id).fetch_all(&self.db_pool).await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(rows.into_iter().map(|r| ProductProcessExecutionHistoryEvent { event_type: r.0, from_status: r.1, to_status: r.2, reason: r.3, actor_subject: r.4, created_at: r.5 }).collect())
    }

    async fn list_product_process_delivery_stages(&self, execution: &StoredProductProcessExecution) -> Result<Vec<StoredProductProcessDeliveryStage>> {
        let tasks: Vec<ProductProcessTaskEvidence> = sqlx::query_as::<_, (Uuid, String, String)>(
            "SELECT id, title, status FROM agent_task WHERE product_process_execution_id = $1 ORDER BY created_at, id",
        ).bind(execution.id).fetch_all(&self.db_pool).await
            .map_err(|error| Error::Other(format!("failed to read product-process Delivery tasks: {error}")))?
            .into_iter().map(|row| ProductProcessTaskEvidence { id: row.0, title: row.1, status: row.2 }).collect();
        let attempts: Vec<ProductProcessAttemptEvidence> = sqlx::query_as::<_, (Uuid, Option<Uuid>, Option<Uuid>, String, Option<String>, Option<String>, Option<String>, DateTime<Utc>)>(
            "SELECT r.id, r.agent_task_id, r.parent_run_id, r.status, r.outcome, r.summary, f.class, r.created_at
             FROM agent_run r JOIN agent_task t ON t.id = r.agent_task_id
             LEFT JOIN agent_run_failure f ON f.run_id = r.id
             WHERE r.repo_id = $1 AND t.product_process_execution_id = $2
             ORDER BY t.id, r.created_at, r.id",
        ).bind(execution.repo_id).bind(execution.id).fetch_all(&self.db_pool).await
            .map_err(|error| Error::Other(format!("failed to read product-process coding attempts: {error}")))?
            .into_iter().filter_map(|row| row.1.map(|task_id| ProductProcessAttemptEvidence {
                id: row.0, task_id, parent_run_id: row.2, status: row.3, outcome: row.4, summary: row.5,
                failure_class: row.6, created_at: row.7,
            })).collect();
        let checkpoints: Vec<ProductProcessCheckpointEvidence> = sqlx::query_as::<_, (Uuid, Uuid, Uuid, String, String, DateTime<Utc>)>(
            "SELECT c.id, c.run_id, c.task_id, c.state, c.manifest_hash, c.created_at
             FROM agent_checkpoint c JOIN agent_task t ON t.id = c.task_id
             WHERE t.product_process_execution_id = $1 ORDER BY c.created_at, c.id",
        ).bind(execution.id).fetch_all(&self.db_pool).await
            .map_err(|error| Error::Other(format!("failed to read product-process checkpoints: {error}")))?
            .into_iter().map(|row| ProductProcessCheckpointEvidence {
                id: row.0, run_id: row.1, task_id: row.2, state: row.3, manifest_hash: row.4, created_at: row.5,
            }).collect();
        let artifacts: Vec<ProductProcessArtifactEvidence> = sqlx::query_as::<_, (Uuid, Option<Uuid>, Option<String>, Option<Uuid>, String)>(
            "SELECT p.id, p.agent_task_id, p.commit_sha, COALESCE(p.merge_request_id, linked.merge_request_id), p.action
             FROM agent_provenance p
             LEFT JOIN LATERAL (
                 SELECT candidate.merge_request_id FROM agent_provenance candidate
                 JOIN merge_request mr ON mr.id = candidate.merge_request_id
                 WHERE p.commit_sha IS NOT NULL AND candidate.repository_change_id = p.repository_change_id
                   AND candidate.agent_task_id = p.agent_task_id AND candidate.repo_id = p.repo_id
                   AND mr.target_repo_id = p.repo_id AND mr.source_branch = p.resource_ref
                 ORDER BY candidate.created_at DESC, candidate.id DESC LIMIT 1
             ) linked ON TRUE
             JOIN agent_task task ON task.id = p.agent_task_id AND task.product_process_execution_id = $2
             WHERE p.repo_id = $1 ORDER BY p.created_at, p.id",
        ).bind(execution.repo_id).bind(execution.id).fetch_all(&self.db_pool).await
            .map_err(|error| Error::Other(format!("failed to read product-process coding artifacts: {error}")))?
            .into_iter().map(|row| ProductProcessArtifactEvidence {
                id: row.0, task_id: row.1, commit_sha: row.2, merge_request_id: row.3, action: row.4,
            }).collect();
        let checks: Vec<ProductProcessCheckEvidence> = sqlx::query_as::<_, (Uuid, String, String, String, Option<String>, Option<String>)>(
            "SELECT DISTINCT c.id, c.sha, c.context, c.status, c.conclusion, c.target_url
             FROM mr_status_check c JOIN agent_provenance p ON p.repo_id = c.repo_id AND p.commit_sha = c.sha
             JOIN agent_task task ON task.id = p.agent_task_id AND task.product_process_execution_id = $1
             WHERE c.repo_id = $2 ORDER BY c.id",
        ).bind(execution.id).bind(execution.repo_id).fetch_all(&self.db_pool).await
            .map_err(|error| Error::Other(format!("failed to read product-process check evidence: {error}")))?
            .into_iter().map(|row| ProductProcessCheckEvidence {
                id: row.0, sha: row.1, context: row.2, status: row.3, conclusion: row.4, target_url: row.5,
            }).collect();
        let dev_verifications: Vec<ProductProcessDevEvidence> = sqlx::query_as::<_, (Uuid, String, String, serde_json::Value, Option<serde_json::Value>, serde_json::Value)>(
            "SELECT d.id, d.environment, d.status, d.desired_versions, d.actual_versions, d.evidence
             FROM dev_verification_session d JOIN spec_execution_plan p ON p.id = d.execution_plan_id
             JOIN repository_change rc ON rc.spec_change_id = p.spec_change_id AND rc.repo_id = d.repo_id
             WHERE rc.id = $1 ORDER BY d.created_at, d.id",
        ).bind(execution.repository_change_id).fetch_all(&self.db_pool).await
            .map_err(|error| Error::Other(format!("failed to read product-process Dev evidence: {error}")))?
            .into_iter().map(|row| ProductProcessDevEvidence {
                id: row.0, environment: row.1, status: row.2, desired_versions: row.3, actual_versions: row.4, evidence: row.5,
            }).collect();
        let visits: Vec<ProductProcessVisitRow> = sqlx::query_as(
            "SELECT stage_id, visit_number, event_number, event_type, from_state, state, reason, source_kind, source_ref, occurred_at
             FROM product_process_stage_visit WHERE execution_id = $1 ORDER BY stage_id, visit_number, event_number",
        ).bind(execution.id).fetch_all(&self.db_pool).await
            .map_err(|error| Error::Other(format!("failed to read product-process Delivery stage history: {error}")))?;
        let mut stages = Vec::new();
        for stage in execution.definition.get("stages").and_then(serde_json::Value::as_array).into_iter().flatten()
            .filter(|stage| stage.get("track").and_then(serde_json::Value::as_str) == Some("delivery")) {
            let stage_id = stage.get("id").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
            let adapter = stage.get("adapter").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
            let stage_visits: Vec<StoredProductProcessStageVisit> = visits.iter().filter(|row| row.0 == stage_id).map(|row| StoredProductProcessStageVisit {
                visit_number: row.1, event_number: row.2, event_type: row.3.clone(), from_state: row.4.clone(), state: row.5.clone(),
                reason: row.6.clone(), source_kind: row.7.clone(), source_ref: row.8.clone(), occurred_at: row.9,
            }).collect();
            let last = stage_visits.last();
            let mut projection = StoredProductProcessDeliveryStage {
                stage_id, adapter, state: last.map(|visit| visit.state.clone()).unwrap_or_else(|| "unknown".into()),
                reason: last.map(|visit| visit.reason.clone()).unwrap_or_else(|| "no durable visit has been recorded".into()),
                visits: stage_visits, tasks: Vec::new(), attempts: Vec::new(), checkpoints: Vec::new(),
                artifacts: Vec::new(), checks: Vec::new(), dev_verifications: Vec::new(),
            };
            match projection.adapter.as_str() {
                "task_plan" => projection.tasks = tasks.clone(),
                "managed_coding_chain" => {
                    projection.tasks = tasks.clone();
                    projection.attempts = attempts.clone();
                    projection.checkpoints = checkpoints.clone();
                    projection.artifacts = artifacts.clone();
                }
                "checks" => { projection.artifacts = artifacts.clone(); projection.checks = checks.clone(); }
                "dev_verification" => projection.dev_verifications = dev_verifications.clone(),
                _ => {}
            }
            stages.push(projection);
        }
        Ok(stages)
    }

    async fn list_product_process_discovery_results(&self, execution_id: Uuid) -> Result<Vec<ProductProcessDiscoveryResult>> {
        let rows: Vec<ProductProcessDiscoveryRow> = sqlx::query_as(
            "SELECT id, execution_id, stage_id, output, outcome, summary, reason, intent_sha, spec_sha, sources, recorded_by, source_run_id, visit_number, created_at
             FROM product_process_discovery_result WHERE execution_id = $1 ORDER BY created_at, id",
        )
        .bind(execution_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|error| Error::Other(format!("failed to read product-process Discovery results: {error}")))?;
        rows.into_iter()
            .map(|row| {
                Ok(ProductProcessDiscoveryResult {
                    id: row.0,
                    execution_id: row.1,
                    stage_id: row.2,
                    output: row.3,
                    outcome: serde_json::from_value(serde_json::Value::String(row.4))
                        .map_err(|error| Error::Other(format!("stored Discovery outcome is invalid: {error}")))?,
                    summary: row.5,
                    reason: row.6,
                    intent_sha: row.7,
                    spec_sha: row.8,
                    sources: serde_json::from_value(row.9)
                        .map_err(|error| Error::Other(format!("stored Discovery sources are invalid: {error}")))?,
                    recorded_by: row.10,
                    source_run_id: row.11,
                    visit_number: row.12,
                    created_at: row.13,
                })
            })
            .collect()
    }

    /// Appends one typed result for a declared Discovery output. Negative
    /// hypothesis results terminate this execution before its Delivery track.
    // This existing transaction binds execution scope, exact versions and actor attribution atomically.
    #[allow(clippy::too_many_arguments)]
    pub async fn record_product_process_discovery_result(
        &self,
        repo_id: RepoId,
        repository_change_id: Uuid,
        execution_id: Uuid,
        stage_id: &str,
        output: &str,
        outcome: ProductProcessDiscoveryOutcome,
        summary: &str,
        reason: Option<&str>,
        intent_sha: &str,
        spec_sha: &str,
        sources: &[ProductProcessDiscoverySource],
        recorded_by: &str,
    ) -> Result<ProductProcessDiscoveryResult> {
        let summary = summary.trim();
        if summary.is_empty() || summary.len() > 4000 || intent_sha.trim().is_empty() || spec_sha.trim().is_empty() || recorded_by.trim().is_empty() || sources.is_empty() {
            return Err(Error::InvalidInput("summary, intent/spec versions, author and at least one source are required".into()));
        }
        if outcome == ProductProcessDiscoveryOutcome::Negative && reason.is_none_or(|value| value.trim().is_empty()) {
            return Err(Error::InvalidInput("negative Discovery results require a reason".into()));
        }

        let mut tx = self.db_pool.begin().await.map_err(|error| Error::Other(format!("failed to begin product-process Discovery result: {error}")))?;
        let execution: Option<(serde_json::Value, String)> = sqlx::query_as(
            "SELECT definition, status FROM product_process_execution
             WHERE id = $1 AND repo_id = $2 AND repository_change_id = $3 FOR UPDATE",
        )
        .bind(execution_id)
        .bind(repo_id.as_uuid())
        .bind(repository_change_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to read product-process execution: {error}")))?;
        let Some((definition, status)) = execution else {
            return Err(Error::NotFound("product-process execution not found".into()));
        };
        // Pausing dispatch must still permit the new Discovery evidence needed by its rework gate.
        // Negative results change execution status, so they remain restricted to active executions.
        if status != "active" && !(status == "paused" && outcome != ProductProcessDiscoveryOutcome::Negative) {
            return Err(Error::Conflict("product-process execution does not accept Discovery results in its current state".into()));
        }
        let process: crate::ProductProcessDefinition = serde_json::from_value(definition)
            .map_err(|error| Error::Other(format!("stored product-process definition is invalid: {error}")))?;
        let stage = process.stages.iter().find(|stage| stage.id == stage_id)
            .ok_or_else(|| Error::InvalidInput("stage_id is not declared by the pinned definition".into()))?;
        if stage.track != crate::ProductProcessTrack::Discovery || !stage.outputs.iter().any(|declared| declared == output) {
            return Err(Error::InvalidInput("output must be declared by the selected Discovery stage".into()));
        }
        if outcome == ProductProcessDiscoveryOutcome::Negative && output != "validated_hypothesis" {
            return Err(Error::InvalidInput("only a validated_hypothesis result can terminate Discovery".into()));
        }

        let id = Uuid::new_v4();
        let sources_json = serde_json::to_value(sources).map_err(|error| Error::Other(format!("failed to encode Discovery sources: {error}")))?;
        let outcome_text = match outcome {
            ProductProcessDiscoveryOutcome::Positive => "positive",
            ProductProcessDiscoveryOutcome::Negative => "negative",
            ProductProcessDiscoveryOutcome::Unknown => "unknown",
        };
        let row: ProductProcessDiscoveryRow = sqlx::query_as(
            "INSERT INTO product_process_discovery_result
               (id, execution_id, stage_id, output, outcome, summary, reason, intent_sha, spec_sha, sources, recorded_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
             RETURNING id, execution_id, stage_id, output, outcome, summary, reason, intent_sha, spec_sha, sources, recorded_by, source_run_id, visit_number, created_at",
        )
        .bind(id)
        .bind(execution_id)
        .bind(stage_id)
        .bind(output)
        .bind(outcome_text)
        .bind(summary)
        .bind(reason.map(str::trim))
        .bind(intent_sha)
        .bind(spec_sha)
        .bind(&sources_json)
        .bind(recorded_by)
        .fetch_one(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to save product-process Discovery result: {error}")))?;
        if outcome == ProductProcessDiscoveryOutcome::Negative {
            sqlx::query("UPDATE product_process_execution SET current_stage_id = $2, status = 'discovery_rejected', revision = revision + 1 WHERE id = $1")
                .bind(execution_id)
                .bind(stage_id)
                .execute(&mut *tx)
                .await
                .map_err(|error| Error::Other(format!("failed to finish negative Discovery execution: {error}")))?;
        }
        tx.commit().await.map_err(|error| Error::Other(format!("failed to commit product-process Discovery result: {error}")))?;
        Ok(ProductProcessDiscoveryResult {
            id: row.0,
            execution_id: row.1,
            stage_id: row.2,
            output: row.3,
            outcome: serde_json::from_value(serde_json::Value::String(row.4)).map_err(|error| Error::Other(format!("stored Discovery outcome is invalid: {error}")))?,
            summary: row.5,
            reason: row.6,
            intent_sha: row.7,
            spec_sha: row.8,
            sources: serde_json::from_value(row.9).map_err(|error| Error::Other(format!("stored Discovery sources are invalid: {error}")))?,
            recorded_by: row.10,
            source_run_id: row.11,
            visit_number: row.12,
            created_at: row.13,
        })
    }

    /// Accepts the publication made by the Explore run bound to the current
    /// Git Discovery visit. The transaction makes run ownership, visit state,
    /// typed evidence, and the next-stage projection one atomic decision.
    // Keep independent scope and actor pins explicit at this transaction boundary.
    #[allow(clippy::too_many_arguments)]
    pub async fn accept_git_discovery_run_result(
        &self,
        repo_id: RepoId,
        repository_change_id: Uuid,
        execution_id: Uuid,
        task_id: Uuid,
        run_id: Uuid,
        summary: &str,
        sources: &[ProductProcessDiscoverySource],
        recorded_by: &str,
    ) -> Result<ProductProcessDiscoveryResult> {
        let summary = summary.trim();
        if summary.is_empty() || summary.len() > 4000 || recorded_by.trim().is_empty() || sources.is_empty() {
            return Err(Error::InvalidInput("a grounded summary, Git source, and actor are required".into()));
        }

        let mut tx = self.db_pool.begin().await.map_err(|error| Error::Other(format!("failed to begin Git Discovery callback: {error}")))?;
        if let Some((old_execution_id, old_summary, old_sources, old_visit)) = sqlx::query_as::<_, (Uuid, String, serde_json::Value, i32)>(
            "SELECT execution_id, summary, sources, visit_number FROM product_process_discovery_result WHERE source_run_id = $1",
        ).bind(run_id).fetch_optional(&mut *tx).await.map_err(|error| Error::Other(format!("failed to check Git Discovery callback replay: {error}")))? {
            let requested_sources = serde_json::to_value(sources).map_err(|error| Error::Other(format!("failed to encode Git Discovery sources: {error}")))?;
            if old_execution_id != execution_id || old_summary != summary || old_sources != requested_sources {
                return Err(Error::Conflict("Explore run already published a different Discovery result".into()));
            }
            tx.commit().await.map_err(|error| Error::Other(format!("failed to finish Git Discovery callback replay: {error}")))?;
            return self.list_product_process_discovery_results(execution_id).await?
                .into_iter().find(|result| result.source_run_id == Some(run_id) && result.visit_number == Some(old_visit))
                .ok_or_else(|| Error::Other("replayed Git Discovery result disappeared".into()));
        }

        type GitDiscoveryExecutionRow = (Uuid, Uuid, String, String, Option<String>, Option<String>, Option<Uuid>, serde_json::Value);
        let execution: Option<GitDiscoveryExecutionRow> = sqlx::query_as(
            "SELECT repo_id, repository_change_id, status, current_stage_id, git_source_sha, git_change_slug, explore_task_id, definition
               FROM product_process_execution WHERE id = $1 FOR UPDATE",
        ).bind(execution_id).fetch_optional(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to lock Git Discovery execution: {error}")))?;
        let Some((execution_repo, execution_change, status, stage_id, source_sha, _change_slug, explore_task_id, definition)) = execution else {
            return Err(Error::NotFound("Git Discovery execution not found".into()));
        };
        if execution_repo != repo_id.as_uuid() || execution_change != repository_change_id || status != "active" {
            return Err(Error::Conflict("Git Discovery execution is outside this callback's active scope".into()));
        }
        if explore_task_id != Some(task_id) {
            return Err(Error::Conflict("Explore task no longer owns the current Git Discovery visit".into()));
        }
        let task_execution: Option<Uuid> = sqlx::query_scalar(
            "SELECT product_process_execution_id FROM agent_task WHERE id = $1 AND repo_id = $2 FOR SHARE",
        ).bind(task_id).bind(repo_id.as_uuid()).fetch_optional(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to verify Git Discovery task ownership: {error}")))?;
        if task_execution != Some(execution_id) {
            return Err(Error::NotFound("Explore task is not linked to this Git Discovery execution".into()));
        }
        let run_status: Option<String> = sqlx::query_scalar(
            "SELECT status FROM agent_run WHERE id = $1 AND repo_id = $2 AND agent_task_id = $3 FOR SHARE",
        ).bind(run_id).bind(repo_id.as_uuid()).bind(task_id).fetch_optional(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to verify Git Discovery Run ownership: {error}")))?;
        if run_status.as_deref() != Some("running") {
            return Err(Error::Conflict("only the active Explore Run may complete the current Git Discovery visit".into()));
        }
        let Some(source_sha) = source_sha else {
            return Err(Error::Conflict("Git Discovery execution has no pinned source commit".into()));
        };
        if sources.iter().any(|source| !matches!(source, ProductProcessDiscoverySource::GitDocument { sha, .. } if sha == &source_sha)) {
            return Err(Error::InvalidInput("Git Discovery callback sources must resolve to its pinned commit".into()));
        }

        let process: crate::ProductProcessDefinition = serde_json::from_value(definition)
            .map_err(|error| Error::Other(format!("pinned product-process definition is invalid: {error}")))?;
        let stage = process.stages.iter().find(|stage| stage.id == stage_id)
            .ok_or_else(|| Error::Other("current stage is absent from the pinned process definition".into()))?;
        if stage.track != crate::ProductProcessTrack::Discovery || stage.outputs.len() != 1 {
            return Err(Error::Conflict("the current Discovery visit must declare exactly one typed output".into()));
        }
        let output = stage.outputs[0].clone();
        let visit: Option<(i32, String, Option<String>)> = sqlx::query_as(
            "SELECT visit_number, state, source_ref FROM product_process_stage_visit
              WHERE execution_id = $1 AND stage_id = $2
              ORDER BY visit_number DESC, event_number DESC LIMIT 1",
        ).bind(execution_id).bind(&stage_id).fetch_optional(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to read current Git Discovery visit: {error}")))?;
        let Some((visit_number, visit_state, visit_source)) = visit else {
            return Err(Error::Conflict("Git Discovery has no durable current visit".into()));
        };
        if visit_state != "running" || visit_source.as_deref() != Some(source_sha.as_str()) {
            return Err(Error::Conflict("Git Discovery callback does not belong to the running pinned visit".into()));
        }
        let duplicate_visit_result: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM product_process_discovery_result WHERE execution_id = $1 AND stage_id = $2 AND visit_number = $3)",
        ).bind(execution_id).bind(&stage_id).bind(visit_number).fetch_one(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to check Discovery visit result: {error}")))?;
        if duplicate_visit_result {
            return Err(Error::Conflict("the current Git Discovery visit already has a result from another Run".into()));
        }
        let available_outputs: Vec<String> = sqlx::query_scalar(
            "SELECT output FROM product_process_discovery_result WHERE execution_id = $1",
        ).bind(execution_id).fetch_all(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to check completed Discovery outputs: {error}")))?;
        let transition = process.transitions.iter()
            .find(|transition| transition.from == stage_id && transition.kind == crate::ProductProcessTransitionKind::Forward && transition.condition == crate::ProductProcessCondition::Always);
        let next = transition
            .and_then(|transition| process.stages.iter().find(|candidate| candidate.id == transition.to))
            .filter(|candidate| candidate.inputs.iter().all(|input| input == &output || available_outputs.contains(input)))
            .ok_or_else(|| Error::Conflict("no forward stage is ready from the verified Discovery output".into()))?;
        let has_after_phases: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM product_process_phase_invocation
              WHERE execution_id = $1 AND stage_id = $2 AND visit_number = $3 AND phase = 'after')",
        ).bind(execution_id).bind(&stage_id).bind(visit_number).fetch_one(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to inspect Git Discovery after phases: {error}")))?;
        // evidence-gated-transitions 2.1: the result is the Run's work and is kept either way; a transition whose `requires` are not
        // closed only leaves the visit running, and the completion of this main phase decides the transition again.
        let requirements_met = match transition {
            Some(transition) if !has_after_phases => unmet_transition_requirements(&mut tx, self.ancestry.as_ref(), execution_repo, execution_change, transition).await?.is_empty(),
            _ => true,
        };

        let sources_json = serde_json::to_value(sources).map_err(|error| Error::Other(format!("failed to encode Git Discovery sources: {error}")))?;
        let result_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO product_process_discovery_result
                (id, execution_id, stage_id, output, outcome, summary, reason, intent_sha, spec_sha, sources, recorded_by, source_run_id, visit_number)
             VALUES ($1,$2,$3,$4,'unknown',$5,NULL,NULL,$6,$7,$8,$9,$10)",
        ).bind(result_id).bind(execution_id).bind(&stage_id).bind(&output).bind(summary).bind(&source_sha)
            .bind(&sources_json).bind(recorded_by).bind(run_id).bind(visit_number).execute(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to persist Git Discovery Run result: {error}")))?;
        if !has_after_phases && requirements_met {
            sqlx::query("SELECT record_product_process_stage_visit($1,$2,'succeeded','verified Explore Run result','explore_run',$3)")
                .bind(execution_id).bind(&stage_id).bind(run_id.to_string()).execute(&mut *tx).await
                .map_err(|error| Error::Other(format!("failed to complete Git Discovery visit: {error}")))?;
            if next.track == crate::ProductProcessTrack::Delivery && next.gate != crate::ProductProcessGate::None {
                let gate = serde_json::to_value(next.gate).ok().and_then(|value| value.as_str().map(str::to_owned)).unwrap_or_else(|| "human approval".into());
                sqlx::query("SELECT record_product_process_stage_visit($1,$2,'waiting',$3,'human_gate',$4)")
                    .bind(execution_id).bind(&next.id).bind(format!("waiting for required gate: {gate}"))
                    .bind(gate).execute(&mut *tx).await
                    .map_err(|error| Error::Other(format!("failed to record the next-stage human gate: {error}")))?;
            }
            sqlx::query("UPDATE product_process_execution SET current_stage_id = $2, revision = revision + 1 WHERE id = $1")
                .bind(execution_id).bind(&next.id).execute(&mut *tx).await
                .map_err(|error| Error::Other(format!("failed to advance Git Discovery stage projection: {error}")))?;
        }
        tx.commit().await.map_err(|error| Error::Other(format!("failed to commit Git Discovery Run result: {error}")))?;
        self.list_product_process_discovery_results(execution_id).await?
            .into_iter().find(|result| result.id == result_id)
            .ok_or_else(|| Error::Other("saved Git Discovery result disappeared".into()))
    }

    /// Queues after hooks for an approved human review. The review row and this
    /// dispatch are independently durable; duplicate outbox delivery returns the
    /// original pinned invocations without resolving the catalogue again.
    pub async fn queue_product_process_human_review_hooks(
        &self,
        execution_id: Uuid,
        review_id: Uuid,
        mr_id: Uuid,
    ) -> Result<bool> {
        let mut tx = self.db_pool.begin().await
            .map_err(|error| Error::Other(format!("failed to begin human review hook dispatch: {error}")))?;
        let execution: Option<(Uuid, String, String, String, serde_json::Value, String)> = sqlx::query_as(
            "SELECT repo_id, status, current_stage_id, definition_sha, definition, started_by
               FROM product_process_execution WHERE id = $1 FOR UPDATE",
        ).bind(execution_id).fetch_optional(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to lock execution for human review hooks: {error}")))?;
        let Some((repo_id, status, _current_stage_id, definition_sha, definition, started_by)) = execution else {
            return Err(Error::NotFound("product-process execution for human review not found".into()));
        };
        if status != "active" {
            tx.commit().await.map_err(|error| Error::Other(format!("failed to finish stale human review hook: {error}")))?;
            return Ok(false);
        }
        let review: Option<(Uuid, String, String)> = sqlx::query_as(
            "SELECT mr_id, state, author_kind FROM mr_review WHERE id = $1 FOR SHARE",
        ).bind(review_id).fetch_optional(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to verify durable human review: {error}")))?;
        if review != Some((mr_id, "approved".to_owned(), "human".to_owned())) {
            tx.commit().await.map_err(|error| Error::Other(format!("failed to finish obsolete human review event: {error}")))?;
            return Ok(false);
        }
        let process: ProductProcessDefinition = serde_json::from_value(definition.clone())
            .map_err(|error| Error::Other(format!("pinned product-process definition is invalid: {error}")))?;
        let stage = process.stages.iter().find(|stage| stage.id == "review" && stage.adapter == ProductProcessAdapter::Review)
            .ok_or_else(|| Error::Conflict("pinned process has no review stage".into()))?;
        if stage.after_skills.is_empty() {
            tx.commit().await.map_err(|error| Error::Other(format!("failed to finish review without after hooks: {error}")))?;
            return Ok(false);
        }
        let agent = stage.agent.as_ref().ok_or_else(|| Error::Conflict("review after hooks have no agent profile".into()))?;
        if agent.backend != ProductProcessExecutionBackend::KubernetesJob {
            return Err(Error::Conflict("review after hooks require the Kubernetes Job backend".into()));
        }
        let visit_number: Option<i32> = sqlx::query_scalar(
            "SELECT visit_number FROM product_process_stage_visit
              WHERE execution_id = $1 AND stage_id = 'review' AND source_kind = 'mr_review'
                AND source_ref = $2 AND state = 'waiting'
              ORDER BY visit_number DESC, event_number DESC LIMIT 1",
        ).bind(execution_id).bind(mr_id.to_string()).fetch_optional(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to find the waiting human review visit: {error}")))?;
        let Some(visit_number) = visit_number else {
            tx.commit().await.map_err(|error| Error::Other(format!("failed to finish review without a waiting visit: {error}")))?;
            return Ok(false);
        };
        let already_queued: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM product_process_phase_invocation
              WHERE execution_id = $1 AND stage_id = 'review' AND visit_number = $2 AND phase = 'main')",
        ).bind(execution_id).bind(visit_number).fetch_one(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to check human review hook idempotency: {error}")))?;
        if already_queued {
            tx.commit().await.map_err(|error| Error::Other(format!("failed to finish duplicate human review event: {error}")))?;
            return Ok(true);
        }

        let (organization_id, catalog) = if let Some(version) = agent.profile_version {
            metadata::agent_catalog::dispatch_catalog_for_profile_version(
                &self.db_pool, RepoId::new(repo_id), &agent.profile_id, version,
            ).await?
        } else {
            metadata::agent_catalog::current_dispatch_catalog(&self.db_pool, RepoId::new(repo_id)).await?
        };
        let profile_name = &agent.profile_id;
        let selection = metadata::agent_catalog::resolve_current_profile(
            &catalog, profile_name, agent.profile_version, RepoId::new(repo_id), organization_id,
        ).map_err(|error| Error::Conflict(format!("review hook profile {profile_name} is unavailable: {error:?}")))?;
        let profile_id = selection.profile.id.clone();
        let profile_version = i32::try_from(selection.profile.version)
            .map_err(|_| Error::Conflict("review hook profile version exceeds the database range".into()))?;
        let mut pins_by_order = Vec::with_capacity(stage.after_skills.len());
        for binding in &stage.after_skills {
            pins_by_order.push(pin_process_skillsets(
                &mut tx, organization_id, &process.slug, &stage.id, std::slice::from_ref(binding),
            ).await?);
        }
        sqlx::query(
            "INSERT INTO repository_change (id, repo_id, kind, status)
             VALUES (gen_random_uuid(), $1, 'operations', 'IN_PROGRESS')
             ON CONFLICT (repo_id) WHERE kind = 'operations' DO NOTHING",
        ).bind(repo_id).execute(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to ensure operations trace for review hooks: {error}")))?;
        let operations_change_id: Uuid = sqlx::query_scalar(
            "SELECT id FROM repository_change WHERE repo_id = $1 AND kind = 'operations'",
        ).bind(repo_id).fetch_one(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to read operations trace for review hooks: {error}")))?;
        let main_result = serde_json::json!({"review_id": review_id, "mr_id": mr_id, "state": "approved"});
        sqlx::query(
            "INSERT INTO product_process_phase_invocation
                (execution_id, stage_id, visit_number, phase, phase_order, status, resolved_skillsets,
                 input, result, reason, finished_at)
             VALUES ($1,'review',$2,'main',0,'succeeded','[]'::jsonb,$3,$4,
                     'durable human review decision',now())",
        ).bind(execution_id).bind(visit_number)
            .bind(serde_json::json!({"review_id": review_id, "mr_id": mr_id}))
            .bind(main_result).execute(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to record the human main phase: {error}")))?;

        let tags = vec!["explore".to_string(), format!("product-process-profile:{profile_id}@{profile_version}")];
        let mut previous_task = None;
        let mut first_task = None;
        let stage_id = &stage.id;
        for (index, (binding, pins)) in stage.after_skills.iter().zip(pins_by_order.iter()).enumerate() {
            let task_id = Uuid::new_v4();
            let phase_order = i32::try_from(index + 1).map_err(|_| Error::Other("too many review after hooks".into()))?;
            let task_status = if index == 0 { "open" } else { "blocked" };
            let blocked_reason = if index == 0 { None } else { Some("dependencies") };
            let skillset = &binding.skillset;
            let skillset_version = binding.version;
            let title = format!("After hook for product-process review: {stage_id}");
            let description = format!("Run pinned skill set {skillset}@{skillset_version} after approved review {review_id} for merge request {mr_id}.");
            sqlx::query(
                "INSERT INTO agent_task (id, repo_id, title, description, status, blocked_reason, priority,
                     author_subject, repository_change_id, product_process_execution_id, skill_tags)
                 VALUES ($1,$2,$3,$4,$5,$6,'normal',$7,$8,$9,$10)",
            ).bind(task_id).bind(repo_id).bind(&title).bind(description).bind(task_status).bind(blocked_reason)
                .bind(&started_by).bind(operations_change_id).bind(execution_id).bind(&tags)
                .execute(&mut *tx).await
                .map_err(|error| Error::Other(format!("failed to create human review hook task: {error}")))?;
            if let Some(blocking_task_id) = previous_task {
                sqlx::query("INSERT INTO agent_task_dependency (blocked_task_id, blocking_task_id, created_by) VALUES ($1,$2,$3)")
                    .bind(task_id).bind(blocking_task_id).bind(&started_by).execute(&mut *tx).await
                    .map_err(|error| Error::Other(format!("failed to order human review hooks: {error}")))?;
            }
            sqlx::query(
                "INSERT INTO product_process_phase_invocation
                    (execution_id, stage_id, visit_number, phase, phase_order, status, resolved_profile_id,
                     resolved_profile_version, resolved_skillsets, input, agent_task_id, reason)
                 VALUES ($1,'review',$2,'after',$3,'pending',$4,$5,$6,$7,$8,'queued behind the previous phase')",
            ).bind(execution_id).bind(visit_number).bind(phase_order).bind(&profile_id).bind(profile_version)
                .bind(pins).bind(serde_json::json!({
                    "definition_sha": definition_sha,
                    "review_id": review_id,
                    "mr_id": mr_id,
                    "skillset": binding.skillset,
                    "version": binding.version
                })).bind(task_id).execute(&mut *tx).await
                .map_err(|error| Error::Other(format!("failed to persist human review hook invocation: {error}")))?;
            first_task.get_or_insert(task_id);
            previous_task = Some(task_id);
        }
        if let Some(task_id) = first_task {
            sqlx::query(
                "INSERT INTO outbox (repo_id, topic, event_key, payload)
                 SELECT repo_id, 'task-status-changed', id::text,
                        jsonb_build_object('task_id', id::text, 'repo_id', repo_id::text, 'title', title,
                          'old_status', 'created', 'new_status', status, 'claimed_by', claimed_by,
                          'skill_tags', to_jsonb(skill_tags), 'occurred_at', updated_at::text, 'openspec', NULL)
                   FROM agent_task WHERE id = $1",
            ).bind(task_id).execute(&mut *tx).await
                .map_err(|error| Error::Other(format!("failed to enqueue human review hook task: {error}")))?;
        }
        tx.commit().await.map_err(|error| Error::Other(format!("failed to commit human review hook dispatch: {error}")))?;
        Ok(true)
    }

    /// Completes a process stage only after its durable after invocations
    /// have succeeded. Task status and phase status are synchronized by the
    /// product-process phase trigger in the same database transaction.
    pub async fn complete_product_process_phase_task(&self, task_id: Uuid) -> Result<bool> {
        let mut tx = self.db_pool.begin().await.map_err(|error| Error::Other(format!("failed to begin product-process phase completion: {error}")))?;
        let invocation: Option<(Uuid, String, i32, String, String)> = sqlx::query_as(
            "SELECT execution_id, stage_id, visit_number, phase, status
               FROM product_process_phase_invocation WHERE agent_task_id = $1 FOR UPDATE",
        ).bind(task_id).fetch_optional(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to read completed product-process phase: {error}")))?;
        let Some((execution_id, stage_id, visit_number, phase, phase_status)) = invocation else {
            tx.commit().await.map_err(|error| Error::Other(format!("failed to finish unrelated task completion: {error}")))?;
            return Ok(false);
        };
        if !matches!(phase.as_str(), "main" | "after") || phase_status != "succeeded" {
            tx.commit().await.map_err(|error| Error::Other(format!("failed to finish product-process phase checkpoint: {error}")))?;
            return Ok(true);
        }
        if phase == "main" {
            // evidence-gated-transitions 2.1: a main phase decides the transition only on a visit without after phases. Such a visit is
            // still current after its Explore result only when the transition's `requires` were not closed at publication.
            let has_after_phases: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM product_process_phase_invocation
                  WHERE execution_id = $1 AND stage_id = $2 AND visit_number = $3 AND phase = 'after')",
            ).bind(execution_id).bind(&stage_id).bind(visit_number).fetch_one(&mut *tx).await
                .map_err(|error| Error::Other(format!("failed to inspect after phases of a completed main phase: {error}")))?;
            if has_after_phases {
                tx.commit().await.map_err(|error| Error::Other(format!("failed to finish product-process phase checkpoint: {error}")))?;
                return Ok(true);
            }
        }
        let remaining_after: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM product_process_phase_invocation
              WHERE execution_id = $1 AND stage_id = $2 AND visit_number = $3
                AND phase = 'after' AND status <> 'succeeded')",
        ).bind(execution_id).bind(&stage_id).bind(visit_number).fetch_one(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to inspect remaining after phases: {error}")))?;
        if remaining_after {
            tx.commit().await.map_err(|error| Error::Other(format!("failed to persist after-phase checkpoint: {error}")))?;
            return Ok(true);
        }
        let execution: Option<(Uuid, Uuid, String, String, serde_json::Value)> = sqlx::query_as(
            "SELECT repo_id, repository_change_id, status, current_stage_id, definition FROM product_process_execution WHERE id = $1 FOR UPDATE",
        ).bind(execution_id).fetch_optional(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to lock product-process execution after hooks: {error}")))?;
        let Some((execution_repo, execution_change, status, current_stage_id, definition)) = execution else {
            return Err(Error::NotFound("product-process execution not found for completed phase".into()));
        };
        if status != "active" || current_stage_id != stage_id {
            tx.commit().await.map_err(|error| Error::Other(format!("failed to finish stale product-process hook: {error}")))?;
            return Ok(true);
        }
        let process: ProductProcessDefinition = serde_json::from_value(definition)
            .map_err(|error| Error::Other(format!("pinned product-process definition is invalid: {error}")))?;
        if phase == "after" && stage_id == "review" && process.stages.iter().any(|stage| stage.id == "review" && stage.adapter == ProductProcessAdapter::Review) {
            let review_input: Option<serde_json::Value> = sqlx::query_scalar(
                "SELECT input FROM product_process_phase_invocation
                  WHERE execution_id = $1 AND stage_id = 'review' AND visit_number = $2 AND phase = 'main'",
            ).bind(execution_id).bind(visit_number).fetch_optional(&mut *tx).await
                .map_err(|error| Error::Other(format!("failed to read durable human review phase: {error}")))?;
            let review_input = review_input.ok_or_else(|| Error::Conflict("review after phase has no durable human main phase".into()))?;
            let review_id = review_input.get("review_id").and_then(serde_json::Value::as_str)
                .and_then(|value| Uuid::parse_str(value).ok())
                .ok_or_else(|| Error::Conflict("human main phase has no review id".into()))?;
            let review_mr_id = review_input.get("mr_id").and_then(serde_json::Value::as_str)
                .and_then(|value| Uuid::parse_str(value).ok())
                .ok_or_else(|| Error::Conflict("human main phase has no merge request id".into()))?;
            let durable_decision: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM mr_review WHERE id = $1 AND mr_id = $2 AND state = 'approved' AND author_kind = 'human')",
            ).bind(review_id).bind(review_mr_id).fetch_one(&mut *tx).await
                .map_err(|error| Error::Other(format!("failed to verify completed human review: {error}")))?;
            if !durable_decision {
                return Err(Error::Conflict("review after phase requires a durable human approval".into()));
            }
            let transition = process.transitions.iter()
                .find(|transition| transition.from == "review"
                    && transition.kind == crate::ProductProcessTransitionKind::Forward
                    && transition.condition == crate::ProductProcessCondition::ReviewResolved);
            let next = transition
                .and_then(|transition| process.stages.iter().find(|candidate| candidate.id == transition.to))
                .ok_or_else(|| Error::Conflict("no forward stage is ready after the human review hooks".into()))?;
            if let Some(transition) = transition {
                let unmet = unmet_transition_requirements(&mut tx, self.ancestry.as_ref(), execution_repo, execution_change, transition).await?;
                if !unmet.is_empty() {
                    return Err(transition_requirements_refusal(transition, &unmet));
                }
            }
            sqlx::query("SELECT record_product_process_stage_visit($1,'review','succeeded','human review and after phases completed','product_process_phase',$2)")
                .bind(execution_id).bind(task_id.to_string()).execute(&mut *tx).await
                .map_err(|error| Error::Other(format!("failed to complete review after hooks: {error}")))?;
            if next.gate != crate::ProductProcessGate::None {
                let gate = serde_json::to_value(next.gate).ok().and_then(|value| value.as_str().map(str::to_owned))
                    .unwrap_or_else(|| "human gate".into());
                sqlx::query("SELECT record_product_process_stage_visit($1,$2,'waiting',$3,'human_gate',$4)")
                    .bind(execution_id).bind(&next.id).bind(format!("waiting for required gate: {gate}")).bind(gate)
                    .execute(&mut *tx).await
                    .map_err(|error| Error::Other(format!("failed to record the post-review human gate: {error}")))?;
            }
            sqlx::query("UPDATE product_process_execution SET current_stage_id = $2, revision = revision + 1 WHERE id = $1")
                .bind(execution_id).bind(&next.id).execute(&mut *tx).await
                .map_err(|error| Error::Other(format!("failed to advance after human review hooks: {error}")))?;
            tx.commit().await.map_err(|error| Error::Other(format!("failed to commit human review phase completion: {error}")))?;
            return Ok(true);
        }
        let result: Option<String> = sqlx::query_scalar(
            "SELECT output FROM product_process_discovery_result
              WHERE execution_id = $1 AND stage_id = $2 AND visit_number = $3",
        ).bind(execution_id).bind(&stage_id).bind(visit_number).fetch_optional(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to read Discovery result after hooks: {error}")))?;
        let Some(output) = result else {
            if phase == "main" {
                // A main phase that published nothing decides nothing, as before this change.
                tx.commit().await.map_err(|error| Error::Other(format!("failed to finish product-process phase checkpoint: {error}")))?;
                return Ok(true);
            }
            return Err(Error::Conflict("after phase completed without a durable Discovery result".into()));
        };
        let available_outputs: Vec<String> = sqlx::query_scalar(
            "SELECT output FROM product_process_discovery_result WHERE execution_id = $1",
        ).bind(execution_id).fetch_all(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to inspect Discovery outputs after hooks: {error}")))?;
        let transition = process.transitions.iter()
            .find(|transition| transition.from == stage_id && transition.kind == crate::ProductProcessTransitionKind::Forward && transition.condition == crate::ProductProcessCondition::Always);
        let next = transition
            .and_then(|transition| process.stages.iter().find(|candidate| candidate.id == transition.to))
            .filter(|candidate| candidate.inputs.iter().all(|input| input == &output || available_outputs.contains(input)))
            .ok_or_else(|| Error::Conflict("no forward stage is ready from the verified Discovery output".into()))?;
        if let Some(transition) = transition {
            let unmet = unmet_transition_requirements(&mut tx, self.ancestry.as_ref(), execution_repo, execution_change, transition).await?;
            if !unmet.is_empty() {
                return Err(transition_requirements_refusal(transition, &unmet));
            }
        }
        sqlx::query("SELECT record_product_process_stage_visit($1,$2,'succeeded','after phases completed','product_process_phase',$3)")
            .bind(execution_id).bind(&stage_id).bind(task_id.to_string()).execute(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to complete Discovery visit after hooks: {error}")))?;
        if next.track == ProductProcessTrack::Delivery && next.gate != crate::ProductProcessGate::None {
            let gate = serde_json::to_value(next.gate).ok().and_then(|value| value.as_str().map(str::to_owned)).unwrap_or_else(|| "human approval".into());
            sqlx::query("SELECT record_product_process_stage_visit($1,$2,'waiting',$3,'human_gate',$4)")
                .bind(execution_id).bind(&next.id).bind(format!("waiting for required gate: {gate}"))
                .bind(gate).execute(&mut *tx).await
                .map_err(|error| Error::Other(format!("failed to record the next-stage human gate: {error}")))?;
        }
        sqlx::query("UPDATE product_process_execution SET current_stage_id = $2, revision = revision + 1 WHERE id = $1")
            .bind(execution_id).bind(&next.id).execute(&mut *tx).await
            .map_err(|error| Error::Other(format!("failed to advance Discovery after hooks: {error}")))?;
        tx.commit().await.map_err(|error| Error::Other(format!("failed to commit Discovery phase completion: {error}")))?;
        Ok(true)
    }

    /// `evidence-gated-transitions`: decides again the transitions that wait for `requires` after a statement about `sha` was recorded.
    /// The candidates are the active executions whose change links `sha` and whose current stage has a forward transition with
    /// `requires`; each is decided by the same reconciliation a repeated `complete_task` runs, on the last finished phase task of the
    /// current stage. A transition whose requirements are still open stays as it is. Returns how many executions advanced.
    pub async fn reevaluate_product_process_transitions_for_commit(&self, repo_id: RepoId, sha: &str) -> Result<usize> {
        let candidates: Vec<(Uuid, String, serde_json::Value)> = sqlx::query_as(
            "SELECT execution.id, execution.current_stage_id, execution.definition FROM product_process_execution execution
              WHERE execution.repo_id = $1 AND execution.status = 'active'
                AND EXISTS (SELECT 1 FROM agent_provenance provenance
                             WHERE provenance.repo_id = execution.repo_id AND provenance.repository_change_id = execution.repository_change_id
                               AND provenance.commit_sha = $2)",
        ).bind(repo_id.as_uuid()).bind(sha).fetch_all(&self.db_pool).await
            .map_err(|error| Error::Other(format!("failed to find executions waiting for evidence on a commit: {error}")))?;
        let mut advanced = 0;
        for (execution_id, stage_id, definition) in candidates {
            let process: ProductProcessDefinition = serde_json::from_value(definition)
                .map_err(|error| Error::Other(format!("pinned product-process definition is invalid: {error}")))?;
            let waits = process.transitions.iter().any(|transition| transition.from == stage_id
                && transition.kind == crate::ProductProcessTransitionKind::Forward && !transition.requires.is_empty());
            if !waits {
                continue;
            }
            let last_task: Option<Uuid> = sqlx::query_scalar(
                "SELECT agent_task_id FROM product_process_phase_invocation
                  WHERE execution_id = $1 AND stage_id = $2 AND agent_task_id IS NOT NULL
                    AND status = 'succeeded' AND phase IN ('main', 'after')
                  ORDER BY visit_number DESC, phase_order DESC, attempt_number DESC LIMIT 1",
            ).bind(execution_id).bind(&stage_id).fetch_optional(&self.db_pool).await
                .map_err(|error| Error::Other(format!("failed to find the finished phase of a waiting stage: {error}")))?;
            let Some(task_id) = last_task else { continue };
            match self.complete_product_process_phase_task(task_id).await {
                Ok(_) => {}
                // The transition still waits; the refusal names what for, and the next statement decides again.
                Err(Error::Conflict(_)) => continue,
                Err(error) => return Err(error),
            }
            let current: String = sqlx::query_scalar("SELECT current_stage_id FROM product_process_execution WHERE id = $1")
                .bind(execution_id).fetch_one(&self.db_pool).await
                .map_err(|error| Error::Other(format!("failed to read the decided product-process stage: {error}")))?;
            if current != stage_id {
                advanced += 1;
            }
        }
        Ok(advanced)
    }

    /// Reconciles the current product-process projection from one Git tree.
    pub async fn replace_process_definitions(&self, repo_id: RepoId, source_sha: &str, processes: &[ParsedProductProcess]) -> Result<()> {
        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(format!("failed to start process projection transaction: {e}")))?;
        let slugs: Vec<String> = processes.iter().map(|process| process.definition.slug.clone()).collect();
        sqlx::query("DELETE FROM spec_process_definition WHERE repo_id = $1 AND NOT (slug = ANY($2::text[]))")
            .bind(repo_id.as_uuid())
            .bind(&slugs)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to remove deleted product-process definitions: {e}")))?;

        for process in processes {
            let document = serde_json::to_value(&process.definition).map_err(|e| Error::Other(format!("failed to encode product-process {:?}: {e}", process.definition.slug)))?;
            sqlx::query(
                "INSERT INTO spec_process_definition (repo_id, slug, schema_version, source_sha, content_sha, document) \
                 VALUES ($1, $2, $3, $4, $5, $6) \
                 ON CONFLICT (repo_id, slug) DO UPDATE SET schema_version = EXCLUDED.schema_version, \
                   source_sha = EXCLUDED.source_sha, content_sha = EXCLUDED.content_sha, document = EXCLUDED.document, imported_at = now()",
            )
            .bind(repo_id.as_uuid())
            .bind(&process.definition.slug)
            .bind(i32::from(process.definition.schema_version))
            .bind(source_sha)
            .bind(&process.content_sha)
            .bind(document)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to project product-process {:?}: {e}", process.definition.slug)))?;
        }

        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit product-process projection: {e}")))
    }

    /// Records that importing `source_sha` for `repo_id` failed to parse,
    /// leaving whatever the previous good projection was (if any)
    /// completely untouched — the DoD this task exists for: a broken spec
    /// push on a real System is recorded, never a blocked push, never a
    /// wiped projection. Upserts `spec_source` even on a repo's
    /// first-ever import: the row's mere existence with `parse_error` set
    /// is what distinguishes "declared, currently broken" from "never
    /// declared anything" (no row at all).
    ///
    /// Deliberately touches only `spec_source`. `last_good_sha` is never
    /// in the `SET` clause below, so `ON CONFLICT` leaves it exactly as
    /// it was; `spec_capability`/`spec_requirement`/`spec_scenario`/
    /// `spec_finding` are not referenced at all, so the last good
    /// projection's rows survive byte-for-byte.
    pub async fn record_import_error(&self, repo_id: RepoId, system_id: Option<Uuid>, scope: SpecScope, source_sha: &str, error: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO spec_source (repo_id, system_id, scope, source_sha, parse_error, imported_at) \
             VALUES ($1, $2, $3, $4, $5, now()) \
             ON CONFLICT (repo_id) DO UPDATE SET \
                 system_id = EXCLUDED.system_id, scope = EXCLUDED.scope, \
                 source_sha = EXCLUDED.source_sha, parse_error = EXCLUDED.parse_error, imported_at = now()",
        )
        .bind(repo_id.as_uuid())
        .bind(system_id)
        .bind(scope.as_db_str())
        .bind(source_sha)
        .bind(error)
        .execute(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to record a spec import error: {e}")))?;
        Ok(())
    }

    /// Replaces the entire projection for `repo_id` with `capabilities`,
    /// parsed from `source_sha` — delete-then-insert in one transaction,
    /// `ArchitectureStore::replace_model`'s own discipline, keyed by
    /// `repo_id` alone: there is exactly one current projection per repo,
    /// not one row per historical commit. Source order is preserved via
    /// the `position` columns on all three levels — Postgres gives no
    /// ordering guarantee across a delete+insert cycle, and the order
    /// requirements/scenarios appear in the file is meaningful to a human
    /// or agent reading them back.
    pub async fn replace_specs(&self, repo_id: RepoId, system_id: Option<Uuid>, scope: SpecScope, source_sha: &str, capabilities: &[Capability]) -> Result<()> {
        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(format!("failed to start transaction: {e}")))?;

        sqlx::query(
            "INSERT INTO spec_source (repo_id, system_id, scope, source_sha, last_good_sha, parse_error, imported_at) \
             VALUES ($1, $2, $3, $4, $4, NULL, now()) \
             ON CONFLICT (repo_id) DO UPDATE SET \
                 system_id = EXCLUDED.system_id, scope = EXCLUDED.scope, source_sha = EXCLUDED.source_sha, \
                 last_good_sha = EXCLUDED.last_good_sha, parse_error = NULL, imported_at = now()",
        )
        .bind(repo_id.as_uuid())
        .bind(system_id)
        .bind(scope.as_db_str())
        .bind(source_sha)
        .execute(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to upsert spec_source: {e}")))?;

        // Pure projection: wholesale delete-then-insert, no reconciliation
        // needed (contrast the planned `repository_change`, D19).
        // `spec_capability`'s `ON DELETE CASCADE` chain takes
        // `spec_requirement`/`spec_scenario` with it.
        sqlx::query("DELETE FROM spec_capability WHERE repo_id = $1").bind(repo_id.as_uuid()).execute(&mut *tx).await.map_err(|e| {
            Error::Other(format!("failed to clear the previous capabilities: {e}"))
        })?;
        sqlx::query("DELETE FROM spec_finding WHERE repo_id = $1").bind(repo_id.as_uuid()).execute(&mut *tx).await.map_err(|e| {
            Error::Other(format!("failed to clear the previous findings: {e}"))
        })?;

        for (cap_position, capability) in capabilities.iter().enumerate() {
            let capability_id = Uuid::new_v4();
            sqlx::query("INSERT INTO spec_capability (id, repo_id, capability_key, title, purpose, position) VALUES ($1, $2, $3, $4, $5, $6)")
                .bind(capability_id)
                .bind(repo_id.as_uuid())
                .bind(&capability.id)
                .bind(&capability.title)
                .bind(&capability.purpose)
                .bind(cap_position as i32)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to insert capability {}: {e}", capability.id)))?;

            for (req_position, requirement) in capability.requirements.iter().enumerate() {
                let requirement_id = Uuid::new_v4();
                sqlx::query(
                    "INSERT INTO spec_requirement (id, capability_id, repo_id, requirement_key, is_stable, name, text, position) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                )
                .bind(requirement_id)
                .bind(capability_id)
                .bind(repo_id.as_uuid())
                .bind(requirement.id.as_str())
                .bind(requirement.id.is_stable())
                .bind(&requirement.name)
                .bind(&requirement.text)
                .bind(req_position as i32)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to insert requirement {}: {e}", requirement.id.as_str())))?;

                for (scenario_position, scenario) in requirement.scenarios.iter().enumerate() {
                    sqlx::query("INSERT INTO spec_scenario (id, requirement_id, name, text, scenario_id, position) VALUES ($1, $2, $3, $4, $5, $6)")
                        .bind(Uuid::new_v4())
                        .bind(requirement_id)
                        .bind(&scenario.name)
                        .bind(&scenario.text)
                        .bind(&scenario.id)
                        .bind(scenario_position as i32)
                        .execute(&mut *tx)
                        .await
                        .map_err(|e| Error::Other(format!("failed to insert scenario {}: {e}", scenario.name)))?;
                    // CAG REQ-CAG-003: record the provisional→allocated continuity so a historical provisional id resolves
                    // to the stable token it was later given.
                    let provisional = crate::scenario_identity::provisional_scenario_id(requirement.id.as_str(), &scenario.name);
                    if !scenario.id.is_empty() && scenario.id != provisional {
                        let existing: Option<String> = sqlx::query_scalar("SELECT allocated FROM spec_scenario_allocation WHERE repo_id = $1 AND provisional = $2")
                            .bind(repo_id.as_uuid())
                            .bind(&provisional)
                            .fetch_optional(&mut *tx)
                            .await
                            .map_err(|e| Error::Other(format!("failed to read scenario allocation {}: {e}", scenario.name)))?;
                        match existing {
                            Some(allocated) if allocated == scenario.id => {}
                            Some(allocated) => {
                                return Err(Error::Other(format!(
                                    "ambiguous scenario re-allocation: provisional {provisional:?} was allocated {allocated:?} and cannot silently become {:?}",
                                    scenario.id
                                )));
                            }
                            None => {
                                sqlx::query("INSERT INTO spec_scenario_allocation (repo_id, provisional, allocated) VALUES ($1, $2, $3)")
                                    .bind(repo_id.as_uuid())
                                    .bind(&provisional)
                                    .bind(&scenario.id)
                                    .execute(&mut *tx)
                                    .await
                                    .map_err(|e| Error::Other(format!("failed to record scenario allocation {}: {e}", scenario.name)))?;
                            }
                        }
                    }
                }
            }

            for finding in &capability.findings {
                sqlx::query("INSERT INTO spec_finding (id, repo_id, kind, requirement_name, detail) VALUES ($1, $2, $3, $4, $5)")
                    .bind(Uuid::new_v4())
                    .bind(repo_id.as_uuid())
                    .bind(finding.kind.as_db_str())
                    .bind(&finding.requirement)
                    .bind(&finding.detail)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| Error::Other(format!("failed to insert a finding for {}: {e}", capability.id)))?;
            }
        }

        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit the spec import: {e}")))?;
        Ok(())
    }

    /// Allocates `count` consecutive, previously-unused requirement ids
    /// of the shape `REQ-<prefix>-<NNN>` (zero-padded to at least 3
    /// digits, growing naturally past 999) for `system_id`, task 9a-6
    /// (**D5**: a requirement id is claimed once across a whole System).
    /// `prefix`/`count` are assumed already validated by the caller (the
    /// REST handler) — this only allocates.
    ///
    /// **Why a dedicated counter, not `SELECT MAX(...)` over
    /// `spec_requirement`:** that table only holds ids that have already
    /// been *pushed*. Two agents drafting a change concurrently would
    /// both read the same `MAX` and both pick the same next id, and
    /// neither would be wrong *at read time* — by the time either push
    /// lands it's too late. `spec_requirement_id_allocation` (`0066`) is
    /// a reservation that exists before the file that will carry the id
    /// does.
    ///
    /// **Concurrency-safe by construction, not by locking:** the whole
    /// allocation (seed included) is a single `INSERT ... ON CONFLICT
    /// (system_id, prefix) DO UPDATE SET next_number = next_number +
    /// $count RETURNING next_number`. Two concurrent callers targeting
    /// the same `(system_id, prefix)` serialize on that row's own unique
    /// index — whichever `INSERT` loses the race sees the winner's
    /// already-committed `next_number` in its own `DO UPDATE`, never a
    /// value either caller read itself. There is no `SELECT` immediately
    /// before the write, and no advisory lock.
    ///
    /// **Seeding on first use:** the very first allocation for a
    /// `(system_id, prefix)` pair must start above any id that already
    /// exists in the System's *projection* — a real System may carry
    /// hand-written ids that were never allocated through this table at
    /// all, and colliding with one on the first call would itself be a
    /// D5 violation. The seed (`MAX` of the numeric tail over
    /// `spec_requirement` joined to `spec_source` by `system_id`,
    /// matching `requirement_key`s of exactly this prefix, or `0` if
    /// none match) is computed and used in the same transaction as the
    /// upsert, so a concurrent first call can't seed from a stale read.
    /// It only ever supplies the value for a genuinely fresh `INSERT`
    /// (the `DO UPDATE` branch ignores it entirely and adds to the row
    /// that's actually there), so a losing racer's own seed computation
    /// being stale is harmless — only the winner's seed is ever stored.
    ///
    /// **A returned id is a reservation, not a fact** — it may never
    /// appear in any file (an agent abandons a draft after allocating).
    /// Gaps in the sequence are expected and are not an error. Ids are
    /// never reclaimed or compacted: D4 makes them immutable once
    /// written, and reuse would silently re-point history onto a
    /// different requirement.
    pub async fn allocate_requirement_ids(&self, system_id: Uuid, prefix: &str, count: i64) -> Result<Vec<String>> {
        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(format!("failed to start transaction: {e}")))?;
        // Numbers at or below `floor` are known taken: 0 at first, then the
        // highest key the projection was seen to occupy (see the loop below).
        let mut floor: i64 = 0;

        // Seed: one past the highest numeric tail already present in this
        // System's projection for this exact prefix, or 0 (so the first
        // allocated id is 1) if none match. `regexp_match` returns NULL
        // (excluded by MAX) for a `requirement_key` that doesn't match --
        // `prefix` is already validated to contain only `[A-Z0-9]`, so no
        // regex metacharacter can sneak in through the concatenation.
        let seed: Option<i64> = sqlx::query_scalar(
            "SELECT MAX((regexp_match(r.requirement_key, '^REQ-' || $2 || '-([0-9]+)$'))[1]::BIGINT) \
             FROM spec_requirement r JOIN spec_source s ON s.repo_id = r.repo_id \
             WHERE s.system_id = $1",
        )
        .bind(system_id)
        .bind(prefix)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to compute the allocation seed: {e}")))?;
        let seed = seed.unwrap_or(0);

        // The single atomic statement (this method's own doc): the
        // `VALUES` seed is only ever used by whichever caller's `INSERT`
        // actually wins the race for this `(system_id, prefix)`; every
        // other concurrent caller takes the `DO UPDATE` branch and adds
        // `count` to the row that's actually committed.
        //
        // The seed can only help the very first call: once the counter
        // row exists, the `DO UPDATE` branch ignores it, and ids that
        // reach the projection by another path (an accepted-but-not-yet-
        // consolidated change, a hand-written id) would come back as
        // "new" allocations. So every batch is checked against the
        // projection's occupied keys and the counter is advanced past
        // any collision until the whole range is free. Occupancy is read from
        // both the consolidated projection (spec_requirement) and declared
        // change deltas (spec_change_delta), so an accepted-but-not-yet-
        // consolidated id is skipped too; an id burned on an abandoned draft
        // stays reserved -- gaps are expected and never reclaimed.
        loop {
            let next_number: i64 = sqlx::query_scalar(
                "INSERT INTO spec_requirement_id_allocation (system_id, prefix, next_number) \
                 VALUES ($1, $2, $3) \
                 ON CONFLICT (system_id, prefix) DO UPDATE \
                     SET next_number = spec_requirement_id_allocation.next_number + $4 \
                 RETURNING next_number",
            )
            .bind(system_id)
            .bind(prefix)
            .bind(seed + count)
            .bind(count)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to allocate requirement ids: {e}")))?;

            // Highest key the projection OR an accepted/declared change delta
            // occupies above the current floor: any number in
            // (floor, next_number] that is taken pushes the floor up. The
            // delta half is what keeps ids of accepted-but-not-yet-
            // consolidated changes unique (the observed REQ-CAG failure).
            let occupied_max: Option<i64> = sqlx::query_scalar(
                "SELECT MAX(tail) FROM ( \
                   SELECT (regexp_match(r.requirement_key, '^REQ-' || $2 || '-([0-9]+)$'))[1]::BIGINT AS tail \
                   FROM spec_requirement r JOIN spec_source s ON s.repo_id = r.repo_id \
                   WHERE s.system_id = $1 \
                 UNION ALL \
                   SELECT (regexp_match(d.requirement_key, '^REQ-' || $2 || '-([0-9]+)$'))[1]::BIGINT \
                   FROM spec_change_delta d JOIN spec_change c ON c.id = d.spec_change_id \
                   WHERE c.system_id = $1 \
                 ) t \
                 WHERE tail > $3 AND tail <= $4",
            )
            .bind(system_id)
            .bind(prefix)
            .bind(floor)
            .bind(next_number)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to check occupied requirement ids: {e}")))?;
            if let Some(m) = occupied_max {
                floor = m;
            }
            if next_number - floor >= count {
                // Free window of `count` numbers inside (floor, next_number]:
                // sit as high as the counter window allows so sequential calls
                // keep climbing the counter instead of reusing the floor gap.
                let start = std::cmp::max(next_number - count, floor);
                tx.commit().await.map_err(|e| Error::Other(format!("failed to commit the id allocation: {e}")))?;
                return Ok((1..=count).map(|i| format!("REQ-{prefix}-{:03}", start + i)).collect());
            }
        }
    }

    /// REQ-SDEL-002: the accepted text the System currently holds for these requirement ids,
    /// rendered exactly the way a delta's own text is (body plus its scenarios), so
    /// "this MODIFIED delta repeats the requirement" is a comparison of like with like. An id the
    /// System holds no accepted text for is simply absent.
    pub async fn accepted_requirement_texts(&self, system_id: Uuid, ids: &[String]) -> Result<HashMap<String, String>> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let bodies: Vec<(String, String)> = sqlx::query_as(
            "SELECT r.requirement_key, r.text FROM spec_requirement r JOIN spec_source s ON s.repo_id = r.repo_id \
             WHERE s.system_id = $1 AND r.requirement_key = ANY($2)",
        )
        .bind(system_id)
        .bind(ids)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read accepted requirement text: {e}")))?;
        if bodies.is_empty() {
            return Ok(HashMap::new());
        }
        let scenario_rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT r.requirement_key, s.name, s.text FROM spec_scenario s \
             JOIN spec_requirement r ON r.id = s.requirement_id JOIN spec_source src ON src.repo_id = r.repo_id \
             WHERE src.system_id = $1 AND r.requirement_key = ANY($2) ORDER BY r.requirement_key, s.position",
        )
        .bind(system_id)
        .bind(ids)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read accepted scenario text: {e}")))?;
        let mut scenarios: HashMap<String, Vec<Scenario>> = HashMap::new();
        for (requirement_key, name, text) in scenario_rows {
            scenarios.entry(requirement_key).or_default().push(Scenario { name, text, id: String::new() });
        }
        Ok(bodies
            .into_iter()
            .map(|(requirement_key, text)| {
                let requirement = Requirement {
                    id: RequirementId::Stable(requirement_key.clone()),
                    name: String::new(),
                    text,
                    scenarios: scenarios.remove(&requirement_key).unwrap_or_default(),
                };
                (requirement_key, crate::change::render_delta_text(&requirement))
            })
            .collect())
    }

    /// Whether the platform stands behind this requirement id for this System: it was
    /// handed out by [`Self::allocate_requirement_ids`] (its number is at most the
    /// prefix's counter) or it is already in the System's projection. The proposal
    /// check (`agent-authored-proposal`, REQ-AAP-002) uses it to refuse an id a model
    /// made up.
    pub async fn requirement_id_issued(&self, system_id: Uuid, id: &str) -> Result<bool> {
        static FLAT_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^REQ-([A-Z][A-Z0-9]*)-([0-9]+)$").expect("static regex"));
        let in_projection: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM spec_requirement r JOIN spec_source s ON s.repo_id = r.repo_id \
             WHERE s.system_id = $1 AND r.requirement_key = $2)",
        )
        .bind(system_id)
        .bind(id)
        .fetch_one(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to look up requirement id {id:?}: {e}")))?;
        if in_projection {
            return Ok(true);
        }
        // The counter stores the highest number handed out (see `allocate_requirement_ids`).
        let Some(caps) = FLAT_ID.captures(id) else { return Ok(false) };
        let Ok(number) = caps[2].parse::<i64>() else { return Ok(false) };
        let counter: Option<i64> = sqlx::query_scalar("SELECT next_number FROM spec_requirement_id_allocation WHERE system_id = $1 AND prefix = $2")
            .bind(system_id)
            .bind(&caps[1])
            .fetch_optional(&self.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to read the allocation counter for {id:?}: {e}")))?;
        Ok(counter.is_some_and(|highest| number >= 1 && number <= highest))
    }

    /// Reads back the stored projection for `repo_id`, or `None` if this
    /// repo has never declared a spec tree at all. Returns `Some` even
    /// when `parse_error` is set: a first-ever import that failed to
    /// parse still has a real row, `capabilities`/`findings` just come
    /// back empty in that case, reflecting the schema honestly rather
    /// than hiding the distinction one layer down (`ArchitectureStore::
    /// get_model`'s own precedent).
    /// The projection that answers for `repo_id` — its own when it has one,
    /// otherwise its System's specification repository (task 1.6 of
    /// `openspec/changes/cross-repo-change-set`, **REQ-AGENT-SDD-021**).
    ///
    /// An agent working in an implementation repository must be able to
    /// reach its System's requirements without knowing where they are
    /// stored. Resolution order, and why each step is what it is:
    ///
    /// 1. **The repository's own projection wins.** A repository that
    ///    declares its own `openspec/specs/` is making a statement, and
    ///    answering with the System's specification instead would silently
    ///    override it.
    /// 2. Otherwise the repository's System — the one it implements — has
    ///    its `role = 'SPEC'` repository answer for it.
    /// 3. A repository in **no** System keeps returning `None`. A
    ///    System-level answer is never invented where there is no System.
    ///
    /// A repository implementing **several** Systems (**D12**: a shared
    /// library wired into many) is a real ambiguity and is refused rather
    /// than guessed — those Systems have different specifications, and
    /// picking one silently is precisely the arbitrariness this codebase
    /// removes wherever it finds it.
    ///
    /// Lives here rather than in either caller because `apps/server`'s REST
    /// routes and `crates/agentgw`'s MCP tools must resolve identically: a
    /// second copy is how one of them quietly starts answering a different
    /// question.
    pub async fn resolve_specs_for(&self, repo_id: RepoId) -> Result<Option<StoredSpecs>> {
        // REQ-AGENT-SDD-021: a System has exactly one specification, and it
        // lives in the System's `role = 'SPEC'` repository. A repository that
        // implements the System reads that projection even when its own
        // `openspec/specs/` tree still exists -- the local tree is a leftover,
        // not a second authority. The previous order ("own projection first")
        // is exactly how five implementation repositories ended up showing
        // their own specs and telling the person "not attached to a System".
        //
        // A `SPEC` member answers from its own projection: it *is* the
        // authority. A repository outside every System keeps its own tree.
        let own = self.get_specs(repo_id).await?;
        let owns_a_system_spec: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM system_repository WHERE repo_id = $1 AND role = 'SPEC')",
        )
        .bind(repo_id.as_uuid())
        .fetch_one(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to check whether this repository holds a System's specification: {e}")))?;
        if owns_a_system_spec {
            return Ok(own);
        }

        let systems: Vec<Uuid> = sqlx::query_scalar("SELECT system_id FROM system_repository WHERE repo_id = $1 AND role <> 'SPEC' ORDER BY system_id")
            .bind(repo_id.as_uuid())
            .fetch_all(&self.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to resolve this repository's Systems: {e}")))?;
        let system_id = match systems.as_slice() {
            [] => return Ok(own),
            [only] => *only,
            several => {
                return Err(Error::Conflict(format!(
                    "repository {repo_id} implements {} Systems ({}), which have different specifications -- name the System you mean instead of having one guessed",
                    several.len(),
                    several.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(", ")
                )))
            }
        };

        let spec_repo: Option<Uuid> = sqlx::query_scalar(
            "SELECT repo_id FROM system_repository WHERE system_id = $1 AND role = 'SPEC' ORDER BY created_at ASC LIMIT 1",
        )
        .bind(system_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to resolve the System's specification repository: {e}")))?;
        let system_specs = match spec_repo {
            Some(spec_repo_id) => self.get_specs(RepoId::new(spec_repo_id)).await?,
            None => None,
        };
        match system_specs {
            Some(mut specs) => {
                specs.resolution = SpecResolution::System { system_id };
                specs.requested_repo_has_own_projection = own.is_some();
                Ok(Some(specs))
            }
            // The System is declared but has no projection yet (the SPEC
            // repository was added but never pushed, or has not been imported
            // since). Showing the local tree beats showing nothing, but the
            // caller must say that it is a fallback (`resolution`).
            None => Ok(own.map(|mut specs| {
                specs.resolution = SpecResolution::OwnFallback { system_id };
                specs
            })),
        }
    }

    pub async fn get_specs(&self, repo_id: RepoId) -> Result<Option<StoredSpecs>> {
        let Some((system_id, scope, source_sha, last_good_sha, parse_error)) = sqlx::query_as::<_, (Option<Uuid>, String, String, Option<String>, Option<String>)>(
            "SELECT system_id, scope, source_sha, last_good_sha, parse_error FROM spec_source WHERE repo_id = $1",
        )
        .bind(repo_id.as_uuid())
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read spec_source: {e}")))?
        else {
            return Ok(None);
        };

        let capability_rows: Vec<CapabilityRow> = sqlx::query_as(
            "SELECT id, capability_key, title, purpose, position FROM spec_capability WHERE repo_id = $1 ORDER BY position",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read spec_capability: {e}")))?;

        let requirement_rows: Vec<RequirementRow> = sqlx::query_as(
            "SELECT r.id, r.capability_id, r.requirement_key, r.is_stable, r.name, r.text, r.position \
             FROM spec_requirement r JOIN spec_capability c ON c.id = r.capability_id \
             WHERE c.repo_id = $1 ORDER BY r.capability_id, r.position",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read spec_requirement: {e}")))?;

        let scenario_rows: Vec<ScenarioRow> = sqlx::query_as(
            "SELECT s.requirement_id, s.name, s.text, s.scenario_id, r.requirement_key, s.position \
             FROM spec_scenario s JOIN spec_requirement r ON r.id = s.requirement_id \
             JOIN spec_capability c ON c.id = r.capability_id \
             WHERE c.repo_id = $1 ORDER BY s.requirement_id, s.position",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read spec_scenario: {e}")))?;

        let allocation_rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT provisional, allocated FROM spec_scenario_allocation WHERE repo_id = $1",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read spec_scenario_allocation: {e}")))?;
        let allocation = crate::scenario_identity::ScenarioAllocation::from_pairs(allocation_rows);

        let mut scenarios_by_requirement: HashMap<Uuid, Vec<Scenario>> = HashMap::new();
        for (requirement_id, name, text, stored_id, requirement_key, _position) in scenario_rows {
            // CAG REQ-CAG-003: an allocated token is persisted; an empty value (a historical row, or a provisional one)
            // is resolved to the deterministic provisional id. Then the recorded allocation maps a provisional id to the
            // stable token it was later given — the continuity contract in one place.
            let declared = if stored_id.is_empty() {
                crate::scenario_identity::scenario_id(&requirement_key, &name, &text)
            } else {
                stored_id
            };
            let id = allocation.resolve(&declared);
            scenarios_by_requirement.entry(requirement_id).or_default().push(Scenario { name, text, id });
        }

        let mut requirements_by_capability: HashMap<Uuid, Vec<Requirement>> = HashMap::new();
        for (id, capability_id, requirement_key, is_stable, name, text, _position) in requirement_rows {
            let req_id = if is_stable { RequirementId::Stable(requirement_key) } else { RequirementId::Provisional(requirement_key) };
            requirements_by_capability.entry(capability_id).or_default().push(Requirement {
                id: req_id,
                name,
                text,
                scenarios: scenarios_by_requirement.remove(&id).unwrap_or_default(),
            });
        }

        let capabilities = capability_rows
            .into_iter()
            .map(|(id, capability_key, title, purpose, _position)| Capability {
                id: capability_key,
                title,
                purpose,
                requirements: requirements_by_capability.remove(&id).unwrap_or_default(),
                findings: Vec::new(),
            })
            .collect();

        let findings = sqlx::query_as::<_, (String, Option<String>, String)>(
            "SELECT kind, requirement_name, detail FROM spec_finding WHERE repo_id = $1 ORDER BY kind, requirement_name, detail",
        )
        .bind(repo_id.as_uuid())
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read spec_finding: {e}")))?
        .into_iter()
        .map(|(kind, requirement, detail)| Finding { kind: FindingKind::from_db_str(&kind), requirement, detail })
        .collect();

        // User-reported (2026-09-10): a real deployment read back
        // `scope: "SYSTEM"` alongside `system_id: null` -- an impossible
        // combination this route's own callers already had to be warned
        // about (`apps/server/src/spec_api.rs`'s own module doc calls it
        // out) but that nothing here actually corrected. It is reachable
        // whenever the org `system_id` once pointed at is deleted:
        // `spec_source.system_id` is `ON DELETE SET NULL` (`0065`), but
        // `scope` is a plain column with no trigger tying it back, so it
        // is left stuck at the stale value until the next real push
        // re-derives both together (`spec_import::import`'s own `spec_
        // scope`). Normalized here, once, so every caller of `get_specs`/
        // `resolve_specs_for` (REST and MCP alike) sees a self-consistent
        // answer without each needing to know this edge case exists.
        let scope = if system_id.is_none() { SpecScope::Repository } else { SpecScope::from_db_str(&scope) };

        // The live half of the same story: even when `system_id` is a real,
        // non-null value, it can still be *wrong* -- stale from before a
        // later re-registration that no push has re-derived it against yet.
        // Mirrors `spec_import::spec_scope`'s own query exactly (`role =
        // 'SPEC'`, oldest membership wins on a tie -- `system_repository`'s
        // own `list_for_repo` orders by `created_at ASC`, and `spec_scope`
        // takes the first match), so this reports "would a push right now
        // change the answer," not a different notion of correctness.
        let current_spec_system_id: Option<Uuid> = sqlx::query_scalar(
            "SELECT system_id FROM system_repository WHERE repo_id = $1 AND role = 'SPEC' ORDER BY created_at ASC LIMIT 1",
        )
        .bind(repo_id.as_uuid())
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to check this repository's current System registration: {e}")))?;
        let system_registration_out_of_date = system_id != current_spec_system_id;

        Ok(Some(StoredSpecs {
            system_id,
            scope,
            source_sha,
            last_good_sha,
            parse_error,
            source_repo_id: repo_id,
            resolution: SpecResolution::Own,
            requested_repo_has_own_projection: false,
            capabilities,
            findings,
            system_registration_out_of_date,
        }))
    }

    // -------------------------------------------------------------------
    // Task 9b: `openspec/changes/<slug>/` (`spec_change`/
    // `spec_change_delta`/`spec_change_task`, `0067`). Same "pure
    // projection's content is reconciled separately from the execution
    // state in `repository_change` (9b-2, D19). A change row keeps its id
    // across imports, and scope rows are upserted without touching status.
    // -------------------------------------------------------------------

    /// Reconciles every change currently projected for `repo_id` with
    /// `changes` in one transaction. `system_id` is required (unlike `spec_source`'s own
    /// optional one): `spec_change.system_id` is `NOT NULL` (`0067`'s own
    /// migration comment explains why), so a caller must only call this
    /// for a repository that is actually a System's `role = 'SPEC'`
    /// member — `apps/server/src/spec_import.rs` enforces that by simply
    /// never calling this method when `spec::spec_scope` resolved to
    /// [`SpecScope::Repository`].
    pub async fn replace_changes(&self, repo_id: RepoId, system_id: Uuid, changes: &[ParsedChangeInput]) -> Result<()> {
        self.replace_changes_with_corrections(repo_id, system_id, changes, &HashMap::new()).await
    }

    /// [`Self::replace_changes`] plus the correction each change declares in its own `change.yaml`,
    /// keyed by slug (REQ-SDEL-002). It is a second input rather than a field of
    /// [`ParsedChangeInput`] because nothing else in a change's parsed form carries it, and every
    /// existing caller derives its changes without one. A slug with no entry projects `NULL`: a
    /// change that declares no correction must not be given an empty one.
    pub async fn replace_changes_with_corrections(
        &self,
        repo_id: RepoId,
        system_id: Uuid,
        changes: &[ParsedChangeInput],
        corrections: &HashMap<String, serde_json::Value>,
    ) -> Result<()> {
        self.project_changes(repo_id, system_id, "legacy", changes, corrections).await
    }

    /// Installs one accepted proposal without replaying the branch's inherited catalog.
    pub async fn import_line_proposal(
        &self,
        repo_id: RepoId,
        system_id: Uuid,
        target_ref: &str,
        change: &ParsedChangeInput,
        corrections: &HashMap<String, serde_json::Value>,
    ) -> Result<()> {
        if !target_ref.starts_with("refs/heads/") {
            return Err(Error::InvalidInput("a line proposal requires a full branch ref".into()));
        }
        self.project_changes(repo_id, system_id, target_ref, std::slice::from_ref(change), corrections).await
    }

    async fn project_changes(
        &self,
        repo_id: RepoId,
        system_id: Uuid,
        line_key: &str,
        changes: &[ParsedChangeInput],
        corrections: &HashMap<String, serde_json::Value>,
    ) -> Result<()> {
        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(format!("failed to start transaction: {e}")))?;
        sqlx::query("INSERT INTO system_line(system_id, line_key) VALUES ($1, $2) ON CONFLICT (system_id, line_key) DO NOTHING")
            .bind(system_id)
            .bind(line_key)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to ensure change line: {e}")))?;
        let line_id: Uuid = sqlx::query_scalar("SELECT id FROM system_line WHERE system_id = $1 AND line_key = $2 FOR UPDATE")
            .bind(system_id)
            .bind(line_key)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to resolve change line: {e}")))?;

        if line_key == "legacy" {
            let slugs: Vec<String> = changes.iter().map(|change| change.slug.clone()).collect();
            // Only changes that disappeared from Git are deleted. Existing rows
            // keep their id, so repository_change foreign keys and execution
            // status survive an unrelated edit in the spec repository.
            sqlx::query("DELETE FROM spec_change WHERE repo_id = $1 AND line_id = $3 AND NOT (slug = ANY($2::text[]))")
                .bind(repo_id.as_uuid())
                .bind(&slugs)
                .bind(line_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to remove deleted changes: {e}")))?;
        }

        for change in changes {
            // `created_from_sha` says which commit this change's content came from. The importer
            // runs on every push to the default branch, so rewriting it for an unchanged change
            // would move the documented source with each unrelated merge -- and the adoption
            // fence reads the merge commit of the MR that produced this exact content. Keep the
            // previous commit unless the projection below actually changes.
            let stored: Option<StoredChangeHeader> = sqlx::query_as(
                "SELECT id, repo_id, title, proposal, created_from_sha, archived_at FROM spec_change \
                 WHERE system_id = $1 AND slug = $2 AND line_id = $3 FOR UPDATE",
            )
            .bind(system_id)
            .bind(&change.slug)
            .bind(line_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to read the stored change {:?}: {e}", change.slug)))?;
            if let Some(stored) = &stored
                && line_key != "legacy"
            {
                if stored.repo_id != repo_id.as_uuid() || stored.created_from_sha != change.created_from_sha {
                    return Err(Error::Conflict(format!("change {:?} already has an accepted proposal on {line_key}", change.slug)));
                }
                continue;
            }
            let created_from_sha = match &stored {
                Some(stored)
                    if stored.repo_id == repo_id.as_uuid()
                        && stored.title == change.title
                        && stored.proposal == change.proposal
                        && stored.archived_at == change.archived_at =>
                {
                    let deltas: Vec<(String, String, String, String, String)> = sqlx::query_as(
                        "SELECT capability_key, requirement_key, operation, name, text FROM spec_change_delta \
                         WHERE spec_change_id = $1 ORDER BY position",
                    )
                    .bind(stored.id)
                    .fetch_all(&mut *tx)
                    .await
                    .map_err(|e| Error::Other(format!("failed to read stored deltas of {:?}: {e}", change.slug)))?;
                    let tasks: Vec<(Option<String>, Option<String>, String, bool)> = sqlx::query_as(
                        "SELECT section, number, text, done FROM spec_change_task \
                         WHERE spec_change_id = $1 ORDER BY position",
                    )
                    .bind(stored.id)
                    .fetch_all(&mut *tx)
                    .await
                    .map_err(|e| Error::Other(format!("failed to read stored tasks of {:?}: {e}", change.slug)))?;
                    let scope: Vec<Uuid> = sqlx::query_scalar(
                        "SELECT repo_id FROM repository_change WHERE spec_change_id = $1 ORDER BY position, repo_id",
                    )
                    .bind(stored.id)
                    .fetch_all(&mut *tx)
                    .await
                    .map_err(|e| Error::Other(format!("failed to read stored scope of {:?}: {e}", change.slug)))?;
                    let same_content = deltas.len() == change.deltas.len()
                        && deltas.iter().zip(&change.deltas).all(|(row, delta)| {
                            row.0 == delta.capability_key
                                && row.1 == delta.requirement_key
                                && row.2 == delta.operation.as_db_str()
                                && row.3 == delta.name
                                && row.4 == delta.text
                        })
                        && tasks.len() == change.tasks.len()
                        && tasks.iter().zip(&change.tasks).all(|(row, task)| {
                            row.0 == task.section && row.1 == task.number && row.2 == task.text && row.3 == task.done
                        })
                        && scope == change.repository_ids;
                    if same_content { stored.created_from_sha.clone() } else { change.created_from_sha.clone() }
                }
                _ => change.created_from_sha.clone(),
            };
            let change_id: Uuid = sqlx::query_scalar(
                "INSERT INTO spec_change (id, system_id, line_id, repo_id, slug, title, proposal, created_from_sha, archived_at, change_class, correction) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, COALESCE($10, 'functional'), $11) \
                 ON CONFLICT (line_id, slug) DO UPDATE SET \
                   repo_id = EXCLUDED.repo_id, title = EXCLUDED.title, proposal = EXCLUDED.proposal, \
                   created_from_sha = EXCLUDED.created_from_sha, archived_at = EXCLUDED.archived_at, \
                   change_class = EXCLUDED.change_class, correction = EXCLUDED.correction \
                 RETURNING id",
            )
            .bind(Uuid::new_v4())
            .bind(system_id)
            .bind(line_id)
            .bind(repo_id.as_uuid())
            .bind(&change.slug)
            .bind(&change.title)
            .bind(&change.proposal)
            .bind(&created_from_sha)
            .bind(change.archived_at)
            .bind(change.change_class.as_deref().map(str::trim).filter(|class| !class.is_empty()))
            .bind(corrections.get(&change.slug).cloned())
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to upsert spec_change {:?}: {e}", change.slug)))?;

            // The content rows are a pure projection and may be rebuilt;
            // repository_change rows are deliberately not children of
            // these tables, so deleting them cannot reset execution state.
            sqlx::query("DELETE FROM spec_change_delta WHERE spec_change_id = $1")
                .bind(change_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to clear deltas for change {:?}: {e}", change.slug)))?;
            // Task rows can already be linked to agent_task by 9c-2. Keep
            // their identity stable across a reimport so the queue link is
            // not broken by a harmless spec push. Unlinked stale rows are
            // removed after the current task set is reconciled below.

            for (position, delta) in change.deltas.iter().enumerate() {
                sqlx::query(
                    "INSERT INTO spec_change_delta (id, spec_change_id, capability_key, requirement_key, operation, name, text, position) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                )
                .bind(Uuid::new_v4())
                .bind(change_id)
                .bind(&delta.capability_key)
                .bind(&delta.requirement_key)
                .bind(delta.operation.as_db_str())
                .bind(&delta.name)
                .bind(&delta.text)
                .bind(position as i32)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to insert a delta for change {:?}: {e}", change.slug)))?;
            }

            let mut current_task_ids = Vec::with_capacity(change.tasks.len());
            // The lines whose text changed while the work they describe was still ahead (REQ-ENC-004).
            let mut changed_lines: Vec<Uuid> = Vec::new();
            for (position, task) in change.tasks.iter().enumerate() {
                let existing: Option<(Uuid, String, bool)> = sqlx::query_as(
                    "SELECT id, text, done FROM spec_change_task \
                     WHERE spec_change_id = $1 \
                       AND section IS NOT DISTINCT FROM $2 \
                       AND number IS NOT DISTINCT FROM $3 \
                     ORDER BY position, id LIMIT 1",
                )
                .bind(change_id)
                .bind(&task.section)
                .bind(&task.number)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to find existing task for change {:?}: {e}", change.slug)))?;
                let task_id = if let Some((task_id, old_text, old_done)) = existing {
                    // A line that is done in Git, before or after this import, is finished work: an edit of it is a note, not a
                    // new definition. Only the text of a line whose work is still ahead is a definition that changed.
                    if old_text != task.text && !old_done && !task.done {
                        changed_lines.push(task_id);
                    }
                    sqlx::query("UPDATE spec_change_task SET text = $2, done = $3, position = $4 WHERE id = $1")
                        .bind(task_id)
                        .bind(&task.text)
                        .bind(task.done)
                        .bind(position as i32)
                        .execute(&mut *tx)
                        .await
                        .map_err(|e| Error::Other(format!("failed to update a task for change {:?}: {e}", change.slug)))?;
                    task_id
                } else {
                    let task_id = Uuid::new_v4();
                    sqlx::query(
                        "INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) \
                         VALUES ($1, $2, $3, $4, $5, $6, $7)",
                    )
                    .bind(task_id)
                    .bind(change_id)
                    .bind(&task.section)
                    .bind(&task.number)
                    .bind(&task.text)
                    .bind(task.done)
                    .bind(position as i32)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| Error::Other(format!("failed to insert a task for change {:?}: {e}", change.slug)))?;
                    task_id
                };
                current_task_ids.push(task_id);
            }
            record_definition_changes(&mut tx, change_id, &change.slug, &change.created_from_sha, &changed_lines).await?;
            sqlx::query(
                "DELETE FROM spec_change_task sct \
                 WHERE sct.spec_change_id = $1 \
                   AND NOT (sct.id = ANY($2::uuid[])) \
                   AND NOT EXISTS (SELECT 1 FROM agent_task at WHERE at.spec_change_task_id = sct.id)",
            )
            .bind(change_id)
            .bind(&current_task_ids)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to remove stale tasks for change {:?}: {e}", change.slug)))?;

            let repository_ids = &change.repository_ids;
            sqlx::query("DELETE FROM repository_change WHERE spec_change_id = $1 AND NOT (repo_id = ANY($2::uuid[]))")
                .bind(change_id)
                .bind(repository_ids)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to remove repositories no longer in change {:?} scope: {e}", change.slug)))?;
            for (position, repo_id) in repository_ids.iter().enumerate() {
                // `position` is declared content -- it is the order
                // `scope.yaml` lists this repository in, and re-declaring the
                // scope in a different order must move it. `status` is
                // emphatically *not* updated here: it is agent-advanced
                // execution state that a reimport must never reset (**D19**),
                // which is exactly why this is a targeted `DO UPDATE SET
                // position` rather than a wholesale upsert.
                sqlx::query(
                    "INSERT INTO repository_change (id, spec_change_id, repo_id, status, position) \
                     VALUES ($1, $2, $3, 'PLANNED', $4) \
                     ON CONFLICT (spec_change_id, repo_id) DO UPDATE SET position = EXCLUDED.position",
                )
                .bind(Uuid::new_v4())
                .bind(change_id)
                .bind(repo_id)
                .bind(i32::try_from(position).unwrap_or(i32::MAX))
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to reconcile repository {repo_id} in change {:?} scope: {e}", change.slug)))?;
            }
        }

        sqlx::query("UPDATE proposal_adoption_work SET state = 'pending', due_at = now(), lease_until = NULL, attempts = 0, last_error = NULL, updated_at = now() WHERE spec_change_id IN (SELECT id FROM spec_change WHERE repo_id = $1 AND line_id = $2) AND state = 'blocked'")
            .bind(repo_id.as_uuid())
            .bind(line_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to wake blocked proposal adoption work after spec import: {e}")))?;
        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit the change import: {e}")))?;
        Ok(())
    }

    /// The repository ids of a change's imported `scope.yaml`, in the order
    /// the file declared them (`position`), not sorted by UUID: that order is
    /// the merge plan's own order, and an adoption fence compares it with the
    /// pinned commit's file exactly.
    pub async fn change_scope(&self, system_id: Uuid, slug: &str) -> Result<Vec<RepoId>> {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT rc.repo_id FROM repository_change rc \
             JOIN spec_change c ON c.id = rc.spec_change_id \
             WHERE c.system_id = $1 AND c.slug = $2 AND c.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'legacy') \
             ORDER BY rc.position, rc.repo_id",
        )
        .bind(system_id)
        .bind(slug)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read the change's scope: {e}")))?;
        Ok(ids.into_iter().map(RepoId::new).collect())
    }

    /// Read-only preview of moving `repo_id`'s own projection into the System
    /// it participates in. None when the repository has no own projection, is
    /// not an implementation participant (a `SPEC` member has nothing to
    /// migrate into its own System), or belongs to no System.
    ///
    /// Nothing is written and no id is allocated: the answer only classifies
    /// what a human-approved change would have to do.
    pub async fn consolidation_preview(&self, repo_id: RepoId, system_id: Uuid) -> Result<Option<ConsolidationPreview>> {
        let Some(local) = self.get_specs(repo_id).await? else { return Ok(None) };
        let spec_repo: Option<Uuid> = sqlx::query_scalar(
            "SELECT repo_id FROM system_repository WHERE system_id = $1 AND role = 'SPEC' ORDER BY created_at ASC LIMIT 1",
        )
        .bind(system_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to resolve the System's specification repository: {e}")))?;
        let system = match spec_repo {
            Some(spec_repo_id) => self.get_specs(RepoId::new(spec_repo_id)).await?,
            None => None,
        };
        let preview = self.consolidation_preview_from_sources(
            system_id,
            spec_repo.map(RepoId::new),
            local.source_sha,
            system.as_ref().map(|specs| specs.source_sha.clone()),
            &local.capabilities,
            system.as_ref().map(|specs| specs.capabilities.as_slice()).unwrap_or_default(),
        ).await?;
        Ok(Some(preview))
    }

    pub async fn current_line_binding(&self, system_id: Uuid, line_key: &str, repo_id: RepoId) -> Result<Option<StoredLineBinding>> {
        let row: Option<(Uuid, String, Option<String>, String)> = sqlx::query_as(
            "SELECT binding.id, binding.ref_name, binding.observed_sha, binding.continuity \
             FROM system_line_binding_generation binding \
             JOIN system_line line ON line.id = binding.line_id \
             WHERE line.system_id = $1 AND line.line_key = $2 AND binding.repo_id = $3 AND binding.is_current",
        )
        .bind(system_id).bind(line_key).bind(repo_id.as_uuid()).fetch_optional(&self.db_pool).await
        .map_err(|e| Error::Other(format!("failed to read current line binding: {e}")))?;
        Ok(row.map(|(id, ref_name, observed_sha, continuity)| StoredLineBinding { id, ref_name, observed_sha, continuity }))
    }

    pub async fn consolidation_preview_from_sources(
        &self,
        system_id: Uuid,
        spec_repo_id: Option<RepoId>,
        local_source_sha: String,
        system_source_sha: Option<String>,
        local_capabilities: &[Capability],
        system_capabilities: &[Capability],
    ) -> Result<ConsolidationPreview> {
        let system_capabilities: HashMap<&str, &Capability> = system_capabilities.iter().map(|capability| (capability.id.as_str(), capability)).collect();

        let mut new_capabilities = Vec::new();
        let mut new_requirements = Vec::new();
        let mut collisions = Vec::new();
        let mut identical_requirements = 0usize;
        for capability in local_capabilities {
            let Some(system_capability) = system_capabilities.get(capability.id.as_str()) else {
                new_capabilities.push(ConsolidationCapability {
                    key: capability.id.clone(),
                    title: capability.title.clone(),
                    requirement_count: capability.requirements.len(),
                });
                for requirement in &capability.requirements {
                    let stable = requirement.id.is_stable();
                    let id_issued = stable && self.requirement_id_issued(system_id, requirement.id.as_str()).await?;
                    new_requirements.push(ConsolidationRequirement {
                        capability_key: capability.id.clone(),
                        requirement_key: requirement.id.as_str().to_owned(),
                        name: requirement.name.clone(),
                        stable,
                        id_issued,
                    });
                }
                continue;
            };
            if capability.title != system_capability.title || capability.purpose != system_capability.purpose {
                collisions.push(ConsolidationCollision {
                    capability_key: capability.id.clone(),
                    requirement_key: None,
                    kind: ConsolidationCollisionKind::CapabilityMetadataDiffers,
                    detail: format!(
                        "capability {:?} already exists in the System with a different title or purpose",
                        capability.id
                    ),
                });
            }
            let system_requirements: HashMap<&str, &Requirement> = system_capability
                .requirements
                .iter()
                .map(|requirement| (requirement.id.as_str(), requirement))
                .collect();
            for requirement in &capability.requirements {
                match system_requirements.get(requirement.id.as_str()) {
                    Some(existing) if existing.name == requirement.name && existing.text == requirement.text => {
                        identical_requirements += 1;
                    }
                    Some(_) => collisions.push(ConsolidationCollision {
                        capability_key: capability.id.clone(),
                        requirement_key: Some(requirement.id.as_str().to_owned()),
                        kind: ConsolidationCollisionKind::RequirementTextDiffers,
                        detail: format!(
                            "requirement {} exists in the System with a different name or text; a person decides which wording becomes the System's",
                            requirement.id.as_str()
                        ),
                    }),
                    None => {
                        let stable = requirement.id.is_stable();
                        let id_issued = stable && self.requirement_id_issued(system_id, requirement.id.as_str()).await?;
                        new_requirements.push(ConsolidationRequirement {
                            capability_key: capability.id.clone(),
                            requirement_key: requirement.id.as_str().to_owned(),
                            name: requirement.name.clone(),
                            stable,
                            id_issued,
                        });
                    }
                }
            }
        }
        Ok(ConsolidationPreview {
            system_id,
            spec_repo_id,
            local_source_sha,
            system_source_sha,
            new_capabilities,
            new_requirements,
            identical_requirements,
            collisions,
        })
    }

    /// Lists the mutable execution rows for one change. Scope is ordered by
    /// repository UUID to keep agent reads deterministic; status is never
    /// inferred from the spec tree.
    pub async fn list_repository_changes(&self, system_id: Uuid, slug: &str) -> Result<Vec<StoredRepositoryChange>> {
        self.list_repository_changes_for_line(system_id, "legacy", slug).await
    }

    pub async fn list_repository_changes_for_line(&self, system_id: Uuid, line_key: &str, slug: &str) -> Result<Vec<StoredRepositoryChange>> {
        type RepositoryChangeRow = (Uuid, Uuid, Uuid, String);
        let rows: Vec<RepositoryChangeRow> = sqlx::query_as(
            "SELECT rc.id, rc.spec_change_id, rc.repo_id, rc.status \
             FROM repository_change rc \
             JOIN spec_change c ON c.id = rc.spec_change_id \
             WHERE c.system_id = $1 AND c.slug = $3 AND (c.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $2) OR (c.active_target_line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $2) AND c.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'legacy') AND NOT EXISTS (SELECT 1 FROM spec_change selected WHERE selected.system_id = c.system_id AND selected.slug = c.slug AND selected.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $2)))) \
             ORDER BY rc.repo_id",
        )
        .bind(system_id)
        .bind(line_key)
        .bind(slug)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read repository_change: {e}")))?;

        Ok(rows
            .into_iter()
            .map(|(id, spec_change_id, repo_id, status)| StoredRepositoryChange {
                id,
                spec_change_id,
                repo_id: RepoId::new(repo_id),
                status: RepositoryChangeStatus::from_db_str(&status),
            })
            .collect())
    }

    /// Creates (or reads) an immutable execution-plan version for one exact
    /// approved proposal. Later approved amendments append a version; older
    /// plans remain addressable by in-flight verification sessions.
    pub async fn ensure_execution_plan(
        &self,
        spec_change_id: Uuid,
        proposal_merge_request_id: Uuid,
        approved_intent_sha: &str,
        approved_spec_sha: &str,
        approved_proposal_commit_sha: &str,
    ) -> Result<StoredExecutionPlan> {
        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(format!("failed to start execution-plan transaction: {e}")))?;
        let (spec_repo_id,): (Uuid,) = sqlx::query_as("SELECT repo_id FROM spec_change WHERE id = $1 FOR UPDATE")
            .bind(spec_change_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to lock the spec change for an execution plan: {e}")))?
            .ok_or_else(|| Error::NotFound(format!("spec change {spec_change_id}")))?;
        let exact: Option<(Uuid, DateTime<Utc>)> = sqlx::query_as(
            "SELECT id, created_at FROM spec_execution_plan
             WHERE spec_change_id = $1 AND proposal_merge_request_id = $2
               AND approved_intent_sha = $3 AND approved_spec_sha = $4 AND approved_proposal_commit_sha = $5",
        )
        .bind(spec_change_id).bind(proposal_merge_request_id).bind(approved_intent_sha).bind(approved_spec_sha).bind(approved_proposal_commit_sha)
        .fetch_optional(&mut *tx).await.map_err(|e| Error::Other(format!("failed to find an existing execution-plan version: {e}")))?;
        if let Some((id, created_at)) = exact {
            tx.commit().await.map_err(|e| Error::Other(format!("failed to commit execution-plan read: {e}")))?;
            return Ok(StoredExecutionPlan { id, spec_change_id, proposal_merge_request_id, approved_intent_sha: approved_intent_sha.to_owned(), approved_spec_sha: approved_spec_sha.to_owned(), approved_proposal_commit_sha: approved_proposal_commit_sha.to_owned(), created_at });
        }
        let latest: Option<StoredExecutionPlanVersionRow> = sqlx::query_as(
            "SELECT id, proposal_merge_request_id, approved_intent_sha, approved_spec_sha, approved_proposal_commit_sha, created_at, version
             FROM spec_execution_plan WHERE spec_change_id = $1 ORDER BY version DESC LIMIT 1 FOR UPDATE",
        )
        .bind(spec_change_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to read the current execution plan: {e}")))?;
        if let Some(row) = latest.as_ref()
            && row.1 == proposal_merge_request_id && row.2 == approved_intent_sha && row.3 == approved_spec_sha && row.4 == approved_proposal_commit_sha
        {
            tx.commit().await.map_err(|e| Error::Other(format!("failed to commit execution-plan read: {e}")))?;
            return Ok(StoredExecutionPlan { id: row.0, spec_change_id, proposal_merge_request_id: row.1, approved_intent_sha: row.2.clone(), approved_spec_sha: row.3.clone(), approved_proposal_commit_sha: row.4.clone(), created_at: row.5 });
        }
        let version = latest.map_or(1, |row| row.6 + 1);
        let row: (Uuid, Uuid, String, String, String, DateTime<Utc>) = sqlx::query_as(
            "INSERT INTO spec_execution_plan (spec_change_id, proposal_merge_request_id, approved_intent_sha, approved_spec_sha, approved_proposal_commit_sha, version)
             VALUES ($1, $2, $3, $4, $5, $6)
             RETURNING id, proposal_merge_request_id, approved_intent_sha, approved_spec_sha, approved_proposal_commit_sha, created_at",
        )
        .bind(spec_change_id).bind(proposal_merge_request_id).bind(approved_intent_sha).bind(approved_spec_sha).bind(approved_proposal_commit_sha).bind(version)
        .fetch_one(&mut *tx).await.map_err(|e| Error::Other(format!("failed to append execution-plan version: {e}")))?;
        // evidence-human-kinds REQ-EVK-001: a plan exists only for a merged proposal, and nothing but a person merges one (the MCP tools
        // have no merge), so the approval is a human statement about the approved commit. Only a new version reaches this line: a repeat
        // of an existing version returned above, which is why the same approval is not written twice (EVK-D3). The change is carried in
        // the predicate: the commit may be none of the change's `agent_provenance` commits (EVK-D2).
        metadata::evidence::record(
            &mut *tx,
            &metadata::evidence::NewEvidence {
                repo_id: RepoId::new(spec_repo_id),
                subject_kind: metadata::evidence::SubjectKind::Commit,
                subject_ref: approved_proposal_commit_sha.to_owned(),
                predicate_type: "spec.approved".to_owned(),
                predicate: serde_json::json!({
                    "author_kind": "human",
                    "spec_change_id": spec_change_id,
                    "proposal_merge_request_id": proposal_merge_request_id,
                    "plan_version": version,
                }),
                produced_by_kind: metadata::evidence::ProducerKind::Human,
                produced_by_id: proposal_merge_request_id.to_string(),
                repository_change_id: None,
                agent_task_id: None,
            },
        )
        .await?;
        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit execution plan: {e}")))?;
        Ok(StoredExecutionPlan { id: row.0, spec_change_id, proposal_merge_request_id: row.1, approved_intent_sha: row.2, approved_spec_sha: row.3, approved_proposal_commit_sha: row.4, created_at: row.5 })
    }

    /// Reads the immutable execution-plan fence without creating one. Dev
    /// verification may only consume a plan that was established by the
    /// approved-proposal path; a missing row is therefore a hard blocker,
    /// never an invitation to recreate the adoption boundary.
    pub async fn get_execution_plan(&self, spec_change_id: Uuid) -> Result<Option<StoredExecutionPlan>> {
        let row: Option<ExecutionPlanRow> = sqlx::query_as(
            "SELECT id, spec_change_id, proposal_merge_request_id, approved_intent_sha, approved_spec_sha, approved_proposal_commit_sha, created_at
             FROM spec_execution_plan WHERE spec_change_id = $1 ORDER BY version DESC LIMIT 1",
        )
        .bind(spec_change_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read execution plan: {e}")))?;
        Ok(row.map(|(id, spec_change_id, proposal_merge_request_id, approved_intent_sha, approved_spec_sha, approved_proposal_commit_sha, created_at)| StoredExecutionPlan {
            id,
            spec_change_id,
            proposal_merge_request_id,
            approved_intent_sha,
            approved_spec_sha,
            approved_proposal_commit_sha,
            created_at,
        }))
    }

    /// Returns the SPEC repository plus every repository declared in the
    /// change scope. `UNION` intentionally de-duplicates the SPEC repository
    /// if a scope file mentions it; D16 stores one baseline per repository.
    pub async fn list_snapshot_targets(&self, system_id: Uuid, line_key: &str, slug: &str) -> Result<Vec<RepoId>> {
        let change_id: Uuid = sqlx::query_scalar(
            "SELECT c.id FROM spec_change c WHERE c.system_id = $1 AND c.slug = $2 AND (c.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $3) OR (c.active_target_line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $3) AND c.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'legacy') AND NOT EXISTS (SELECT 1 FROM spec_change selected WHERE selected.system_id = $1 AND selected.slug = $2 AND selected.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $3)))) LIMIT 1",
        )
        .bind(system_id)
        .bind(slug)
        .bind(line_key)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to resolve snapshot change identity: {e}")))?
        .ok_or_else(|| Error::NotFound(format!("spec change {slug:?} on line {line_key:?}")))?;
        let rows: Vec<(Uuid,)> = sqlx::query_as("SELECT repo_id FROM (SELECT repo_id FROM spec_change WHERE id = $1 UNION SELECT repo_id FROM repository_change WHERE spec_change_id = $1) targets ORDER BY repo_id")
            .bind(change_id).fetch_all(&self.db_pool).await
            .map_err(|e| Error::Other(format!("failed to read snapshot targets: {e}")))?;
        Ok(rows.into_iter().map(|(repo_id,)| RepoId::new(repo_id)).collect())
    }

    /// Takes an immutable baseline for every repository participating in one
    /// change. The set must exactly match the current SPEC repository plus
    /// the declared scope. Repeating the same request is idempotent; trying
    /// to replace an existing repository's SHA is rejected (D16).
    pub async fn create_change_snapshot(&self, system_id: Uuid, line_key: &str, slug: &str, inputs: &[ChangeSnapshotInput]) -> Result<Vec<StoredChangeSnapshot>> {
        let mut requested = HashMap::with_capacity(inputs.len());
        for input in inputs {
            if input.base_sha.trim().is_empty() {
                return Err(Error::InvalidInput(format!("snapshot base sha for repository {} is empty", input.repo_id)));
            }
            if !input.target_ref.starts_with("refs/heads/") || input.target_ref.len() == "refs/heads/".len() {
                return Err(Error::InvalidInput(format!("snapshot target for repository {} must be a full refs/heads/... name", input.repo_id)));
            }
            if line_key.starts_with("refs/heads/") && input.target_ref != line_key {
                return Err(Error::InvalidInput(format!("snapshot target {} does not match selected line {line_key}", input.target_ref)));
            }
            if requested.insert(input.repo_id.as_uuid(), input.base_sha.as_str()).is_some() {
                return Err(Error::InvalidInput(format!("snapshot lists repository {} more than once", input.repo_id)));
            }
        }

        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(format!("failed to start snapshot transaction: {e}")))?;
        sqlx::query("INSERT INTO system_line(system_id, line_key) VALUES ($1, $2) ON CONFLICT (system_id, line_key) DO NOTHING")
            .bind(system_id)
            .bind(line_key)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::InvalidInput(format!("invalid or unavailable system line {line_key:?}: {e}")))?;
        let line_id: Uuid = sqlx::query_scalar("SELECT id FROM system_line WHERE system_id = $1 AND line_key = $2 FOR UPDATE")
            .bind(system_id)
            .bind(line_key)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to resolve change line: {e}")))?
            .ok_or_else(|| Error::NotFound(format!("system line {line_key:?}")))?;
        let spec_change_id: Uuid = sqlx::query_scalar("SELECT c.id FROM spec_change c WHERE c.system_id = $1 AND c.slug = $2 AND (c.line_id = $3 OR (c.active_target_line_id = $3 AND c.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'legacy') AND NOT EXISTS (SELECT 1 FROM spec_change selected WHERE selected.system_id = $1 AND selected.slug = $2 AND selected.line_id = $3))) LIMIT 1")
            .bind(system_id)
            .bind(slug)
            .bind(line_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to find spec change for snapshot: {e}")))?
            .ok_or_else(|| Error::NotFound(format!("spec change {slug:?}")))?;

        let (historical_state, active_target): (String, Option<Uuid>) = sqlx::query_as("SELECT historical_target_state, active_target_line_id FROM spec_change WHERE id = $1")
            .bind(spec_change_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to read confirmed target: {e}")))?;
        if (historical_state == "UNCERTAIN" && active_target != Some(line_id)) || active_target.is_some_and(|target| target != line_id) {
            return Err(Error::InvalidInput("change target is uncertain or belongs to a different line; owner confirmation is required".into()));
        }

        let expected_rows: Vec<(Uuid,)> = sqlx::query_as(
            "SELECT repo_id FROM (\
                 SELECT repo_id FROM spec_change WHERE id = $1 \
                 UNION \
                 SELECT repo_id FROM repository_change WHERE spec_change_id = $1 \
             ) AS targets ORDER BY repo_id",
        )
        .bind(spec_change_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to read snapshot target set: {e}")))?;
        let expected: Vec<Uuid> = expected_rows.into_iter().map(|(repo_id,)| repo_id).collect();
        let mut actual: Vec<Uuid> = requested.keys().copied().collect();
        actual.sort_unstable();
        if actual != expected {
            return Err(Error::InvalidInput(format!("snapshot repository set does not match change scope: expected {expected:?}, got {actual:?}")));
        }

        let taken_at = Utc::now();
        for input in inputs {
            let current_binding: Option<(Uuid, String, Option<String>, String)> = sqlx::query_as(
                "SELECT id, ref_name, observed_sha, continuity FROM system_line_binding_generation WHERE line_id = $1 AND repo_id = $2 AND is_current FOR UPDATE",
            )
            .bind(line_id)
            .bind(input.repo_id.as_uuid())
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to read current line binding for repository {}: {e}", input.repo_id)))?;
            let generation_id = match current_binding {
                Some((id, ref_name, Some(sha), continuity)) if ref_name == input.target_ref && sha == input.base_sha && continuity == "CONTINUOUS" => id,
                Some((_, _, _, _)) => return Err(Error::InvalidInput(format!("line binding for repository {} needs an owner continuity decision before snapshot", input.repo_id))),
                None => {
                    let id = Uuid::new_v4();
                    sqlx::query("INSERT INTO system_line_binding_generation (id, line_id, repo_id, ref_name, observed_sha, is_current, continuity) VALUES ($1, $2, $3, $4, $5, true, 'CONTINUOUS')")
                        .bind(id).bind(line_id).bind(input.repo_id.as_uuid()).bind(&input.target_ref).bind(&input.base_sha)
                        .execute(&mut *tx).await
                        .map_err(|e| Error::Other(format!("failed to create initial line binding for repository {}: {e}", input.repo_id)))?;
                    id
                }
            };
            sqlx::query(
                "INSERT INTO spec_change_snapshot (spec_change_id, repo_id, base_sha, taken_at, target_ref, binding_generation_id, sources_pinned) \
                 VALUES ($1, $2, $3, $4, $5, $6, TRUE) \
                 ON CONFLICT (spec_change_id, repo_id) DO NOTHING",
            )
            .bind(spec_change_id)
            .bind(input.repo_id.as_uuid())
            .bind(&input.base_sha)
            .bind(taken_at)
            .bind(&input.target_ref)
            .bind(generation_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to insert immutable snapshot for repository {}: {e}", input.repo_id)))?;

            let stored: (String, Option<String>, Option<Uuid>) = sqlx::query_as("SELECT base_sha, target_ref, binding_generation_id FROM spec_change_snapshot WHERE spec_change_id = $1 AND repo_id = $2")
                .bind(spec_change_id)
                .bind(input.repo_id.as_uuid())
                .fetch_one(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to verify immutable snapshot for repository {}: {e}", input.repo_id)))?;
            if stored != (input.base_sha.clone(), Some(input.target_ref.clone()), Some(generation_id)) {
                return Err(Error::InvalidInput(format!("snapshot for repository {} is immutable and belongs to a different target", input.repo_id)));
            }
            let sources_pinned: bool = sqlx::query_scalar("SELECT sources_pinned FROM spec_change_snapshot WHERE spec_change_id = $1 AND repo_id = $2")
                .bind(spec_change_id).bind(input.repo_id.as_uuid()).fetch_one(&mut *tx).await
                .map_err(|e| Error::Other(format!("failed to verify source snapshot state for repository {}: {e}", input.repo_id)))?;
            if !sources_pinned {
                // shortcut: pre-0277 snapshots stay unresolved until an owner-approved historical source backfill exists; current refs cannot prove their old SHAs.
                return Err(Error::InvalidInput(format!("snapshot for repository {} predates pinned source provenance", input.repo_id)));
            }
            for source in &input.sources {
                if source.environment_name.trim().is_empty() || source.layer_index < 0 || source.path.trim().is_empty() || source.source_ref.trim().is_empty() || common::Oid::new(source.sha.clone()).is_err() {
                    return Err(Error::InvalidInput("snapshot source ref and sha must be non-empty".into()));
                }
                sqlx::query("INSERT INTO spec_change_snapshot_source (spec_change_id, declaring_repo_id, environment_name, layer_index, path, source_repo_id, source_ref, source_sha) VALUES ($1, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT DO NOTHING")
                    .bind(spec_change_id).bind(input.repo_id.as_uuid()).bind(&source.environment_name).bind(source.layer_index).bind(&source.path).bind(source.repo_id.as_uuid()).bind(&source.source_ref).bind(&source.sha)
                    .execute(&mut *tx).await
                    .map_err(|e| Error::Other(format!("failed to insert snapshot source for repository {}: {e}", input.repo_id)))?;
            }
            let stored_sources: Vec<(String, i32, String, Uuid, String, String)> = sqlx::query_as("SELECT environment_name, layer_index, path, source_repo_id, source_ref, source_sha FROM spec_change_snapshot_source WHERE spec_change_id = $1 AND declaring_repo_id = $2 ORDER BY environment_name, layer_index")
                .bind(spec_change_id).bind(input.repo_id.as_uuid()).fetch_all(&mut *tx).await
                .map_err(|e| Error::Other(format!("failed to verify snapshot sources for repository {}: {e}", input.repo_id)))?;
            let mut expected_sources: Vec<(String, i32, String, Uuid, String, String)> = input.sources.iter().map(|source| (source.environment_name.clone(), source.layer_index, source.path.clone(), source.repo_id.as_uuid(), source.source_ref.clone(), source.sha.clone())).collect();
            expected_sources.sort();
            if stored_sources != expected_sources {
                return Err(Error::InvalidInput(format!("snapshot sources for repository {} are immutable", input.repo_id)));
            }
        }

        let rows: Vec<ChangeSnapshotRow> = sqlx::query_as(
            "SELECT spec_change_id, repo_id, base_sha, target_ref, binding_generation_id, taken_at \
             FROM spec_change_snapshot WHERE spec_change_id = $1 ORDER BY repo_id",
        )
        .bind(spec_change_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to read created snapshot: {e}")))?;
        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit snapshot transaction: {e}")))?;
        Ok(rows
            .into_iter()
            .map(|row| StoredChangeSnapshot {
                spec_change_id: row.spec_change_id,
                repo_id: RepoId::new(row.repo_id),
                base_sha: row.base_sha,
                target_ref: row.target_ref,
                binding_generation_id: row.binding_generation_id,
                taken_at: row.taken_at,
            })
            .collect())
    }

    pub async fn confirm_future_target(
        &self,
        system_id: Uuid,
        slug: &str,
        line_key: &str,
        actor: &str,
        reason: &str,
        targets: &[FutureTargetDecisionInput],
    ) -> Result<()> {
        if actor.trim().is_empty() || reason.trim().is_empty() || targets.is_empty() {
            return Err(Error::InvalidInput("target confirmation requires an actor, reason, and repository targets".into()));
        }
        let mut by_repo = HashMap::with_capacity(targets.len());
        for target in targets {
            if !target.target_ref.starts_with("refs/heads/") || target.target_ref.len() == "refs/heads/".len() || target.observed_sha.trim().is_empty() {
                return Err(Error::InvalidInput(format!("invalid future target for repository {}", target.repo_id)));
            }
            if line_key.starts_with("refs/heads/") && target.target_ref != line_key {
                return Err(Error::InvalidInput(format!("target {} does not match line {line_key}", target.target_ref)));
            }
            if by_repo.insert(target.repo_id.as_uuid(), target).is_some() {
                return Err(Error::InvalidInput(format!("repository {} appears more than once in target confirmation", target.repo_id)));
            }
        }
        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(format!("failed to start target confirmation: {e}")))?;
        let line_id: Uuid = sqlx::query_scalar("INSERT INTO system_line(system_id, line_key) VALUES ($1, $2) ON CONFLICT (system_id, line_key) DO UPDATE SET line_key = EXCLUDED.line_key RETURNING id")
            .bind(system_id).bind(line_key).fetch_one(&mut *tx).await
            .map_err(|e| Error::InvalidInput(format!("invalid system line {line_key:?}: {e}")))?;
        let spec_change_id: Uuid = sqlx::query_scalar("SELECT id FROM spec_change WHERE system_id = $1 AND slug = $2 AND line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'legacy') FOR UPDATE")
            .bind(system_id).bind(slug).fetch_optional(&mut *tx).await
            .map_err(|e| Error::Other(format!("failed to resolve legacy spec change: {e}")))?
            .ok_or_else(|| Error::NotFound(format!("spec change {slug:?}")))?;
        let expected: Vec<Uuid> = sqlx::query_scalar(
            "SELECT repo_id FROM (SELECT repo_id FROM spec_change_snapshot WHERE spec_change_id = $1 UNION SELECT repo_id FROM repository_change WHERE spec_change_id = $1) AS target_repos ORDER BY repo_id",
        ).bind(spec_change_id).fetch_all(&mut *tx).await
            .map_err(|e| Error::Other(format!("failed to resolve change target scope: {e}")))?;
        let mut provided: Vec<Uuid> = by_repo.keys().copied().collect();
        provided.sort_unstable();
        if expected.is_empty() || expected != provided {
            return Err(Error::InvalidInput(format!("confirmed targets must exactly match the existing snapshot and change scope: expected {expected:?}, got {provided:?}")));
        }
        for target in targets {
            let current: Option<(String, Option<String>, String)> = sqlx::query_as("SELECT ref_name, observed_sha, continuity FROM system_line_binding_generation WHERE line_id = $1 AND repo_id = $2 AND is_current FOR UPDATE")
                .bind(line_id).bind(target.repo_id.as_uuid()).fetch_optional(&mut *tx).await
                .map_err(|e| Error::Other(format!("failed to inspect the current target generation: {e}")))?;
            if !matches!(current.as_ref(), Some((ref_name, Some(sha), continuity)) if ref_name == &target.target_ref && sha == &target.observed_sha && continuity == "CONTINUOUS") {
                sqlx::query("UPDATE system_line_binding_generation SET is_current = false WHERE line_id = $1 AND repo_id = $2 AND is_current")
                    .bind(line_id).bind(target.repo_id.as_uuid()).execute(&mut *tx).await
                    .map_err(|e| Error::Other(format!("failed to close previous target generation: {e}")))?;
                let generation_id = Uuid::new_v4();
                sqlx::query("INSERT INTO system_line_binding_generation (id, line_id, repo_id, ref_name, observed_sha, is_current, continuity) VALUES ($1, $2, $3, $4, $5, true, 'CONTINUOUS')")
                    .bind(generation_id).bind(line_id).bind(target.repo_id.as_uuid()).bind(&target.target_ref).bind(&target.observed_sha)
                    .execute(&mut *tx).await
                    .map_err(|e| Error::Other(format!("failed to record confirmed target generation: {e}")))?;
            }
            sqlx::query("INSERT INTO spec_change_target_decision (spec_change_id, line_id, repo_id, actor, reason, observed_sha, decision_kind) VALUES ($1, $2, $3, $4, $5, $6, 'NEW_GENERATION') ON CONFLICT (spec_change_id, line_id, repo_id, actor, reason, observed_sha, decision_kind) DO NOTHING")
                .bind(spec_change_id).bind(line_id).bind(target.repo_id.as_uuid()).bind(actor).bind(reason).bind(&target.observed_sha)
                .execute(&mut *tx).await
                .map_err(|e| Error::Other(format!("failed to record future target decision: {e}")))?;
        }
        sqlx::query("UPDATE spec_change SET active_target_line_id = $2 WHERE id = $1")
            .bind(spec_change_id).bind(line_id).execute(&mut *tx).await
            .map_err(|e| Error::Other(format!("failed to enable the confirmed target: {e}")))?;
        sqlx::query("UPDATE proposal_adoption_work SET state = 'pending', due_at = now(), lease_until = NULL, attempts = 0, last_error = NULL, updated_at = now() WHERE spec_change_id = $1 AND state = 'blocked'")
            .bind(spec_change_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to wake blocked proposal adoption work after target confirmation: {e}")))?;
        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit future target confirmation: {e}")))
    }

    pub async fn restore_binding_generation(
        &self,
        system_id: Uuid,
        slug: &str,
        line_key: &str,
        actor: &str,
        reason: &str,
        targets: &[BindingRestoreDecisionInput],
    ) -> Result<()> {
        if actor.trim().is_empty() || reason.trim().is_empty() || targets.is_empty() {
            return Err(Error::InvalidInput("target restoration requires an actor, reason, and repository targets".into()));
        }
        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(format!("failed to start target restoration: {e}")))?;
        let line_id: Uuid = sqlx::query_scalar("INSERT INTO system_line(system_id, line_key) VALUES ($1, $2) ON CONFLICT (system_id, line_key) DO UPDATE SET line_key = EXCLUDED.line_key RETURNING id")
            .bind(system_id).bind(line_key).fetch_one(&mut *tx).await
            .map_err(|e| Error::InvalidInput(format!("invalid system line {line_key:?}: {e}")))?;
        let spec_change_id: Uuid = sqlx::query_scalar("SELECT id FROM spec_change WHERE system_id = $1 AND slug = $2 AND line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'legacy') FOR UPDATE")
            .bind(system_id).bind(slug).fetch_optional(&mut *tx).await
            .map_err(|e| Error::Other(format!("failed to resolve legacy spec change: {e}")))?
            .ok_or_else(|| Error::NotFound(format!("spec change {slug:?}")))?;
        let expected: Vec<Uuid> = sqlx::query_scalar(
            "SELECT repo_id FROM (SELECT repo_id FROM spec_change_snapshot WHERE spec_change_id = $1 UNION SELECT repo_id FROM repository_change WHERE spec_change_id = $1) AS target_repos ORDER BY repo_id",
        ).bind(spec_change_id).fetch_all(&mut *tx).await
            .map_err(|e| Error::Other(format!("failed to resolve change target scope: {e}")))?;
        let mut provided: Vec<Uuid> = targets.iter().map(|target| target.target.repo_id.as_uuid()).collect();
        provided.sort_unstable();
        provided.dedup();
        if expected.is_empty() || expected != provided || provided.len() != targets.len() {
            return Err(Error::InvalidInput("restored targets must exactly match the change scope without duplicates".into()));
        }
        for restore in targets {
            let target = &restore.target;
            if !target.target_ref.starts_with("refs/heads/") || target.target_ref.len() == "refs/heads/".len() || target.observed_sha.trim().is_empty() {
                return Err(Error::InvalidInput(format!("invalid restored target for repository {}", target.repo_id)));
            }
            if line_key.starts_with("refs/heads/") && target.target_ref != line_key {
                return Err(Error::InvalidInput(format!("target {} does not match line {line_key}", target.target_ref)));
            }
            let current: Option<(Uuid, String, Option<String>, String)> = sqlx::query_as(
                "SELECT id, ref_name, observed_sha, continuity FROM system_line_binding_generation WHERE line_id = $1 AND repo_id = $2 AND is_current FOR UPDATE",
            ).bind(line_id).bind(target.repo_id.as_uuid()).fetch_optional(&mut *tx).await
                .map_err(|e| Error::Other(format!("failed to inspect the current target generation: {e}")))?;
            if !matches!(current.as_ref(), Some((id, ref_name, Some(sha), state)) if *id == restore.generation_id && ref_name == &target.target_ref && sha == &restore.expected_observed_sha && matches!(state.as_str(), "BROKEN" | "CONTINUOUS")) {
                return Err(Error::Conflict(format!("the target generation for repository {} changed since restoration was checked", target.repo_id)));
            }
            sqlx::query("UPDATE system_line_binding_generation SET observed_sha = $2, continuity = 'CONTINUOUS' WHERE id = $1")
                .bind(restore.generation_id).bind(&target.observed_sha).execute(&mut *tx).await
                .map_err(|e| Error::Other(format!("failed to restore target generation: {e}")))?;
            sqlx::query("INSERT INTO spec_change_target_decision (spec_change_id, line_id, repo_id, actor, reason, observed_sha, decision_kind) VALUES ($1, $2, $3, $4, $5, $6, 'RESTORE') ON CONFLICT (spec_change_id, line_id, repo_id, actor, reason, observed_sha, decision_kind) DO NOTHING")
                .bind(spec_change_id).bind(line_id).bind(target.repo_id.as_uuid()).bind(actor).bind(reason).bind(&target.observed_sha)
                .execute(&mut *tx).await
                .map_err(|e| Error::Other(format!("failed to record target restoration decision: {e}")))?;
        }
        sqlx::query("UPDATE spec_change SET active_target_line_id = $2 WHERE id = $1")
            .bind(spec_change_id).bind(line_id).execute(&mut *tx).await
            .map_err(|e| Error::Other(format!("failed to enable restored target: {e}")))?;
        sqlx::query("UPDATE proposal_adoption_work SET state = 'pending', due_at = now(), lease_until = NULL, attempts = 0, last_error = NULL, updated_at = now() WHERE spec_change_id = $1 AND state = 'blocked'")
            .bind(spec_change_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to wake blocked proposal adoption work after target restoration: {e}")))?;
        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit target restoration: {e}")))
    }

    /// Reads the immutable baseline for one change. This read is intentionally
    /// separate from mutable `repository_change` status (D16).
    pub async fn list_change_snapshots(&self, system_id: Uuid, slug: &str) -> Result<Vec<StoredChangeSnapshot>> {
        self.list_change_snapshots_for_line(system_id, "legacy", slug).await
    }

    pub async fn list_change_merge_request_targets(&self, system_id: Uuid, slug: &str) -> Result<Vec<(RepoId, String)>> {
        type HistoricalTarget = (Uuid, String, Option<Uuid>, bool, bool, bool);
        let rows: Vec<HistoricalTarget> = sqlx::query_as(
            "WITH RECURSIVE target_change AS (SELECT id FROM spec_change WHERE system_id = $1 AND slug = $2 AND line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'legacy')), \
             linked AS (SELECT mr.* FROM merge_request mr WHERE mr.id IN ( \
                 SELECT wr.merge_request_id FROM agent_workspace_repository wr JOIN agent_workspace w ON w.id = wr.workspace_id JOIN target_change c ON c.id = w.spec_change_id WHERE wr.merge_request_id IS NOT NULL \
                 UNION SELECT t.merge_request_id FROM agent_task t JOIN repository_change rc ON rc.id = t.repository_change_id JOIN target_change c ON c.id = rc.spec_change_id WHERE t.merge_request_id IS NOT NULL \
                 UNION SELECT p.merge_request_id FROM agent_provenance p JOIN repository_change rc ON rc.id = p.repository_change_id JOIN target_change c ON c.id = rc.spec_change_id WHERE p.merge_request_id IS NOT NULL)), \
             chain AS ( \
                 SELECT mr.target_repo_id AS root_repo, mr.target_branch, mr.stacked_on_mr_id, ARRAY[mr.id] AS visited, false AS cycle, \
                        (mr.stacked_on_mr_id IS NOT NULL AND mr.source_repo_id <> mr.target_repo_id) AS crosses_repository \
                 FROM linked mr \
                 UNION ALL \
                 SELECT chain.root_repo, parent.target_branch, parent.stacked_on_mr_id, chain.visited || parent.id, parent.id = ANY(chain.visited), \
                        (parent.source_repo_id <> chain.root_repo OR parent.target_repo_id <> chain.root_repo) \
                 FROM chain JOIN merge_request parent ON parent.id = chain.stacked_on_mr_id WHERE NOT chain.cycle) \
             SELECT root_repo, target_branch, stacked_on_mr_id, cycle, crosses_repository, \
                    (stacked_on_mr_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM merge_request parent WHERE parent.id = chain.stacked_on_mr_id)) \
             FROM chain",
        )
        .bind(system_id)
        .bind(slug)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read historical merge-request targets: {e}")))?;
        let mut targets = Vec::new();
        for (repo_id, target_branch, parent, cycle, crosses_repository, missing_parent) in rows {
            if cycle || crosses_repository || missing_parent {
                return Err(Error::Conflict("historical stacked merge-request chain is cyclic, incomplete, or crosses repositories".into()));
            }
            if parent.is_none() {
                targets.push((RepoId::new(repo_id), target_branch));
            }
        }
        Ok(targets)
    }

    pub async fn list_change_snapshots_for_line(&self, system_id: Uuid, line_key: &str, slug: &str) -> Result<Vec<StoredChangeSnapshot>> {
        let rows: Vec<ChangeSnapshotRow> = sqlx::query_as(
            "SELECT s.spec_change_id, s.repo_id, s.base_sha, s.target_ref, s.binding_generation_id, s.taken_at \
             FROM spec_change_snapshot s \
             JOIN spec_change c ON c.id = s.spec_change_id \
             WHERE c.system_id = $1 AND c.slug = $3 AND (c.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $2) OR (c.active_target_line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $2) AND c.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'legacy') AND NOT EXISTS (SELECT 1 FROM spec_change selected WHERE selected.system_id = $1 AND selected.slug = $3 AND selected.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $2)))) ORDER BY s.repo_id",
        )
        .bind(system_id)
        .bind(line_key)
        .bind(slug)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read spec change snapshot: {e}")))?;
        Ok(rows
            .into_iter()
            .map(|row| StoredChangeSnapshot {
                spec_change_id: row.spec_change_id,
                repo_id: RepoId::new(row.repo_id),
                base_sha: row.base_sha,
                target_ref: row.target_ref,
                binding_generation_id: row.binding_generation_id,
                taken_at: row.taken_at,
            })
            .collect())
    }

    /// Advances one repository change by exactly one lifecycle edge. The
    /// explicit transition check prevents an agent from jumping from
    /// PLANNED straight to MERGED and keeps the lifecycle in D15 honest.
    pub async fn advance_repository_change(
        &self,
        system_id: Uuid,
        slug: &str,
        repo_id: RepoId,
        next: RepositoryChangeStatus,
    ) -> Result<StoredRepositoryChange> {
        let row: Option<(Uuid, Uuid, String)> = sqlx::query_as(
            "SELECT rc.id, rc.spec_change_id, rc.status \
             FROM repository_change rc \
             JOIN spec_change c ON c.id = rc.spec_change_id \
             WHERE c.system_id = $1 AND c.slug = $2 AND c.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'legacy') AND rc.repo_id = $3",
        )
        .bind(system_id)
        .bind(slug)
        .bind(repo_id.as_uuid())
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read repository_change before advancing: {e}")))?;
        let Some((id, spec_change_id, current_raw)) = row else {
            return Err(Error::NotFound(format!("repository_change for {slug:?} and repo {repo_id}")));
        };
        let current = RepositoryChangeStatus::from_db_str(&current_raw);
        if !current.can_advance_to(next) {
            return Err(Error::InvalidInput(format!("repository_change cannot advance from {} to {}", current.as_str(), next.as_str())));
        }
        sqlx::query("UPDATE repository_change SET status = $1 WHERE id = $2")
            .bind(next.as_str())
            .bind(id)
            .execute(&self.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to advance repository_change: {e}")))?;
        Ok(StoredRepositoryChange { id, spec_change_id, repo_id, status: next })
    }

    /// Reconciles one repository-change row from durable execution facts.
    ///
    /// The state machine remains monotonic: this method can only take the
    /// legal edges `IN_PROGRESS -> COMPLETED -> VERIFIED -> MERGED`, and it
    /// never guesses that an empty task/artifact/check/MR set is complete.
    /// Reconciliation is idempotent and safe to call after any task, check,
    /// or merge event.
    pub async fn reconcile_repository_change(
        &self,
        system_id: Uuid,
        slug: &str,
        repo_id: RepoId,
    ) -> Result<RepositoryChangeProgress> {
        self.reconcile_repository_change_for_line(system_id, "legacy", slug, repo_id).await
    }

    pub async fn reconcile_repository_change_for_line(
        &self,
        system_id: Uuid,
        line_key: &str,
        slug: &str,
        repo_id: RepoId,
    ) -> Result<RepositoryChangeProgress> {
        type ChangeRow = (Uuid, Uuid, String);
        type CountRow = (i64, i64, i64, i64, i64, i64);
        let mut tx = self.db_pool.begin().await.map_err(|e| Error::Other(format!("failed to start lifecycle reconciliation: {e}")))?;
        let row: Option<ChangeRow> = sqlx::query_as(
            "SELECT rc.id, rc.spec_change_id, rc.status
             FROM repository_change rc
             JOIN spec_change c ON c.id = rc.spec_change_id
             WHERE c.system_id = $1 AND c.slug = $3 AND (c.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $2) OR (c.active_target_line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $2) AND c.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'legacy') AND NOT EXISTS (SELECT 1 FROM spec_change selected WHERE selected.system_id = c.system_id AND selected.slug = c.slug AND selected.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $2)))) AND rc.repo_id = $4
             FOR UPDATE",
        )
        .bind(system_id)
        .bind(line_key)
        .bind(slug)
        .bind(repo_id.as_uuid())
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to load repository_change for reconciliation: {e}")))?;
        let Some((id, spec_change_id, status_raw)) = row else {
            return Err(Error::NotFound(format!("repository_change for {slug:?} and repo {repo_id}")));
        };

        let counts: CountRow = sqlx::query_as(
            "SELECT
                 COUNT(DISTINCT at.id),
                 COUNT(DISTINCT at.id) FILTER (WHERE at.status = 'done'),
                 COUNT(DISTINCT ap.commit_sha) FILTER (WHERE ap.commit_sha IS NOT NULL),
                 COUNT(DISTINCT ap.commit_sha) FILTER (WHERE ap.commit_sha IS NOT NULL AND EXISTS (
                     SELECT 1 FROM mr_status_check check_run
                     WHERE check_run.repo_id = ap.repo_id AND check_run.sha = ap.commit_sha
                       AND check_run.status = 'completed' AND check_run.conclusion = 'success'
                 )),
                 COUNT(DISTINCT ap.merge_request_id) FILTER (WHERE ap.merge_request_id IS NOT NULL),
                 COUNT(DISTINCT ap.merge_request_id) FILTER (WHERE ap.merge_request_id IS NOT NULL AND EXISTS (
                     SELECT 1 FROM merge_request mr
                     WHERE mr.id = ap.merge_request_id AND mr.status = 'merged'
                 ))
             FROM repository_change rc
             LEFT JOIN agent_task at ON at.repository_change_id = rc.id
             LEFT JOIN agent_provenance ap ON ap.repository_change_id = rc.id
             WHERE rc.id = $1",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to count lifecycle facts: {e}")))?;

        let task_count = usize::try_from(counts.0).unwrap_or(usize::MAX);
        let completed_task_count = usize::try_from(counts.1).unwrap_or(usize::MAX);
        let artifact_count = usize::try_from(counts.2).unwrap_or(usize::MAX);
        let verified_artifact_count = usize::try_from(counts.3).unwrap_or(usize::MAX);
        let merge_request_count = usize::try_from(counts.4).unwrap_or(usize::MAX);
        let merged_merge_request_count = usize::try_from(counts.5).unwrap_or(usize::MAX);
        let tasks_complete = task_count > 0 && task_count == completed_task_count;
        let implementation_exists = artifact_count > 0;
        let verification_complete = implementation_exists && artifact_count == verified_artifact_count;
        let merge_complete = verification_complete && merge_request_count > 0 && merge_request_count == merged_merge_request_count;

        let mut status = RepositoryChangeStatus::from_db_str(&status_raw);
        for (next, sufficient) in [
            (RepositoryChangeStatus::Completed, tasks_complete && implementation_exists),
            (RepositoryChangeStatus::Verified, verification_complete),
            (RepositoryChangeStatus::Merged, merge_complete),
        ] {
            if sufficient && status.can_advance_to(next) {
                sqlx::query("UPDATE repository_change SET status = $1 WHERE id = $2")
                    .bind(next.as_str())
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| Error::Other(format!("failed to advance repository_change during reconciliation: {e}")))?;
                status = next;
            }
        }
        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit lifecycle reconciliation: {e}")))?;
        Ok(RepositoryChangeProgress {
            repository_change: StoredRepositoryChange { id, spec_change_id, repo_id, status },
            task_count,
            completed_task_count,
            artifact_count,
            verified_artifact_count,
            merge_request_count,
            merged_merge_request_count,
        })
    }

    /// Adoption consumes the planning/readiness boundary and makes one
    /// implementation repository active. The two legal edges are performed
    /// in one transaction, so callers observe `PLANNED -> IN_PROGRESS` as a
    /// single adoption action while the D15 state machine remains explicit.
    /// Re-adopting an already active repository is idempotent.
    pub async fn mark_repository_change_in_progress(&self, system_id: Uuid, slug: &str, repo_id: RepoId) -> Result<StoredRepositoryChange> {
        let mut tx = self
            .db_pool
            .begin()
            .await
            .map_err(|e| Error::Other(format!("failed to start adoption transaction: {e}")))?;
        let row: Option<(Uuid, Uuid, String)> = sqlx::query_as(
            "SELECT rc.id, rc.spec_change_id, rc.status \
             FROM repository_change rc \
             JOIN spec_change c ON c.id = rc.spec_change_id \
             WHERE c.system_id = $1 AND c.slug = $2 AND c.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'legacy') AND rc.repo_id = $3 \
             FOR UPDATE",
        )
        .bind(system_id)
        .bind(slug)
        .bind(repo_id.as_uuid())
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to lock repository_change for adoption: {e}")))?;
        let Some((id, spec_change_id, current_raw)) = row else {
            return Err(Error::NotFound(format!("repository_change for {slug:?} and repo {repo_id}")));
        };
        let current = RepositoryChangeStatus::from_db_str(&current_raw);
        match current {
            RepositoryChangeStatus::InProgress => {}
            RepositoryChangeStatus::Planned | RepositoryChangeStatus::Ready => {
                if current == RepositoryChangeStatus::Planned {
                    sqlx::query("UPDATE repository_change SET status = 'READY' WHERE id = $1")
                        .bind(id)
                        .execute(&mut *tx)
                        .await
                        .map_err(|e| Error::Other(format!("failed to advance repository_change to READY: {e}")))?;
                }
                sqlx::query("UPDATE repository_change SET status = 'IN_PROGRESS' WHERE id = $1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| Error::Other(format!("failed to advance repository_change to IN_PROGRESS: {e}")))?;
            }
            other => {
                return Err(Error::InvalidInput(format!("repository_change cannot be adopted from {}", other.as_str())));
            }
        }
        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit repository adoption: {e}")))?;
        Ok(StoredRepositoryChange { id, spec_change_id, repo_id, status: RepositoryChangeStatus::InProgress })
    }

    /// `agent-writes-carry-their-trace` (REQ-AGENT-SDD-036): the standing
    /// per-repository `operations` change that ad-hoc agent work -- test
    /// fixes, infra, tooling -- attaches to instead of a fresh
    /// `openspec/changes/<slug>/` directory. Idempotent: one row per
    /// repository, `kind = 'operations'`, no `spec_change_id`, permanently
    /// `IN_PROGRESS` (the `0101` CHECK forbids any other status, so it is
    /// never reported completed or archivable). Invisible to every
    /// System-scoped read (`list_spec_changes`, `list_repository_changes`,
    /// reconciliation) because those all join through `spec_change`.
    pub async fn ensure_operations_change(&self, repo_id: RepoId) -> Result<OperationsChange> {
        sqlx::query(
            "INSERT INTO repository_change (id, repo_id, kind, status) \
             VALUES (gen_random_uuid(), $1, 'operations', 'IN_PROGRESS') \
             ON CONFLICT (repo_id) WHERE kind = 'operations' DO NOTHING",
        )
        .bind(repo_id.as_uuid())
        .execute(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to ensure the operations change: {e}")))?;

        let (id,): (Uuid,) = sqlx::query_as("SELECT id FROM repository_change WHERE repo_id = $1 AND kind = 'operations'")
            .bind(repo_id.as_uuid())
            .fetch_one(&self.db_pool)
            .await
            .map_err(|e| Error::Other(format!("failed to read the operations change: {e}")))?;
        Ok(OperationsChange { id, repo_id })
    }

    /// Every change projected for `system_id`, newest-slug-first is *not*
    /// promised — ordered by `slug` for a stable, boring listing (9b-4 is
    /// expected to add richer ordering/filtering). Delta/task counts come
    /// from one grouped query rather than N+1 round trips. `completed_task_count`
    /// is included so a history list can expose implementation progress
    /// without loading every change's full task list.
    pub async fn get_changes(&self, system_id: Uuid) -> Result<Vec<StoredChangeSummary>> {
        self.get_changes_for_line(system_id, "legacy").await
    }

    pub async fn get_changes_for_line(&self, system_id: Uuid, line_key: &str) -> Result<Vec<StoredChangeSummary>> {
        type ChangeSummaryRow = (Uuid, String, Option<String>, String, Option<DateTime<Utc>>, i64, i64, i64);
        // `t.done` is a one-shot snapshot of the `tasks.md` checkbox taken
        // at import time and never updated afterward -- once a task is
        // adopted (`adopt_spec_change`), its real progress lives in
        // `agent_task.status`, updated live by `claim_task`/`complete_task`.
        // Found live (user-reported, 2026-09-11): a change's own summary
        // kept reporting "0 of 8, not started" while its adopted-task list
        // (sourced from `agent_task` directly, `get_spec_change_tasks`)
        // correctly showed progress -- the two views read different
        // columns for the same fact. A checklist item counts as completed
        // here only once *every* repository it was adopted into reports it
        // `done` (`bool_and`); one never adopted anywhere still counts
        // toward `task_count` but never `completed_task_count`, matching
        // "listed, not yet started" rather than silently vanishing.
        let rows: Vec<ChangeSummaryRow> = sqlx::query_as(
            "SELECT c.repo_id, c.slug, c.title, c.created_from_sha, c.archived_at, \
                    COUNT(DISTINCT d.id), COUNT(DISTINCT t.id), \
                    COUNT(DISTINCT t.id) FILTER (WHERE at_done.all_done) \
             FROM spec_change c \
             LEFT JOIN spec_change_delta d ON d.spec_change_id = c.id \
             LEFT JOIN spec_change_task t ON t.spec_change_id = c.id \
             LEFT JOIN ( \
                 SELECT spec_change_task_id, bool_and(status = 'done') AS all_done \
                 FROM agent_task \
                 WHERE spec_change_task_id IS NOT NULL \
                 GROUP BY spec_change_task_id \
             ) at_done ON at_done.spec_change_task_id = t.id \
             WHERE c.system_id = $1 AND (c.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $2) OR (c.active_target_line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $2) AND c.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'legacy') AND NOT EXISTS (SELECT 1 FROM spec_change selected WHERE selected.system_id = c.system_id AND selected.slug = c.slug AND selected.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $2)))) \
             GROUP BY c.id, c.slug, c.title, c.created_from_sha, c.archived_at \
             ORDER BY c.slug",
        )
        .bind(system_id)
        .bind(line_key)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read spec_change: {e}")))?;

        Ok(rows
            .into_iter()
            .map(|(source_repo_id, slug, title, created_from_sha, archived_at, delta_count, task_count, completed_task_count)| StoredChangeSummary {
                source_repo_id: RepoId::new(source_repo_id),
                slug,
                title,
                created_from_sha,
                archived_at,
                delta_count: delta_count as usize,
                task_count: task_count as usize,
                completed_task_count: completed_task_count as usize,
            })
            .collect())
    }

    /// One change by its slug — **the slug, never an archive directory's
    /// date-prefixed basename** (`0067`'s own migration comment) — with
    /// its deltas and tasks in the source file's own order.
    pub async fn get_change(&self, system_id: Uuid, slug: &str) -> Result<Option<StoredChange>> {
        self.get_change_for_line(system_id, "legacy", slug).await
    }

    pub async fn get_change_for_line(&self, system_id: Uuid, line_key: &str, slug: &str) -> Result<Option<StoredChange>> {
        type ChangeRow = (Uuid, Uuid, Option<String>, Option<String>, String, Option<DateTime<Utc>>, String, Option<serde_json::Value>);
        let Some((id, source_repo_id, title, proposal, created_from_sha, archived_at, change_class, correction)) = sqlx::query_as::<_, ChangeRow>(
            "SELECT c.id, c.repo_id, c.title, c.proposal, c.created_from_sha, c.archived_at, c.change_class, c.correction FROM spec_change c WHERE c.system_id = $1 AND c.slug = $2 AND (c.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $3) OR (c.active_target_line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $3) AND c.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'legacy') AND NOT EXISTS (SELECT 1 FROM spec_change selected WHERE selected.system_id = c.system_id AND selected.slug = c.slug AND selected.line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = $3))))",
        )
        .bind(system_id)
        .bind(slug)
        .bind(line_key)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read spec_change: {e}")))?
        else {
            return Ok(None);
        };

        type DeltaRow = (String, String, String, String, String, i32);
        let delta_rows: Vec<DeltaRow> = sqlx::query_as(
            "SELECT capability_key, requirement_key, operation, name, text, position \
             FROM spec_change_delta WHERE spec_change_id = $1 ORDER BY position",
        )
        .bind(id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read spec_change_delta: {e}")))?;
        let deltas = delta_rows
            .into_iter()
            .map(|(capability_key, requirement_key, operation, name, text, _position)| ChangeDelta {
                capability_key,
                requirement_key,
                operation: ChangeOperation::from_db_str(&operation),
                name,
                text,
            })
            .collect();

        type TaskRow = (Uuid, Option<String>, Option<String>, String, bool, i32);
        // Same fix as `get_changes`'s own `completed_task_count` above:
        // `done` here must reflect live `agent_task.status`, not the
        // one-shot `tasks.md` checkbox snapshot -- this is exactly what
        // fed the detail view's own progress banner
        // (`RepoSpecPage.tsx`'s `doneTasks = detail.tasks.filter(t =>
        // t.done)`), so leaving `t.done` unjoined here would have fixed
        // the list summary while leaving the detail banner still wrong.
        let task_rows: Vec<TaskRow> = sqlx::query_as(
            "SELECT t.id, t.section, t.number, t.text, COALESCE(at_done.all_done, false), t.position \
             FROM spec_change_task t \
             LEFT JOIN ( \
                 SELECT spec_change_task_id, bool_and(status = 'done') AS all_done \
                 FROM agent_task \
                 WHERE spec_change_task_id IS NOT NULL \
                 GROUP BY spec_change_task_id \
             ) at_done ON at_done.spec_change_task_id = t.id \
             WHERE t.spec_change_id = $1 ORDER BY t.position",
        )
        .bind(id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read spec_change_task: {e}")))?;
        let tasks = task_rows
            .into_iter()
            .map(|(task_id, section, number, text, done, _position)| ChangeTask::new(section, number, text, done, Some(task_id)))
            .collect();

        Ok(Some(StoredChange { source_repo_id: RepoId::new(source_repo_id), slug: slug.to_string(), title, proposal, created_from_sha, archived_at, change_class, correction, deltas, tasks }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store_with_repo() -> (SpecStore, RepoId) {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("repo-{repo_id}"))
            .bind(format!("/tmp/{repo_id}"))
            .execute(&pool)
            .await
            .unwrap();
        (SpecStore::new(pool), repo_id)
    }

    /// `spec_source.system_id` is a real FK into `organization`, so any
    /// test exercising a non-`None` `system_id` needs a real row there
    /// first — same helper shape `metadata::system_repository`'s own
    /// tests already use.
    async fn make_system(pool: &sqlx::PgPool) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
            .bind(id)
            .bind(format!("system-{id}"))
            .bind(id.simple().to_string())
            .execute(pool)
            .await
            .unwrap();
        id
    }

    #[tokio::test]
    async fn system_line_identity_is_available_after_the_real_changelog_path() {
        let pool = test_support::ephemeral_db_pool().await;
        let table_exists: bool = sqlx::query_scalar("SELECT to_regclass('public.system_line') IS NOT NULL")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(table_exists, "the registered database schema must contain the persistent system-line identity used by change addresses");
    }

    #[tokio::test]
    async fn system_context_backfill_changeset_is_idempotent() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_system(&pool).await;
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid()).bind(format!("migration-{repo_id}")).bind(format!("/tmp/{repo_id}"))
            .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'source')")
            .bind(repo_id.as_uuid()).bind(system_id).execute(&pool).await.unwrap();
        let change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'legacy-address', 'source')")
            .bind(change_id).bind(system_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("UPDATE spec_change SET historical_target_state = 'UNCERTAIN' WHERE id = $1")
            .bind(change_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change_snapshot (spec_change_id, repo_id, base_sha, taken_at) VALUES ($1, $2, 'shared-sha', now())")
            .bind(change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        let merge_request_id = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, author_subject) VALUES ($1, $2, 'release/2.4', $2, 'feature/legacy', 'historical target', 'migration-test')")
            .bind(merge_request_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        let workspace_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_workspace (id, system_id, spec_change_id, workspace_key, branch_prefix, status, created_by) VALUES ($1, $2, $3, 'old-workspace', 'agent/old', 'READY', 'migration-test')")
            .bind(workspace_id).bind(system_id).bind(change_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO agent_workspace_repository (workspace_id, repository_change_id, repo_id, branch_name, baseline_sha, status, merge_request_id) VALUES ($1, $2, $3, 'agent/old', 'shared-sha', 'CREATED', $4)")
            .bind(workspace_id).bind(Uuid::new_v4()).bind(repo_id.as_uuid()).bind(merge_request_id).execute(&pool).await.unwrap();
        let migration = include_str!("../../../db/changelogs/0252-system-development-context.sql");
        let backfill = test_support::extract_changeset(
            migration,
            "ai-author:0252-system-development-context-backfill",
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(backfill.clone())).execute(&pool).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(backfill)).execute(&pool).await.unwrap();

        let violations: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM spec_change sc LEFT JOIN system_line sl ON sl.id = sc.line_id WHERE sl.id IS NULL",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(violations, 0, "every existing change must retain a line identity after repeated backfill");
        let stored: (Uuid, String, String, String) = sqlx::query_as(
            "SELECT sc.id, sl.line_key, s.base_sha, sc.historical_target_state FROM spec_change sc JOIN system_line sl ON sl.id = sc.line_id JOIN spec_change_snapshot s ON s.spec_change_id = sc.id WHERE sc.id = $1",
        ).bind(change_id).fetch_one(&pool).await.unwrap();
        assert_eq!(stored, (change_id, "legacy".to_owned(), "shared-sha".to_owned(), "UNCERTAIN".to_owned()));
        let evidence_count: i64 = sqlx::query_scalar("SELECT count(*) FROM spec_change_target_evidence WHERE spec_change_id = $1")
            .bind(change_id).fetch_one(&pool).await.unwrap();
        assert_eq!(evidence_count, 2, "the repeated backfill must not duplicate snapshot and workspace evidence");
        let evidence: String = sqlx::query_scalar("SELECT ref_name FROM spec_change_target_evidence WHERE spec_change_id = $1 AND source = 'WORKSPACE'")
            .bind(change_id).fetch_one(&pool).await.unwrap();
        assert_eq!(evidence, "refs/heads/release/2.4");
        let repository_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')")
            .bind(repository_change_id).bind(change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        let task_line_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, text, done, position) VALUES ($1, $2, 'queued work', false, 0)")
            .bind(task_line_id).bind(change_id).execute(&pool).await.unwrap();
        let queued_task = sqlx::query("INSERT INTO agent_task (repo_id, title, author_subject, repository_change_id, spec_change_task_id) VALUES ($1, 'queued work', 'migration-test', $2, $3)")
            .bind(repo_id.as_uuid()).bind(repository_change_id).bind(task_line_id).execute(&pool).await;
        assert!(queued_task.is_err(), "an uncertain historical change cannot enqueue new work through the old task path");
        let queued_run = sqlx::query("INSERT INTO agent_run (id, repo_id, system_id, spec_change_id, subject, token_kind, harness) VALUES ($1, $2, $3, $4, 'migration-test', 'human', 'test')")
            .bind(Uuid::new_v4()).bind(repo_id.as_uuid()).bind(system_id).bind(change_id).execute(&pool).await;
        assert!(queued_run.is_err(), "an uncertain historical change cannot start a queued run through the old run path");
    }

    #[tokio::test]
    async fn legacy_slug_lookup_does_not_cross_into_another_line() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_system(&pool).await;
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid()).bind(format!("line-lookup-{repo_id}")).bind(format!("/tmp/{repo_id}"))
            .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'source')")
            .bind(repo_id.as_uuid()).bind(system_id).execute(&pool).await.unwrap();
        let release_line: Uuid = sqlx::query_scalar("INSERT INTO system_line(system_id, line_key) VALUES ($1, 'refs/heads/release/2.4') RETURNING id")
            .bind(system_id).fetch_one(&pool).await.unwrap();
        let legacy_id = Uuid::new_v4();
        let release_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, proposal, created_from_sha) VALUES ($1, $2, $3, 'same-slug', 'legacy proposal', 'legacy-sha')")
            .bind(legacy_id).bind(system_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change (id, system_id, line_id, repo_id, slug, proposal, created_from_sha) VALUES ($1, $2, $3, $4, 'same-slug', 'release proposal', 'release-sha')")
            .bind(release_id).bind(system_id).bind(release_line).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();

        let store = SpecStore::new(pool);
        let legacy = store.get_change(system_id, "same-slug").await.unwrap().unwrap();
        assert_eq!(legacy.proposal.as_deref(), Some("legacy proposal"));
        assert_eq!(legacy.created_from_sha, "legacy-sha");
        assert_eq!(store.get_changes(system_id).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn snapshot_keeps_its_selected_ref_sha_and_binding_generation() {
        let (store, repo_id) = store_with_repo().await;
        let system_id = make_system(&store.db_pool).await;
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'source')")
            .bind(repo_id.as_uuid()).bind(system_id).execute(&store.db_pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'snapshot-line', 'source')")
            .bind(Uuid::new_v4()).bind(system_id).bind(repo_id.as_uuid()).execute(&store.db_pool).await.unwrap();
        sqlx::query("UPDATE spec_change SET historical_target_state = 'CONFIRMED' WHERE system_id = $1 AND slug = 'snapshot-line'")
            .bind(system_id).execute(&store.db_pool).await.unwrap();

        let input = ChangeSnapshotInput { repo_id, base_sha: "a".repeat(40), target_ref: "refs/heads/master".into(), sources: vec![ChangeSnapshotSourceInput { environment_name: "prod".into(), layer_index: 0, path: "deploy".into(), repo_id, source_ref: "refs/heads/source".into(), sha: "d".repeat(40) }] };
        let first = store.create_change_snapshot(system_id, "legacy", "snapshot-line", std::slice::from_ref(&input)).await.unwrap();
        let repeated = store.create_change_snapshot(system_id, "legacy", "snapshot-line", std::slice::from_ref(&input)).await.unwrap();
        assert_eq!(first, repeated, "retry must preserve the same immutable target and binding generation");
        assert_eq!(first[0].target_ref.as_deref(), Some("refs/heads/master"));
        assert!(first[0].binding_generation_id.is_some());
        let stored_sources: Vec<(String, i32, String, Uuid, String, String)> = sqlx::query_as("SELECT environment_name, layer_index, path, source_repo_id, source_ref, source_sha FROM spec_change_snapshot_source WHERE spec_change_id = $1 AND declaring_repo_id = $2")
            .bind(first[0].spec_change_id).bind(repo_id.as_uuid()).fetch_all(&store.db_pool).await.unwrap();
        assert_eq!(stored_sources, vec![("prod".into(), 0, "deploy".into(), repo_id.as_uuid(), "refs/heads/source".into(), "d".repeat(40))]);
        sqlx::query("UPDATE spec_change_snapshot SET sources_pinned = FALSE WHERE spec_change_id = $1 AND repo_id = $2")
            .bind(first[0].spec_change_id).bind(repo_id.as_uuid()).execute(&store.db_pool).await.unwrap();
        assert!(store.create_change_snapshot(system_id, "legacy", "snapshot-line", std::slice::from_ref(&input)).await.is_err(), "a legacy snapshot cannot acquire newly resolved source SHAs on retry");
        sqlx::query("UPDATE spec_change_snapshot SET sources_pinned = TRUE WHERE spec_change_id = $1 AND repo_id = $2")
            .bind(first[0].spec_change_id).bind(repo_id.as_uuid()).execute(&store.db_pool).await.unwrap();
        let mut changed_sources = input.clone();
        changed_sources.sources[0].sha = "e".repeat(40);
        assert!(store.create_change_snapshot(system_id, "legacy", "snapshot-line", &[changed_sources]).await.is_err(), "a retry cannot replace a pinned source SHA");

        let moved = ChangeSnapshotInput { base_sha: "b".repeat(40), ..input };
        assert!(store.create_change_snapshot(system_id, "legacy", "snapshot-line", &[moved]).await.is_err());
        store.confirm_future_target(system_id, "snapshot-line", "refs/heads/release/2.4", "owner", "continue release line", &[FutureTargetDecisionInput {
            repo_id, target_ref: "refs/heads/release/2.4".into(), observed_sha: "c".repeat(40),
        }]).await.unwrap();
        assert_eq!(store.get_changes_for_line(system_id, "refs/heads/release/2.4").await.unwrap().len(), 1);
        assert!(store.get_change_for_line(system_id, "refs/heads/release/2.4", "snapshot-line").await.unwrap().is_some());
        assert_eq!(store.list_change_snapshots_for_line(system_id, "refs/heads/release/2.4", "snapshot-line").await.unwrap()[0], first[0]);
        let count_before_repeat: i64 = sqlx::query_scalar("SELECT count(*) FROM system_line_binding_generation WHERE repo_id = $1")
            .bind(repo_id.as_uuid()).fetch_one(&store.db_pool).await.unwrap();
        store.confirm_future_target(system_id, "snapshot-line", "refs/heads/release/2.4", "owner", "continue release line", &[FutureTargetDecisionInput {
            repo_id, target_ref: "refs/heads/release/2.4".into(), observed_sha: "c".repeat(40),
        }]).await.unwrap();
        let count_after_repeat: i64 = sqlx::query_scalar("SELECT count(*) FROM system_line_binding_generation WHERE repo_id = $1")
            .bind(repo_id.as_uuid()).fetch_one(&store.db_pool).await.unwrap();
        assert_eq!(count_after_repeat, count_before_repeat, "repeating owner confirmation must not create another generation");
        let (release_generation, previous_sha): (Uuid, String) = sqlx::query_as("SELECT id, observed_sha FROM system_line_binding_generation WHERE line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'refs/heads/release/2.4') AND repo_id = $2 AND is_current")
            .bind(system_id).bind(repo_id.as_uuid()).fetch_one(&store.db_pool).await.unwrap();
        sqlx::query("UPDATE system_line_binding_generation SET continuity = 'BROKEN' WHERE line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'refs/heads/release/2.4') AND repo_id = $2 AND is_current")
            .bind(system_id).bind(repo_id.as_uuid()).execute(&store.db_pool).await.unwrap();
        store.restore_binding_generation(system_id, "snapshot-line", "refs/heads/release/2.4", "owner", "continue release line", &[BindingRestoreDecisionInput {
            target: FutureTargetDecisionInput { repo_id, target_ref: "refs/heads/release/2.4".into(), observed_sha: "c".repeat(40) },
            generation_id: release_generation,
            expected_observed_sha: previous_sha,
        }]).await.unwrap();
        let (restored_generation, continuity): (Uuid, String) = sqlx::query_as("SELECT id, continuity FROM system_line_binding_generation WHERE line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'refs/heads/release/2.4') AND repo_id = $2 AND is_current")
            .bind(system_id).bind(repo_id.as_uuid()).fetch_one(&store.db_pool).await.unwrap();
        assert_eq!(restored_generation, release_generation, "restoring keeps the generation identity");
        assert_eq!(continuity, "CONTINUOUS");
        sqlx::query("UPDATE system_line_binding_generation SET continuity = 'BROKEN' WHERE id = $1")
            .bind(release_generation).execute(&store.db_pool).await.unwrap();
        store.confirm_future_target(system_id, "snapshot-line", "refs/heads/release/2.4", "owner", "reconfirm recreated release line", &[FutureTargetDecisionInput {
            repo_id, target_ref: "refs/heads/release/2.4".into(), observed_sha: "c".repeat(40),
        }]).await.unwrap();
        let (current_generation, continuity): (Uuid, String) = sqlx::query_as("SELECT id, continuity FROM system_line_binding_generation WHERE line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'refs/heads/release/2.4') AND repo_id = $2 AND is_current")
            .bind(system_id).bind(repo_id.as_uuid()).fetch_one(&store.db_pool).await.unwrap();
        assert_ne!(Some(current_generation), first[0].binding_generation_id, "owner confirmation opens a new generation instead of reviving the snapshot's generation");
        assert_eq!(continuity, "CONTINUOUS");
        let decisions: Vec<String> = sqlx::query_scalar("SELECT DISTINCT decision_kind FROM spec_change_target_decision WHERE spec_change_id = (SELECT id FROM spec_change WHERE system_id = $1 AND slug = 'snapshot-line' AND line_id = (SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'legacy')) ORDER BY decision_kind")
            .bind(system_id).fetch_all(&store.db_pool).await.unwrap();
        assert_eq!(decisions, vec!["NEW_GENERATION", "RESTORE"]);
        assert_eq!(store.list_change_snapshots(system_id, "snapshot-line").await.unwrap()[0], first[0], "new generation must not rebind the immutable snapshot");
        assert!(store.create_change_snapshot(system_id, "legacy", "snapshot-line", &[ChangeSnapshotInput {
            repo_id, base_sha: "c".repeat(40), target_ref: "refs/heads/release/2.4".into(), sources: vec![],
        }]).await.is_err(), "future target confirmation must not rewrite the original snapshot");
        assert_eq!(store.list_change_snapshots(system_id, "snapshot-line").await.unwrap()[0], first[0]);
    }

    fn stable(id: &str) -> RequirementId {
        RequirementId::Stable(id.to_string())
    }

    fn sample_capabilities() -> Vec<Capability> {
        vec![
            Capability {
                id: "release".to_string(),
                title: Some("Release Management".to_string()),
                purpose: Some("Govern how changes reach production.".to_string()),
                requirements: vec![Requirement {
                    id: stable("REQ-REL-001"),
                    name: "Releases are tagged".to_string(),
                    text: "Every release MUST carry an immutable tag.".to_string(),
                    scenarios: vec![
                        Scenario { name: "A release is cut".to_string(), text: "- **WHEN** a release is cut\n- **THEN** a tag is created".to_string(), id: "PROV-SCEN-REQ-REL-001-a-release-is-cut".to_string() },
                        Scenario { name: "A tag already exists".to_string(), text: "- **WHEN** the tag exists\n- **THEN** the release is rejected".to_string(), id: "PROV-SCEN-REQ-REL-001-a-tag-already-exists".to_string() },
                    ],
                }],
                findings: vec![],
            },
            Capability {
                id: "billing".to_string(),
                title: Some("Billing".to_string()),
                purpose: None,
                requirements: vec![Requirement {
                    id: stable("REQ-BIL-001"),
                    name: "Charges are idempotent".to_string(),
                    text: "A retried charge MUST NOT double-bill.".to_string(),
                    scenarios: vec![],
                }],
                findings: vec![Finding {
                    kind: FindingKind::MissingId,
                    requirement: Some("Refunds settle within 24h".to_string()),
                    detail: "no `<!-- id: -->` comment; projected under the provisional key PROV-BILLING-REFUNDS-SETTLE-WITHIN-24H".to_string(),
                }],
            },
        ]
    }

    #[tokio::test]
    async fn an_empty_stored_scenario_id_resolves_to_the_deterministic_provisional_id() {
        // CAG REQ-CAG-003, historical/mixed-version compatibility: a row written before the `scenario_id` column (or by a
        // caller that supplies no id) reads back as its deterministic provisional id, so an old scenario keeps its
        // identity without the migration rewriting the row.
        let (store, repo_id) = store_with_repo().await;
        let system_id = make_system(&store.db_pool).await;
        let capability = Capability {
            id: "historical".to_string(),
            title: None,
            purpose: None,
            requirements: vec![Requirement {
                id: stable("REQ-HIST-001"),
                name: "Old rule".to_string(),
                text: "It MUST stay.".to_string(),
                scenarios: vec![Scenario { name: "Old scenario".to_string(), text: "- **WHEN** a\n- **THEN** b".to_string(), id: String::new() }],
            }],
            findings: vec![],
        };
        store.replace_specs(repo_id, Some(system_id), SpecScope::System, "sha", &[capability]).await.unwrap();
        let stored = store.get_specs(repo_id).await.unwrap().expect("a projection exists");
        assert_eq!(
            stored.capabilities[0].requirements[0].scenarios[0].id,
            "PROV-SCEN-REQ-HIST-001-old-scenario",
            "an empty stored id resolves to the deterministic provisional id"
        );
    }

    #[tokio::test]
    async fn a_conflicting_reallocation_of_a_scenario_id_is_refused() {
        // CAG REQ-CAG-003: once a provisional id was allocated a stable token, a re-import that would silently map it to a
        // different token is diagnosed, not overwritten.
        let (store, repo_id) = store_with_repo().await;
        let system_id = make_system(&store.db_pool).await;
        let capability = |allocated: &str| Capability {
            id: "c".to_string(),
            title: None,
            purpose: None,
            findings: vec![],
            requirements: vec![Requirement {
                id: stable("REQ-X-001"),
                name: "R".to_string(),
                text: "It MUST.".to_string(),
                scenarios: vec![Scenario { name: "S".to_string(), text: format!("<!-- scenario-id: {allocated} -->\n- **WHEN** a"), id: allocated.to_string() }],
            }],
        };
        store.replace_specs(repo_id, Some(system_id), SpecScope::System, "sha1", &[capability("SC-1")]).await.unwrap();
        let error = store
            .replace_specs(repo_id, Some(system_id), SpecScope::System, "sha2", &[capability("SC-2")])
            .await
            .expect_err("a conflicting re-allocation is diagnosed, not silently applied");
        assert!(error.to_string().contains("ambiguous scenario re-allocation"), "{error}");
    }

    #[tokio::test]
    async fn the_scenario_identity_round_trips_parser_projection() {
        let (store, repo_id) = store_with_repo().await;
        let system_id = make_system(&store.db_pool).await;
        let document = "## Requirements\n\n### Requirement: R\n<!-- id: REQ-RT-001 -->\nIt MUST.\n\n#### Scenario: Allocated\n<!-- scenario-id: SC-RT -->\n- **WHEN** a\n\n#### Scenario: Provisional\n- **WHEN** b\n";
        let capability = crate::parse("cap", document).expect("parses");
        let expected: Vec<String> = capability.requirements[0].scenarios.iter().map(|s| s.id.clone()).collect();
        store.replace_specs(repo_id, Some(system_id), SpecScope::System, "sha-rt", std::slice::from_ref(&capability)).await.unwrap();
        let stored = store.get_specs(repo_id).await.unwrap().expect("a projection exists");
        let round = &stored.capabilities[0].requirements[0].scenarios;
        let got: Vec<String> = round.iter().map(|s| s.id.clone()).collect();
        assert_eq!(got, expected, "parser→projection keeps the same canonical ids");
        assert_eq!(got, vec!["SC-RT".to_string(), "PROV-SCEN-REQ-RT-001-provisional".to_string()]);
        assert!(round[0].text.contains("<!-- scenario-id: SC-RT -->"), "render/archive preserve the allocated token verbatim in the text: {}", round[0].text);
    }

    #[tokio::test]
    async fn current_source_sha_on_a_repo_that_never_imported_is_none() {
        let (store, repo_id) = store_with_repo().await;
        assert!(store.current_source_sha(repo_id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn get_specs_on_a_repo_that_never_declared_one_is_none() {
        let (store, repo_id) = store_with_repo().await;
        assert!(store.get_specs(repo_id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn get_specs_round_trips_a_replaced_projection_exactly() {
        let (store, repo_id) = store_with_repo().await;
        let system_id = make_system(&store.db_pool).await;
        let capabilities = sample_capabilities();

        store.replace_specs(repo_id, Some(system_id), SpecScope::System, "sha1", &capabilities).await.unwrap();

        let stored = store.get_specs(repo_id).await.unwrap().expect("a row must exist after replace_specs");
        assert_eq!(stored.system_id, Some(system_id));
        assert_eq!(stored.scope, SpecScope::System);
        assert_eq!(stored.source_sha, "sha1");
        assert_eq!(stored.last_good_sha, Some("sha1".to_string()));
        assert!(stored.parse_error.is_none());

        // Capabilities/requirements/scenarios round-trip exactly, except
        // each capability's own `findings` — the schema tracks findings
        // per repo, not per capability (see `StoredSpecs`'s own doc).
        let expected_capabilities: Vec<Capability> =
            capabilities.into_iter().map(|c| Capability { findings: vec![], ..c }).collect();
        assert_eq!(stored.capabilities, expected_capabilities, "a round trip through Postgres must reproduce the exact capabilities that were stored");
        assert_eq!(
            stored.findings,
            vec![Finding {
                kind: FindingKind::MissingId,
                requirement: Some("Refunds settle within 24h".to_string()),
                detail: "no `<!-- id: -->` comment; projected under the provisional key PROV-BILLING-REFUNDS-SETTLE-WITHIN-24H".to_string(),
            }],
            "findings are flattened onto the repo-level projection"
        );
    }

    /// User-reported (2026-09-10): a real deployment read back
    /// `scope: "SYSTEM"` alongside `system_id: null` from `GET
    /// /repos/{id}/spec` — an impossible combination this module's own
    /// callers already had to be warned about but that nothing actually
    /// corrected. Reachable whenever the organization `system_id` once
    /// pointed at is deleted: `spec_source.system_id` is `ON DELETE SET
    /// NULL`, but `scope` is a plain column with no trigger tying it back,
    /// so it is left stuck at the stale value until the next real push
    /// re-derives both together. `crates/metadata::organization`'s own
    /// `delete_organization` now refuses to delete a System still
    /// registered to a repository, so this state should no longer be
    /// *newly* reachable — but a row already in it (from before that
    /// fix, or from any other path that clears `system_id`) must still
    /// read back consistently rather than lying to every caller.
    #[tokio::test]
    async fn get_specs_normalizes_scope_to_repository_when_system_id_is_null() {
        let (store, repo_id) = store_with_repo().await;
        let system_id = make_system(&store.db_pool).await;
        store.replace_specs(repo_id, Some(system_id), SpecScope::System, "sha1", &sample_capabilities()).await.unwrap();

        // The exact effect `ON DELETE SET NULL` has on `spec_source.system_id`
        // when the referenced organization is deleted -- applied directly
        // here (rather than via a real `delete_organization` call, which the
        // sibling fix now refuses) to prove this store's own read path
        // tolerates the row ending up this way regardless of how.
        sqlx::query("UPDATE spec_source SET system_id = NULL WHERE repo_id = $1").bind(repo_id.as_uuid()).execute(&store.db_pool).await.unwrap();

        let stored = store.get_specs(repo_id).await.unwrap().expect("the row itself must survive -- only its system_id/scope are inconsistent");
        assert_eq!(stored.system_id, None);
        assert_eq!(stored.scope, SpecScope::Repository, "scope must be normalized to match the real system_id, not left at the stale SYSTEM value");
        // No live `system_repository` row exists either (the same org
        // deletion that cleared `system_id` also cascades that table) --
        // both sides genuinely agree there is no System, so this is not
        // "stale," it is consistently absent.
        assert!(!stored.system_registration_out_of_date, "nothing to reconcile against once system_repository is gone too");
        // Everything else -- the actual content -- must be completely
        // unaffected by the normalization.
        assert_eq!(stored.capabilities.len(), 2);
    }

    /// User-reported (2026-09-10): "было много действий [re-registering
    /// which System this repository belongs to] ... в итоге произошла
    /// путаница" -- unlike the null-`system_id` case above, this is the
    /// case where `system_id` is a real, valid, non-null value that is
    /// simply *wrong*: the repository was re-registered to a different
    /// System after the last successful push, and nothing re-derives the
    /// stored projection without a fresh one. Reading the spec then shows
    /// real content, no error, no "no System" state -- just a change
    /// history silently associated with a System the repository no
    /// longer belongs to.
    #[tokio::test]
    async fn get_specs_flags_a_system_id_that_no_longer_matches_the_live_registration() {
        let (store, repo_id) = store_with_repo().await;
        let original_system = make_system(&store.db_pool).await;
        let new_system = make_system(&store.db_pool).await;

        // The real registration a push would have seen at the time --
        // without this row, `replace_specs` below and `system_repository`
        // would already disagree before the test even gets to the part it
        // means to exercise.
        sqlx::query("INSERT INTO system_repository (system_id, repo_id, role, created_at) VALUES ($1, $2, 'SPEC', now())")
            .bind(original_system)
            .bind(repo_id.as_uuid())
            .execute(&store.db_pool)
            .await
            .unwrap();

        // The push that happened while this repo was registered to
        // `original_system` -- `spec_source.system_id` reflects that
        // snapshot forever, until another push happens.
        store.replace_specs(repo_id, Some(original_system), SpecScope::System, "sha1", &sample_capabilities()).await.unwrap();
        let stored = store.get_specs(repo_id).await.unwrap().unwrap();
        assert!(!stored.system_registration_out_of_date, "must not be flagged stale before anything has changed");

        // The re-registration: unregister from the original System,
        // register to the new one -- no new push happens.
        sqlx::query("DELETE FROM system_repository WHERE system_id = $1 AND repo_id = $2").bind(original_system).bind(repo_id.as_uuid()).execute(&store.db_pool).await.unwrap();
        sqlx::query("INSERT INTO system_repository (system_id, repo_id, role, created_at) VALUES ($1, $2, 'SPEC', now())")
            .bind(new_system)
            .bind(repo_id.as_uuid())
            .execute(&store.db_pool)
            .await
            .unwrap();

        let stored = store.get_specs(repo_id).await.unwrap().unwrap();
        assert_eq!(stored.system_id, Some(original_system), "the stored projection must not silently jump to the new System on its own -- only a real push may change it");
        assert!(stored.system_registration_out_of_date, "the live registration has moved on; this must now read as stale");
        assert_eq!(stored.capabilities.len(), 2, "the content itself is untouched -- only the staleness flag changes");

        // A real push re-derives both together and clears the flag.
        store.replace_specs(repo_id, Some(new_system), SpecScope::System, "sha2", &sample_capabilities()).await.unwrap();
        let refreshed = store.get_specs(repo_id).await.unwrap().unwrap();
        assert_eq!(refreshed.system_id, Some(new_system));
        assert!(!refreshed.system_registration_out_of_date, "a fresh push must clear the staleness flag");
    }

    /// The DoD this task exists for, verified by breaking it rather than
    /// assumed (`IMPLEMENTATION_PRINCIPLES.md` DoD #2): a push of a good
    /// spec, followed by a push of a *broken* one (in real usage: a
    /// duplicate requirement id across two capabilities, which
    /// `crate::check_unique_ids` rejects before this store is ever
    /// called), must leave the previous good projection completely
    /// intact — the error is recorded, nothing is wiped.
    #[tokio::test]
    async fn a_broken_reimport_records_the_error_and_leaves_the_last_good_projection_intact() {
        let (store, repo_id) = store_with_repo().await;
        let system_id = make_system(&store.db_pool).await;
        let good_capabilities = sample_capabilities();

        store.replace_specs(repo_id, Some(system_id), SpecScope::System, "sha-good", &good_capabilities).await.unwrap();
        let after_good = store.get_specs(repo_id).await.unwrap().expect("row exists after a good import");

        // The next push carries a spec tree `check_unique_ids` rejected
        // (REQ-REL-001 claimed by two capabilities) — the caller (9a-5)
        // never calls `replace_specs` for it, only `record_import_error`.
        store
            .record_import_error(
                repo_id,
                Some(system_id),
                SpecScope::System,
                "sha-broken",
                "requirement id REQ-REL-001 is claimed by both \"release\" and \"other\"",
            )
            .await
            .unwrap();

        let after_broken = store.get_specs(repo_id).await.unwrap().expect("row still exists after a failed import");
        assert_eq!(after_broken.source_sha, "sha-broken", "source_sha advances even on a failed import");
        assert_eq!(after_broken.last_good_sha, Some("sha-good".to_string()), "last_good_sha must not move");
        assert_eq!(
            after_broken.parse_error,
            Some("requirement id REQ-REL-001 is claimed by both \"release\" and \"other\"".to_string())
        );
        assert_eq!(after_broken.capabilities, after_good.capabilities, "every capability/requirement/scenario row from the last good import must survive untouched");
        assert_eq!(after_broken.findings, after_good.findings, "findings from the last good import must survive untouched too");

        // current_source_sha reflects the latest attempt, good or not --
        // this is what lets a caller skip a byte-identical reimport.
        assert_eq!(store.current_source_sha(repo_id).await.unwrap(), Some("sha-broken".to_string()));
    }

    #[tokio::test]
    async fn record_import_error_on_a_first_ever_failed_import_leaves_last_good_sha_none() {
        let (store, repo_id) = store_with_repo().await;
        store.record_import_error(repo_id, None, SpecScope::Repository, "bad-sha", "capability directory is not a usable id").await.unwrap();

        let stored = store.get_specs(repo_id).await.unwrap().expect("a first-ever failed import still leaves a row");
        assert_eq!(stored.source_sha, "bad-sha");
        assert!(stored.last_good_sha.is_none());
        assert_eq!(stored.parse_error, Some("capability directory is not a usable id".to_string()));
        assert!(stored.capabilities.is_empty());
        assert!(stored.findings.is_empty());
    }

    /// D5 as a database guarantee (this migration's own header comment):
    /// two capabilities of the same repo cannot claim the same
    /// `requirement_key`, even bypassing `crate::check_unique_ids`
    /// entirely by inserting both capabilities in the same
    /// `replace_specs` call.
    #[tokio::test]
    async fn replace_specs_rejects_a_duplicate_requirement_key_across_two_capabilities() {
        let (store, repo_id) = store_with_repo().await;
        let duplicating = vec![
            Capability {
                id: "one".to_string(),
                title: None,
                purpose: None,
                requirements: vec![Requirement { id: stable("REQ-DUP-001"), name: "First".to_string(), text: "text".to_string(), scenarios: vec![] }],
                findings: vec![],
            },
            Capability {
                id: "two".to_string(),
                title: None,
                purpose: None,
                requirements: vec![Requirement { id: stable("REQ-DUP-001"), name: "Second".to_string(), text: "text".to_string(), scenarios: vec![] }],
                findings: vec![],
            },
        ];

        let err = store.replace_specs(repo_id, None, SpecScope::Repository, "sha1", &duplicating).await.unwrap_err();
        let message = err.to_string();
        assert!(message.contains("REQ-DUP-001") || message.to_lowercase().contains("duplicate") || message.to_lowercase().contains("unique"), "unexpected error: {message}");
    }

    // -----------------------------------------------------------------
    // Task 9a-6: id allocation (`spec_requirement_id_allocation`, `0066`).
    // -----------------------------------------------------------------

    #[tokio::test]
    async fn allocate_requirement_ids_starts_at_1_and_increments_sequentially() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_system(&pool).await;
        let store = SpecStore::new(pool);

        let first = store.allocate_requirement_ids(system_id, "REL", 1).await.unwrap();
        assert_eq!(first, vec!["REQ-REL-001".to_string()]);

        let second = store.allocate_requirement_ids(system_id, "REL", 1).await.unwrap();
        assert_eq!(second, vec!["REQ-REL-002".to_string()]);
    }

    #[tokio::test]
    async fn allocate_requirement_ids_returns_count_consecutive_ids_in_one_call() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_system(&pool).await;
        let store = SpecStore::new(pool);

        let batch = store.allocate_requirement_ids(system_id, "REL", 5).await.unwrap();
        assert_eq!(
            batch,
            vec!["REQ-REL-001".to_string(), "REQ-REL-002".to_string(), "REQ-REL-003".to_string(), "REQ-REL-004".to_string(), "REQ-REL-005".to_string()]
        );

        // The next call, of any size, continues right after the batch.
        let next = store.allocate_requirement_ids(system_id, "REL", 1).await.unwrap();
        assert_eq!(next, vec!["REQ-REL-006".to_string()]);
    }

    // Owner-approved repair 2026-12-10 (backlog: allocator can issue ids already
    // occupied by accepted but not yet consolidated changes): once the counter row
    // exists, the seed branch never runs again, so ids consolidated into the
    // projection above the counter come back as "new" allocations. The allocator
    // must skip occupied keys no matter how the counter row got there.
    #[tokio::test]
    async fn allocate_requirement_ids_skips_ids_occupied_by_a_projection_that_grew_past_the_counter() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_system(&pool).await;
        let (store, repo_id) = store_with_repo().await;

        // The counter starts below the projection, exactly like the observed CAG
        // case: REQ-CAG-001..008 were consolidated while the counter sat at 3.
        store.allocate_requirement_ids(system_id, "REL", 3).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'REPOSITORY', 'sha') ON CONFLICT (repo_id) DO UPDATE SET system_id = EXCLUDED.system_id")
            .bind(repo_id.as_uuid())
            .bind(system_id)
            .execute(&pool)
            .await
            .unwrap();
        let capability_id = uuid::Uuid::new_v4();
        sqlx::query("INSERT INTO spec_capability (id, repo_id, capability_key, title, position) VALUES ($1, $2, 'rel', 'Rel', 0)")
            .bind(capability_id)
            .bind(repo_id.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        for (n, key) in ["REQ-REL-004", "REQ-REL-005", "REQ-REL-008"].iter().enumerate() {
            sqlx::query("INSERT INTO spec_requirement (id, capability_id, repo_id, requirement_key, is_stable, name, text, position) VALUES ($1, $2, $3, $4, true, 'n', 't', $5)")
                .bind(uuid::Uuid::new_v4())
                .bind(capability_id)
                .bind(repo_id.as_uuid())
                .bind(key)
                .bind(n as i32)
                .execute(&pool)
                .await
                .unwrap();
        }

        // The counter sits at 3; the projection occupies 004, 005 and 008, and an
        // accepted-but-not-consolidated delta occupies 012 (the observed CAG
        // shape). Both next batches must land on free numbers only.
        sqlx::query("INSERT INTO system_line (id, system_id, line_key) VALUES ($1, $2, 'main')")
            .bind(uuid::Uuid::new_v4())
            .bind(system_id)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha, line_id) VALUES ($1, $2, $3, 'rel-followup', 'sha', (SELECT id FROM system_line WHERE system_id=$2))")
            .bind(uuid::Uuid::new_v4())
            .bind(system_id)
            .bind(repo_id.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO spec_change_delta (id, spec_change_id, capability_key, requirement_key, operation, name, text, position) VALUES ($1, (SELECT id FROM spec_change WHERE slug='rel-followup'), 'rel', 'REQ-REL-012', 'ADDED', 'n', 't', 0)")
            .bind(uuid::Uuid::new_v4())
            .execute(&pool)
            .await
            .unwrap();
        let first = store.allocate_requirement_ids(system_id, "REL", 2).await.unwrap();
        assert_eq!(first, vec!["REQ-REL-006".to_string(), "REQ-REL-007".to_string()]);
        let second = store.allocate_requirement_ids(system_id, "REL", 2).await.unwrap();
        // 009 lands inside the counter window above the floor; the free-but-skipped
        // gap is legal (gaps are expected, ids are never reclaimed). 012 is held by
        // the unconsolidated delta and is skipped the same way.
        assert_eq!(second, vec!["REQ-REL-010".to_string(), "REQ-REL-011".to_string()]);
        let third = store.allocate_requirement_ids(system_id, "REL", 2).await.unwrap();
        assert_eq!(third, vec!["REQ-REL-014".to_string(), "REQ-REL-015".to_string()]);
    }

    #[tokio::test]
    async fn an_id_is_issued_only_up_to_what_was_allocated_for_its_own_prefix_and_system() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_system(&pool).await;
        let other_system = make_system(&pool).await;
        let store = SpecStore::new(pool);
        store.allocate_requirement_ids(system_id, "ABC", 3).await.unwrap();

        for issued in ["REQ-ABC-001", "REQ-ABC-002", "REQ-ABC-003"] {
            assert!(store.requirement_id_issued(system_id, issued).await.unwrap(), "{issued} was handed out");
        }
        assert!(!store.requirement_id_issued(system_id, "REQ-ABC-004").await.unwrap(), "one past the counter was never handed out");
        assert!(!store.requirement_id_issued(system_id, "REQ-XYZ-001").await.unwrap(), "another prefix");
        assert!(!store.requirement_id_issued(other_system, "REQ-ABC-001").await.unwrap(), "another System");
        assert!(!store.requirement_id_issued(system_id, "not-an-id").await.unwrap());
        assert!(!store.requirement_id_issued(system_id, "REQ-ABC-999").await.unwrap());
    }

    #[tokio::test]
    async fn an_id_already_in_the_systems_projection_counts_as_issued_even_with_no_allocation() {
        let (store, repo_id) = store_with_repo().await;
        let system_id = make_system(&store.db_pool).await;
        let capability = Capability {
            id: "old".to_string(),
            title: None,
            purpose: None,
            requirements: vec![Requirement { id: stable("REQ-OLD-007"), name: "Hand written".to_string(), text: "text".to_string(), scenarios: vec![] }],
            findings: vec![],
        };
        store.replace_specs(repo_id, Some(system_id), SpecScope::System, "sha1", &[capability]).await.unwrap();
        assert!(store.requirement_id_issued(system_id, "REQ-OLD-007").await.unwrap());
        assert!(!store.requirement_id_issued(system_id, "REQ-OLD-008").await.unwrap());
    }

    #[tokio::test]
    async fn allocate_requirement_ids_grows_past_three_digits_without_truncating() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_system(&pool).await;
        let store = SpecStore::new(pool);

        // Fast-forward the counter directly rather than looping 998 real
        // allocations -- what's under test is the formatting at the
        // rollover, not the loop itself. `next_number = 998` means 998
        // ids have already been allocated (REQ-REL-001..REQ-REL-998), so
        // the next allocation must start at 999.
        sqlx::query("INSERT INTO spec_requirement_id_allocation (system_id, prefix, next_number) VALUES ($1, 'REL', 998)")
            .bind(system_id)
            .execute(&store.db_pool)
            .await
            .unwrap();

        let ids = store.allocate_requirement_ids(system_id, "REL", 2).await.unwrap();
        assert_eq!(ids, vec!["REQ-REL-999".to_string(), "REQ-REL-1000".to_string()]);
    }

    #[tokio::test]
    async fn allocate_requirement_ids_is_scoped_independently_per_prefix() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_system(&pool).await;
        let store = SpecStore::new(pool);

        let rel = store.allocate_requirement_ids(system_id, "REL", 1).await.unwrap();
        let bil = store.allocate_requirement_ids(system_id, "BIL", 1).await.unwrap();
        assert_eq!(rel, vec!["REQ-REL-001".to_string()]);
        assert_eq!(bil, vec!["REQ-BIL-001".to_string()], "a different prefix on the same System starts its own sequence at 1");
    }

    /// **The seeding rule, stated in this method's own doc**: the first
    /// allocation for a `(system_id, prefix)` must start above any id
    /// already present in the System's *projection* — a real System's
    /// spec repository may carry hand-written ids that predate this
    /// endpoint entirely. Broken deliberately and watched fail: see
    /// `tasks/phase-9-context.md`'s 9a-6 section for the transcript.
    #[tokio::test]
    async fn first_allocation_seeds_above_an_id_already_present_in_the_projection() {
        let (store, repo_id) = store_with_repo().await;
        let system_id = make_system(&store.db_pool).await;

        let existing = vec![Capability {
            id: "release".to_string(),
            title: None,
            purpose: None,
            requirements: vec![Requirement { id: stable("REQ-REL-005"), name: "Hand-written".to_string(), text: "text".to_string(), scenarios: vec![] }],
            findings: vec![],
        }];
        store.replace_specs(repo_id, Some(system_id), SpecScope::System, "sha1", &existing).await.unwrap();

        // This is the very first call to `allocate_requirement_ids` for
        // this (system_id, "REL") pair -- nothing has ever been written
        // to `spec_requirement_id_allocation` for it.
        let allocated = store.allocate_requirement_ids(system_id, "REL", 1).await.unwrap();
        assert_eq!(allocated, vec!["REQ-REL-006".to_string()], "the seed must start above REQ-REL-005, which already exists in the projection");
    }

    /// A prefix that shares no requirements with an existing projection
    /// still seeds independently at 1, even when *other* prefixes in the
    /// same System's projection have high numbers -- the seed query is
    /// scoped to the exact prefix, not the System as a whole.
    #[tokio::test]
    async fn seeding_is_scoped_to_the_exact_prefix_not_the_whole_system() {
        let (store, repo_id) = store_with_repo().await;
        let system_id = make_system(&store.db_pool).await;

        let existing = vec![Capability {
            id: "release".to_string(),
            title: None,
            purpose: None,
            requirements: vec![Requirement { id: stable("REQ-REL-050"), name: "Hand-written".to_string(), text: "text".to_string(), scenarios: vec![] }],
            findings: vec![],
        }];
        store.replace_specs(repo_id, Some(system_id), SpecScope::System, "sha1", &existing).await.unwrap();

        let allocated = store.allocate_requirement_ids(system_id, "BIL", 1).await.unwrap();
        assert_eq!(allocated, vec!["REQ-BIL-001".to_string()]);
    }

    /// **The concurrency property this whole task exists for.** Many
    /// simultaneous allocations against a real, shared Postgres pool must
    /// never produce the same id twice -- the same "prove it against the
    /// real database, not by reasoning about it" discipline
    /// `lease.rs::exactly_one_of_many_concurrent_claimants_wins` already
    /// established. Broken deliberately (atomic upsert swapped for a
    /// SELECT-then-UPDATE) and watched fail: see `tasks/phase-9-context.md`'s
    /// 9a-6 section for the transcript.
    #[tokio::test]
    async fn many_concurrent_allocations_never_collide() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_system(&pool).await;

        let mut handles = Vec::new();
        for _ in 0..40 {
            let pool = pool.clone();
            handles.push(tokio::spawn(async move {
                let store = SpecStore::new(pool);
                store.allocate_requirement_ids(system_id, "REL", 1).await.unwrap()
            }));
        }

        let mut all_ids = Vec::with_capacity(handles.len());
        for h in handles {
            all_ids.extend(h.await.unwrap());
        }

        assert_eq!(all_ids.len(), 40);
        let unique: std::collections::HashSet<&String> = all_ids.iter().collect();
        assert_eq!(unique.len(), 40, "40 concurrent allocations must yield 40 distinct ids, got duplicates: {all_ids:?}");
    }

    /// The other half of task 9a-6's own DoD note (item 5): a freshly
    /// allocated id must round-trip through the *real* parser as
    /// [`RequirementId::Stable`] -- exercising `crate::parser::parse`
    /// itself, not a re-implementation of its `STABLE_ID` regex (`§4b`),
    /// which is the one check that keeps allocation and parsing from
    /// silently drifting apart.
    #[tokio::test]
    async fn a_freshly_allocated_id_is_accepted_by_the_real_parser_as_stable() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_system(&pool).await;
        let store = SpecStore::new(pool);

        let allocated = store.allocate_requirement_ids(system_id, "REL", 1).await.unwrap();
        let id = &allocated[0];

        let content = format!("### Requirement: A freshly allocated requirement\n<!-- id: {id} -->\nSome requirement text.\n");
        let cap = crate::parser::parse("release", &content).expect("a minimal spec carrying a freshly allocated id must parse");

        assert_eq!(cap.requirements.len(), 1);
        assert_eq!(cap.requirements[0].id, RequirementId::Stable(id.clone()), "the allocated id must be accepted as a stable identity, not fall back to provisional");
        assert!(cap.findings.is_empty(), "a well-formed, correctly-placed id must not produce any finding: {:?}", cap.findings);
    }

    async fn lifecycle_fixture(pool: &sqlx::PgPool) -> (SpecStore, Uuid, RepoId, Uuid, Uuid) {
        let system_id = make_system(pool).await;
        let spec_repo = RepoId::generate();
        let implementation_repo = RepoId::generate();
        for repo in [spec_repo, implementation_repo] {
            sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
                .bind(repo.as_uuid())
                .bind(format!("lifecycle-{repo}"))
                .bind(format!("/tmp/lifecycle-{repo}"))
                .execute(pool)
                .await
                .unwrap();
        }
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'spec-sha')")
            .bind(spec_repo.as_uuid())
            .bind(system_id)
            .execute(pool)
            .await
            .unwrap();
        let spec_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'lifecycle-test', 'spec-sha')")
            .bind(spec_change_id)
            .bind(system_id)
            .bind(spec_repo.as_uuid())
            .execute(pool)
            .await
            .unwrap();
        let source_task_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Implementation', '1.1', 'Implement lifecycle', true, 0)")
            .bind(source_task_id)
            .bind(spec_change_id)
            .execute(pool)
            .await
            .unwrap();
        let repository_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'IN_PROGRESS')")
            .bind(repository_change_id)
            .bind(spec_change_id)
            .bind(implementation_repo.as_uuid())
            .execute(pool)
            .await
            .unwrap();
        let agent_task_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_task (id, repo_id, title, status, priority, completed_at, author_subject, spec_change_task_id, repository_change_id) VALUES ($1, $2, 'Implement lifecycle', 'done', 'normal', now(), 'agent-test', $3, $4)")
            .bind(agent_task_id)
            .bind(implementation_repo.as_uuid())
            .bind(source_task_id)
            .bind(repository_change_id)
            .execute(pool)
            .await
            .unwrap();
        (SpecStore::new(pool.clone()), system_id, implementation_repo, repository_change_id, agent_task_id)
    }

    #[tokio::test]
    async fn execution_plan_is_created_once_for_one_approved_version() {
        let pool = test_support::ephemeral_db_pool().await;
        let (store, _system_id, repo_id, repository_change_id, _agent_task_id) = lifecycle_fixture(&pool).await;
        let spec_change_id: Uuid = sqlx::query_scalar("SELECT spec_change_id FROM repository_change WHERE id = $1").bind(repository_change_id).fetch_one(&pool).await.unwrap();
        let mr_id = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, author_subject) VALUES ($1, $2, 'main', $2, 'proposal', 'Approved proposal', 'human')")
            .bind(mr_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        let first = store.ensure_execution_plan(spec_change_id, mr_id, "intent-a", "spec-a", "proposal-a").await.unwrap();
        let repeated = store.ensure_execution_plan(spec_change_id, mr_id, "intent-a", "spec-a", "proposal-a").await.unwrap();
        assert_eq!(first, repeated, "redelivery must return the same immutable plan");
        let amendment_mr_id = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, author_subject) VALUES ($1, $2, 'main', $2, 'amendment', 'Approved amendment', 'human')")
            .bind(amendment_mr_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        let amendment = store.ensure_execution_plan(spec_change_id, amendment_mr_id, "intent-b", "spec-b", "proposal-b").await.unwrap();
        assert_ne!(amendment.id, first.id);
        assert_eq!(store.get_execution_plan(spec_change_id).await.unwrap().unwrap(), amendment);
        assert_eq!(store.ensure_execution_plan(spec_change_id, mr_id, "intent-a", "spec-a", "proposal-a").await.unwrap(), first, "replaying an older approval must not append or promote it");
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM spec_execution_plan WHERE spec_change_id = $1").bind(spec_change_id).fetch_one(&pool).await.unwrap();
        assert_eq!(count, 2);
    }

    /// evidence-human-kinds REQ-EVK-001: the approval is written on the connection of the plan. The store here owns a pool of one
    /// connection, so a statement that went to the pool instead of the transaction could never get one and the call would fail.
    #[tokio::test]
    async fn the_approval_of_a_plan_version_is_written_in_the_transaction_of_the_plan() {
        let pool = test_support::ephemeral_db_pool().await;
        let (_store, _system_id, repo_id, repository_change_id, _agent_task_id) = lifecycle_fixture(&pool).await;
        let spec_change_id: Uuid = sqlx::query_scalar("SELECT spec_change_id FROM repository_change WHERE id = $1").bind(repository_change_id).fetch_one(&pool).await.unwrap();
        let mut merge_requests = Vec::new();
        for branch in ["proposal", "amendment"] {
            let mr_id = Uuid::new_v4();
            sqlx::query("INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, author_subject) VALUES ($1, $2, 'main', $2, $3, 'Approved', 'human')")
                .bind(mr_id).bind(repo_id.as_uuid()).bind(branch).execute(&pool).await.unwrap();
            merge_requests.push(mr_id);
        }
        let single = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(std::time::Duration::from_secs(3))
            .connect_with((*pool.connect_options()).clone())
            .await
            .unwrap();
        let store = SpecStore::new(single);
        let approvals = || async {
            let rows: Vec<(String, serde_json::Value)> = sqlx::query_as("SELECT subject_ref, predicate FROM evidence WHERE predicate_type = 'spec.approved' AND predicate->>'spec_change_id' = $1 ORDER BY produced_at, id")
                .bind(spec_change_id.to_string()).fetch_all(&pool).await.unwrap();
            rows
        };
        store.ensure_execution_plan(spec_change_id, merge_requests[0], "intent-a", "spec-a", "proposal-a").await.unwrap();
        store.ensure_execution_plan(spec_change_id, merge_requests[0], "intent-a", "spec-a", "proposal-a").await.unwrap();
        assert_eq!(approvals().await.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(), ["proposal-a"], "one approved version, one row, however often it is delivered");
        store.ensure_execution_plan(spec_change_id, merge_requests[1], "intent-b", "spec-b", "proposal-b").await.unwrap();
        store.ensure_execution_plan(spec_change_id, merge_requests[0], "intent-a", "spec-a", "proposal-a").await.unwrap();
        let rows = approvals().await;
        assert_eq!(rows.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(), ["proposal-a", "proposal-b"], "an amendment is a new row and the earlier one stays; replaying the older version adds none");
        assert_eq!(rows[1].1["plan_version"], 2);
    }

    async fn insert_artifact(pool: &sqlx::PgPool, repo_id: RepoId, repository_change_id: Uuid, agent_task_id: Uuid, suffix: &str) -> (String, Uuid) {
        let sha = format!("commit-{suffix}");
        let mr_id = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, author_subject) VALUES ($1, $2, 'master', $2, $3, 'Lifecycle test', 'agent-test')")
            .bind(mr_id)
            .bind(repo_id.as_uuid())
            .bind(format!("agent/lifecycle/{suffix}"))
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, commit_sha, merge_request_id) VALUES ($1, 'agent-test', 'agent', 'propose_file_change', $2, $3, $4, $5, $6)")
            .bind(repo_id.as_uuid())
            .bind(&sha)
            .bind(repository_change_id)
            .bind(agent_task_id)
            .bind(&sha)
            .bind(mr_id)
            .execute(pool)
            .await
            .unwrap();
        (sha, mr_id)
    }

    async fn insert_success_check(pool: &sqlx::PgPool, repo_id: RepoId, sha: &str, conclusion: &str) {
        sqlx::query("INSERT INTO mr_status_check (repo_id, sha, context, status, conclusion) VALUES ($1, $2, $3, 'completed', $4)")
            .bind(repo_id.as_uuid())
            .bind(sha)
            .bind(format!("lifecycle/{sha}"))
            .bind(conclusion)
            .execute(pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn lifecycle_does_not_complete_a_partial_change() {
        let pool = test_support::ephemeral_db_pool().await;
        let (store, system_id, repo_id, repository_change_id, agent_task_id) = lifecycle_fixture(&pool).await;
        let progress = store.reconcile_repository_change(system_id, "lifecycle-test", repo_id).await.unwrap();
        assert_eq!(progress.repository_change.status, RepositoryChangeStatus::InProgress);
        assert_eq!(progress.completed_task_count, 1);
        assert_eq!(progress.artifact_count, 0);
        assert_eq!(progress.repository_change.id, repository_change_id);
        let _ = agent_task_id;
    }

    #[tokio::test]
    async fn lifecycle_requires_successful_checks_before_verification_and_merge() {
        let pool = test_support::ephemeral_db_pool().await;
        let (store, system_id, repo_id, _, agent_task_id) = lifecycle_fixture(&pool).await;
        let (sha, mr_id) = insert_artifact(&pool, repo_id, store.list_repository_changes(system_id, "lifecycle-test").await.unwrap()[0].id, agent_task_id, "complete").await;

        let completed = store.reconcile_repository_change(system_id, "lifecycle-test", repo_id).await.unwrap();
        assert_eq!(completed.repository_change.status, RepositoryChangeStatus::Completed);
        assert_eq!(completed.verified_artifact_count, 0);

        insert_success_check(&pool, repo_id, &sha, "success").await;
        let verified = store.reconcile_repository_change(system_id, "lifecycle-test", repo_id).await.unwrap();
        assert_eq!(verified.repository_change.status, RepositoryChangeStatus::Verified);

        sqlx::query("UPDATE merge_request SET status = 'merged', merge_commit_oid = 'merge-complete', merged_at = now() WHERE id = $1")
            .bind(mr_id)
            .execute(&pool)
            .await
            .unwrap();
        let merged = store.reconcile_repository_change(system_id, "lifecycle-test", repo_id).await.unwrap();
        assert_eq!(merged.repository_change.status, RepositoryChangeStatus::Merged);
        assert_eq!(store.reconcile_repository_change(system_id, "lifecycle-test", repo_id).await.unwrap().repository_change.status, RepositoryChangeStatus::Merged);
    }

    async fn record_check(pool: &sqlx::PgPool, repo_id: RepoId, sha: &str, context: &str, repository_change_id: Uuid, agent_task_id: Uuid) -> Uuid {
        metadata::evidence::record(pool, &metadata::evidence::NewEvidence {
            repo_id,
            subject_kind: metadata::evidence::SubjectKind::Commit,
            subject_ref: sha.to_owned(),
            predicate_type: "check.completed".to_owned(),
            predicate: serde_json::json!({ "context": context, "conclusion": "success" }),
            produced_by_kind: metadata::evidence::ProducerKind::ExternalSystem,
            produced_by_id: "mr_status_check".to_owned(),
            repository_change_id: Some(repository_change_id),
            agent_task_id: Some(agent_task_id),
        }).await.unwrap().id
    }

    /// release-why-allowed REQ-RWA-001, REQ-RWA-002: a merged change with two commits answers with its merge requests, its commits with
    /// their Evidence, and every transition of the pinned process with the rows that close each requirement and the gap that leaves one open.
    #[tokio::test]
    async fn a_merged_change_explains_what_was_merged_and_why_its_process_allows_it() {
        let pool = test_support::ephemeral_db_pool().await;
        let (store, system_id, repo_id, repository_change_id, agent_task_id) = lifecycle_fixture(&pool).await;
        let (first, first_mr) = insert_artifact(&pool, repo_id, repository_change_id, agent_task_id, "rwa-a").await;
        let (second, second_mr) = insert_artifact(&pool, repo_id, repository_change_id, agent_task_id, "rwa-b").await;
        let architecture_first = record_check(&pool, repo_id, &first, "architecture/conformance", repository_change_id, agent_task_id).await;
        let traceability_first = record_check(&pool, repo_id, &first, "spec/traceability", repository_change_id, agent_task_id).await;
        let architecture_second = record_check(&pool, repo_id, &second, "architecture/conformance", repository_change_id, agent_task_id).await;
        for mr in [first_mr, second_mr] {
            sqlx::query("UPDATE merge_request SET status = 'merged', merge_commit_oid = $2, merged_at = now() WHERE id = $1").bind(mr).bind(format!("merge-{mr}")).execute(&pool).await.unwrap();
        }
        for sha in [&first, &second] {
            insert_success_check(&pool, repo_id, sha, "success").await;
        }
        let merged = store.reconcile_repository_change(system_id, "lifecycle-test", repo_id).await.unwrap();
        assert_eq!(merged.repository_change.status, RepositoryChangeStatus::Merged, "the fixture is a merged change");

        let process = crate::parse_product_process("ai-product-lifecycle", include_str!("../../../openspec/processes/ai-product-lifecycle.yaml")).unwrap();
        let execution_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO product_process_execution (id, repo_id, repository_change_id, process_slug, definition_sha, content_sha, schema_version, definition, current_stage_id, idempotency_key, started_by)
             VALUES ($1, $2, $3, 'ai-product-lifecycle', 'definition-sha', $4, 2, $5, 'checks', 'rwa-1', 'agent-test')",
        ).bind(execution_id).bind(repo_id.as_uuid()).bind(repository_change_id).bind(&process.content_sha).bind(serde_json::to_value(&process.definition).unwrap())
            .execute(&pool).await.unwrap();

        let answer = store.explain_change_release(repo_id, repository_change_id, None).await.unwrap();
        assert!(answer.merged, "{answer:?}");
        assert_eq!(answer.status, "MERGED");
        let mut merge_requests: Vec<Uuid> = answer.merge_requests.iter().map(|mr| mr.id).collect();
        merge_requests.sort();
        let mut expected = vec![first_mr, second_mr];
        expected.sort();
        assert_eq!(merge_requests, expected, "both merge requests are named");
        assert!(answer.merge_requests.iter().all(|mr| mr.status == "merged" && mr.merged_at.is_some()), "{answer:?}");
        let commits: Vec<&str> = answer.commits.iter().filter(|commit| commit.source == "provenance").map(|commit| commit.commit.as_str()).collect();
        assert_eq!(commits, [first.as_str(), second.as_str()], "the commits are named in the order they were made");
        assert_eq!(answer.commits.iter().filter(|commit| commit.source == "merge").count(), 2, "and the merge commit of each merge request after them: {answer:?}");
        assert_eq!(answer.commits[0].evidence.len(), 2, "the first commit has both check rows: {answer:?}");
        assert_eq!(answer.commits[1].evidence.len(), 1, "the second commit has one check row: {answer:?}");

        assert_eq!(answer.executions.len(), 1, "{answer:?}");
        let execution = &answer.executions[0];
        assert_eq!((execution.execution_id, execution.process_slug.as_str(), execution.current_stage_id.as_str()), (execution_id, "ai-product-lifecycle", "checks"));
        assert_eq!(execution.transitions.len(), process.definition.transitions.len(), "every transition of the pinned definition is explained");
        let checks = execution.transitions.iter().find(|transition| transition.transition_id == "checks_to_dev_verification").expect("the checks transition is explained");
        assert!(!checks.requirements_met, "one commit lacks the traceability check");
        let architecture = &checks.requirements[0];
        let mut closed_by: Vec<Uuid> = architecture.closed_by.iter().map(|row| row.evidence_id).collect();
        closed_by.sort();
        let mut expected_rows = vec![architecture_first, architecture_second];
        expected_rows.sort();
        assert!(architecture.closed && closed_by == expected_rows, "architecture/conformance is closed by one row per commit: {architecture:?}");
        let traceability = &checks.requirements[1];
        assert!(!traceability.closed, "{traceability:?}");
        assert_eq!(traceability.gaps, [crate::RequirementGap::NoStatement { commit: second.clone() }], "the open requirement names the commit without a statement");
        assert!(traceability.closed_by.is_empty() && traceability_first != architecture_first);
    }

    /// release-why-allowed REQ-RWA-003: a commit is named with the Run and the task that wrote it; a write made without a Run is named as
    /// such, not dropped.
    #[tokio::test]
    async fn a_commit_of_a_change_is_named_with_the_run_and_task_that_wrote_it() {
        let pool = test_support::ephemeral_db_pool().await;
        let (store, _system_id, repo_id, repository_change_id, agent_task_id) = lifecycle_fixture(&pool).await;
        let (with_run, _) = insert_artifact(&pool, repo_id, repository_change_id, agent_task_id, "rwa-run").await;
        let (without_run, _) = insert_artifact(&pool, repo_id, repository_change_id, agent_task_id, "rwa-norun").await;
        let run_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness) VALUES ($1, $2, 'agent-test', 'agent', 'test')")
            .bind(run_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("UPDATE agent_provenance SET agent_run_id = $1 WHERE repo_id = $2 AND commit_sha = $3")
            .bind(run_id).bind(repo_id.as_uuid()).bind(&with_run).execute(&pool).await.unwrap();

        let answer = store.explain_change_release(repo_id, repository_change_id, None).await.unwrap();
        let origin = |commit: &str| answer.commits.iter().find(|row| row.commit == commit).unwrap().origin.clone().expect("every commit of the change has an origin row");
        assert_eq!(origin(&with_run), ReleaseOrigin { subject: "agent-test".into(), token_kind: "agent".into(), action: "propose_file_change".into(), agent_run_id: Some(run_id), agent_task_id: Some(agent_task_id) });
        assert_eq!(origin(&without_run).agent_run_id, None, "a write without a Run is named without one");
        assert_eq!(origin(&without_run).agent_task_id, Some(agent_task_id));
    }

    /// release-why-allowed REQ-RWA-001 (RWA-D6): `merged` is read from the merge requests, not from a status that lags without a
    /// `reconcile`. The status stays in the answer as it is.
    #[tokio::test]
    async fn a_change_is_merged_when_all_its_merge_requests_are_merged_whatever_its_status_says() {
        let pool = test_support::ephemeral_db_pool().await;
        let (store, _system_id, repo_id, repository_change_id, agent_task_id) = lifecycle_fixture(&pool).await;
        let none = store.explain_change_release(repo_id, repository_change_id, None).await.unwrap();
        assert!(!none.merged, "a change without merge requests is not merged: {none:?}");
        let (_, first_mr) = insert_artifact(&pool, repo_id, repository_change_id, agent_task_id, "rwa-m1").await;
        let (_, second_mr) = insert_artifact(&pool, repo_id, repository_change_id, agent_task_id, "rwa-m2").await;
        sqlx::query("UPDATE merge_request SET status = 'merged', merge_commit_oid = 'merge-m1', merged_at = now() WHERE id = $1").bind(first_mr).execute(&pool).await.unwrap();
        let partial = store.explain_change_release(repo_id, repository_change_id, None).await.unwrap();
        assert!(!partial.merged, "an open merge request keeps the change unmerged: {partial:?}");
        sqlx::query("UPDATE merge_request SET status = 'merged', merge_commit_oid = 'merge-m2', merged_at = now() WHERE id = $1").bind(second_mr).execute(&pool).await.unwrap();
        let all = store.explain_change_release(repo_id, repository_change_id, None).await.unwrap();
        assert!(all.merged, "every merge request is merged: {all:?}");
        assert_ne!(all.status, "MERGED", "the status is reported as stored, it lags without reconcile: {all:?}");
    }

    /// release-why-allowed REQ-RWA-001, REQ-RWA-003 (RWA-D7): a change whose code was pushed with git has no commit in `agent_provenance`,
    /// but the merge commit of its merge request carries Evidence, and the answer names it with its source.
    #[tokio::test]
    async fn the_merge_commit_of_a_merge_request_is_named_with_its_evidence_and_its_source() {
        let pool = test_support::ephemeral_db_pool().await;
        let (store, _system_id, repo_id, repository_change_id, agent_task_id) = lifecycle_fixture(&pool).await;
        let (provenance_sha, _) = insert_artifact(&pool, repo_id, repository_change_id, agent_task_id, "rwa-prov").await;
        let (_, git_mr) = insert_artifact(&pool, repo_id, repository_change_id, agent_task_id, "rwa-git").await;
        sqlx::query("UPDATE agent_provenance SET commit_sha = NULL WHERE merge_request_id = $1").bind(git_mr).execute(&pool).await.unwrap();
        sqlx::query("UPDATE merge_request SET status = 'merged', merge_commit_oid = 'merge-git', merged_at = now() WHERE id = $1").bind(git_mr).execute(&pool).await.unwrap();
        let row = record_check(&pool, repo_id, "merge-git", "architecture/conformance", repository_change_id, agent_task_id).await;

        let answer = store.explain_change_release(repo_id, repository_change_id, None).await.unwrap();
        let by_commit = |commit: &str| answer.commits.iter().find(|row| row.commit == commit);
        let merge = by_commit("merge-git").unwrap_or_else(|| panic!("the merge commit is named: {answer:?}"));
        assert_eq!(merge.source, "merge");
        assert_eq!(merge.evidence.iter().map(|evidence| evidence.evidence_id).collect::<Vec<_>>(), [row]);
        assert!(merge.origin.is_none(), "a merge commit has no provenance row of its own: {merge:?}");
        assert_eq!(by_commit(&provenance_sha).expect("the provenance commit stays").source, "provenance");
        assert_eq!(answer.commits.len(), 2, "{answer:?}");
    }

    /// release-why-allowed REQ-RWA-005 (RWA-D8): the lists are cut to the last `limit` items and the answer names how many there are.
    #[tokio::test]
    async fn the_lists_of_the_release_answer_are_cut_to_the_limit_and_name_their_totals() {
        let pool = test_support::ephemeral_db_pool().await;
        let (store, _system_id, repo_id, repository_change_id, agent_task_id) = lifecycle_fixture(&pool).await;
        let mut shas = Vec::new();
        for index in 0..3 {
            let (sha, mr) = insert_artifact(&pool, repo_id, repository_change_id, agent_task_id, &format!("rwa-limit-{index}")).await;
            sqlx::query("UPDATE merge_request SET created_at = now() + make_interval(secs => $2) WHERE id = $1").bind(mr).bind(f64::from(index)).execute(&pool).await.unwrap();
            sqlx::query("UPDATE agent_provenance SET created_at = now() + make_interval(secs => $2) WHERE merge_request_id = $1").bind(mr).bind(f64::from(index)).execute(&pool).await.unwrap();
            shas.push(sha);
        }
        let all = store.explain_change_release(repo_id, repository_change_id, None).await.unwrap();
        assert_eq!((all.merge_requests.len(), all.commits.len(), all.merge_requests_total, all.commits_total), (3, 3, 3, 3), "under the limit nothing is cut: {all:?}");

        let cut = store.explain_change_release(repo_id, repository_change_id, Some(2)).await.unwrap();
        assert_eq!((cut.merge_requests.len(), cut.commits.len()), (2, 2), "{cut:?}");
        assert_eq!((cut.merge_requests_total, cut.commits_total), (3, 3), "the totals name the whole lists: {cut:?}");
        let commits: Vec<&str> = cut.commits.iter().map(|commit| commit.commit.as_str()).collect();
        assert_eq!(commits, [shas[1].as_str(), shas[2].as_str()], "the last commits are kept");
        assert_eq!(cut.merge_requests[1].id, all.merge_requests[2].id, "the last merge request is kept");

        assert!(matches!(store.explain_change_release(repo_id, repository_change_id, Some(0)).await, Err(common::Error::InvalidInput(_))), "a limit of 0 is refused");
        let large = store.explain_change_release(repo_id, repository_change_id, Some(100_000)).await.unwrap();
        assert_eq!(large.commits.len(), 3, "a large limit is clamped, not refused");
    }

    /// release-why-allowed REQ-RWA-005 (RWA-D8): the "last" merge commits are the newest ones, in the order of their merge requests, not of
    /// their ids. It was red when they were sorted by sha: the stand answer kept commits starting with `e`…`f`.
    #[tokio::test]
    async fn the_merge_commits_of_the_release_answer_follow_the_order_of_their_merge_requests() {
        let pool = test_support::ephemeral_db_pool().await;
        let (store, _system_id, repo_id, repository_change_id, agent_task_id) = lifecycle_fixture(&pool).await;
        for (index, oid) in [(0, "zzz-oldest"), (1, "mmm-middle"), (2, "aaa-newest")] {
            let (_, mr) = insert_artifact(&pool, repo_id, repository_change_id, agent_task_id, &format!("rwa-order-{index}")).await;
            sqlx::query("UPDATE agent_provenance SET commit_sha = NULL WHERE merge_request_id = $1").bind(mr).execute(&pool).await.unwrap();
            sqlx::query("UPDATE merge_request SET status = 'merged', merge_commit_oid = $2, merged_at = now(), created_at = now() + make_interval(secs => $3) WHERE id = $1")
                .bind(mr).bind(oid).bind(f64::from(index)).execute(&pool).await.unwrap();
        }
        let answer = store.explain_change_release(repo_id, repository_change_id, Some(2)).await.unwrap();
        let commits: Vec<&str> = answer.commits.iter().map(|commit| commit.commit.as_str()).collect();
        assert_eq!(commits, ["mmm-middle", "aaa-newest"], "the newest two, oldest of them first: {answer:?}");
    }

    /// release-why-allowed REQ-RWA-001 (RWA-D9): a merge request closed without a merge does not keep the change unmerged, an open one does.
    /// It was red when `merged` asked for every merge request to be merged: the stand named the operations change unmerged.
    #[tokio::test]
    async fn a_closed_merge_request_does_not_keep_a_change_from_being_merged() {
        let pool = test_support::ephemeral_db_pool().await;
        let (store, _system_id, repo_id, repository_change_id, agent_task_id) = lifecycle_fixture(&pool).await;
        let (_, merged_mr) = insert_artifact(&pool, repo_id, repository_change_id, agent_task_id, "rwa-d9-merged").await;
        let (_, other_mr) = insert_artifact(&pool, repo_id, repository_change_id, agent_task_id, "rwa-d9-other").await;
        sqlx::query("UPDATE merge_request SET status = 'merged', merge_commit_oid = 'merge-d9', merged_at = now() WHERE id = $1").bind(merged_mr).execute(&pool).await.unwrap();
        let open = store.explain_change_release(repo_id, repository_change_id, None).await.unwrap();
        assert!(!open.merged, "an open merge request keeps the change unmerged: {open:?}");
        sqlx::query("UPDATE merge_request SET status = 'closed' WHERE id = $1").bind(other_mr).execute(&pool).await.unwrap();
        let closed = store.explain_change_release(repo_id, repository_change_id, None).await.unwrap();
        assert!(closed.merged, "a closed merge request is abandoned, not a blocker: {closed:?}");
        assert_eq!(closed.merge_requests.len(), 2, "the closed merge request stays in the list: {closed:?}");
        sqlx::query("UPDATE merge_request SET status = 'closed' WHERE id = $1").bind(merged_mr).execute(&pool).await.unwrap();
        let none_merged = store.explain_change_release(repo_id, repository_change_id, None).await.unwrap();
        assert!(!none_merged.merged, "no merged merge request, nothing merged: {none_merged:?}");
    }

    #[tokio::test]
    async fn lifecycle_keeps_partial_merge_at_verified() {
        let pool = test_support::ephemeral_db_pool().await;
        let (store, system_id, repo_id, repository_change_id, agent_task_id) = lifecycle_fixture(&pool).await;
        let (sha_a, mr_a) = insert_artifact(&pool, repo_id, repository_change_id, agent_task_id, "a").await;
        let (sha_b, _) = insert_artifact(&pool, repo_id, repository_change_id, agent_task_id, "b").await;
        insert_success_check(&pool, repo_id, &sha_a, "success").await;
        insert_success_check(&pool, repo_id, &sha_b, "success").await;
        sqlx::query("UPDATE merge_request SET status = 'merged', merge_commit_oid = 'merge-a', merged_at = now() WHERE id = $1").bind(mr_a).execute(&pool).await.unwrap();
        let progress = store.reconcile_repository_change(system_id, "lifecycle-test", repo_id).await.unwrap();
        assert_eq!(progress.repository_change.status, RepositoryChangeStatus::Verified);
        assert_eq!(progress.merged_merge_request_count, 1);
        assert_eq!(progress.merge_request_count, 2);
    }

    #[tokio::test]
    async fn lifecycle_keeps_failed_verification_before_verified() {
        let pool = test_support::ephemeral_db_pool().await;
        let (store, system_id, repo_id, repository_change_id, agent_task_id) = lifecycle_fixture(&pool).await;
        let (sha, _) = insert_artifact(&pool, repo_id, repository_change_id, agent_task_id, "failed").await;
        insert_success_check(&pool, repo_id, &sha, "failure").await;
        let progress = store.reconcile_repository_change(system_id, "lifecycle-test", repo_id).await.unwrap();
        assert_eq!(progress.repository_change.status, RepositoryChangeStatus::Completed);
        assert_eq!(progress.verified_artifact_count, 0);
    }

    #[tokio::test]
    async fn reimport_preserves_repository_change_identity_and_execution_status() {
        let pool = test_support::ephemeral_db_pool().await;
        let (store, system_id, repo_id, repository_change_id, _) = lifecycle_fixture(&pool).await;
        store.mark_repository_change_in_progress(system_id, "lifecycle-test", repo_id).await.unwrap();
        store.replace_changes(
            RepoId::new(sqlx::query_scalar::<_, Uuid>("SELECT repo_id FROM spec_change WHERE slug = 'lifecycle-test'").fetch_one(&pool).await.unwrap()),
            system_id,
            &[ParsedChangeInput {
                slug: "lifecycle-test".to_string(), title: Some("Updated".to_string()), proposal: None, created_from_sha: "new-sha".to_string(), archived_at: None, change_class: None,
                repository_ids: vec![repo_id.as_uuid()], deltas: vec![], tasks: vec![ChangeTask::new(Some("Implementation".to_string()), Some("1.1".to_string()), "Updated lifecycle".to_string(), true, None)],
            }],
        ).await.unwrap();
        let row = store.list_repository_changes(system_id, "lifecycle-test").await.unwrap().pop().unwrap();
        assert_eq!(row.id, repository_change_id);
        assert_eq!(row.status, RepositoryChangeStatus::InProgress);
    }

    /// REQ-SDEL-002 (§3 of the owner decision 2026-12-13): the correction artifacts declared in
    /// `change.yaml` are projected once, survive a repeated import of the same revision, are
    /// replaced by a newer accepted revision, are simply absent for a historical change that never
    /// declared them, and survive archival. The projection carries data only -- validation still
    /// reads the file from git.
    #[tokio::test]
    async fn correction_artifacts_project_idempotently_and_survive_archival() {
        let pool = test_support::ephemeral_db_pool().await;
        let (store, system_id, repo_id, _, _) = lifecycle_fixture(&pool).await;
        // The change's own source repository, which the fixture created beside the implementation one.
        let spec_repo = RepoId::new(
            sqlx::query_scalar("SELECT repo_id FROM spec_change WHERE slug = 'lifecycle-test' AND system_id = $1")
                .bind(system_id)
                .fetch_one(&pool)
                .await
                .unwrap(),
        );
        let artifacts = || serde_json::json!({
            "observed": "старое поведение",
            "expected": "новое поведение",
            "reproduction": "открыть ответ обычным пользователем",
            "scope": "crates/spec proposal_check",
            "verification": "red→green unit test",
        });
        let input = |archived_at: Option<DateTime<Utc>>| ParsedChangeInput {
            slug: "lifecycle-test".to_string(),
            title: None,
            proposal: None,
            created_from_sha: "correction-sha".to_string(),
            archived_at,
            change_class: Some("implementation_correction".to_string()),
            repository_ids: vec![repo_id.as_uuid()],
            deltas: vec![],
            tasks: vec![ChangeTask::new(Some("Implementation".to_string()), Some("1.1".to_string()), "Correct it".to_string(), false, None)],
        };
        let write = |store: SpecStore, correction: Option<serde_json::Value>, archived_at: Option<DateTime<Utc>>| {
            let corrections: HashMap<String, serde_json::Value> =
                correction.map(|value| ("lifecycle-test".to_string(), value)).into_iter().collect();
            async move { store.replace_changes_with_corrections(spec_repo, system_id, &[input(archived_at)], &corrections).await.unwrap() }
        };
        let read = |store: SpecStore| async move {
            store.get_change(system_id, "lifecycle-test").await.unwrap().expect("the change is projected")
        };

        write(store.clone(), Some(artifacts()), None).await;
        assert_eq!(read(store.clone()).await.correction, Some(artifacts()), "the first import projects the artifacts");

        // The same revision pushed again: the projection is the same value, not a second copy.
        write(store.clone(), Some(artifacts()), None).await;
        assert_eq!(read(store.clone()).await.correction, Some(artifacts()), "a repeated import keeps the same projection");

        // A later accepted revision that changes the artifacts replaces them.
        let revised = serde_json::json!({"observed": "v2", "expected": "v2", "reproduction": "v2", "scope": "v2", "verification": "v2"});
        write(store.clone(), Some(revised.clone()), None).await;
        assert_eq!(read(store.clone()).await.correction, Some(revised), "a newer revision replaces the projection");

        // A historical change that never declared a correction keeps NULL, not an empty object.
        write(store.clone(), None, None).await;
        assert_eq!(read(store.clone()).await.correction, None, "no correction projects as NULL");

        // Archival is a lifecycle fact, not a content edit: the artifacts survive it.
        let archived_at = Utc::now();
        write(store.clone(), Some(artifacts()), Some(archived_at)).await;
        let archived = read(store.clone()).await;
        assert_eq!(archived.correction, Some(artifacts()), "archival keeps the correction");
        assert!(archived.archived_at.is_some(), "the archival fact is projected too");
    }

    /// REQ-SDEL-002: the accepted text a MODIFIED delta is compared with is the requirement exactly
    /// as the platform holds it -- its body plus its scenarios, in the same rendering a delta's own
    /// text uses. An id the System holds no projection for has no text to compare with.
    #[tokio::test]
    async fn the_accepted_text_of_a_requirement_is_its_body_and_scenarios() {
        let (store, repo_id) = store_with_repo().await;
        let system_id = make_system(&store.db_pool).await;
        let capability = Capability {
            id: "correction".to_string(),
            title: None,
            purpose: None,
            requirements: vec![Requirement {
                id: stable("REQ-COR-001"),
                name: "Old rule".to_string(),
                text: "It MUST stay.".to_string(),
                scenarios: vec![Scenario { name: "Old scenario".to_string(), text: "- **WHEN** a\n- **THEN** b".to_string(), id: String::new() }],
            }],
            findings: vec![],
        };
        store.replace_specs(repo_id, Some(system_id), SpecScope::System, "sha", &[capability]).await.unwrap();

        let ids = vec!["REQ-COR-001".to_string(), "REQ-COR-404".to_string()];
        let texts = store.accepted_requirement_texts(system_id, &ids).await.unwrap();
        assert_eq!(texts.len(), 1, "only an id the System actually holds has accepted text: {texts:?}");
        assert_eq!(texts["REQ-COR-001"], "It MUST stay.\n\n#### Scenario: Old scenario\n- **WHEN** a\n- **THEN** b");
        assert!(store.accepted_requirement_texts(system_id, &[]).await.unwrap().is_empty(), "an empty request asks the database nothing");
    }

    #[tokio::test]
    async fn an_unchanged_change_keeps_the_commit_its_content_came_from_across_reimports() {
        let pool = test_support::ephemeral_db_pool().await;
        let (store, system_id, implementation_repo, _, _) = lifecycle_fixture(&pool).await;
        let spec_repo = RepoId::new(
            sqlx::query_scalar("SELECT repo_id FROM spec_change WHERE slug = 'lifecycle-test' AND system_id = $1")
                .bind(system_id)
                .fetch_one(&pool)
                .await
                .unwrap(),
        );
        let unchanged = |sha: &str| ParsedChangeInput {
            slug: "lifecycle-test".to_string(),
            title: None,
            proposal: None,
            created_from_sha: sha.to_string(),
            archived_at: None, change_class: None,
            repository_ids: vec![implementation_repo.as_uuid()],
            deltas: vec![],
            tasks: vec![ChangeTask::new(Some("Implementation".to_string()), Some("1.1".to_string()), "Implement lifecycle".to_string(), true, None)],
        };
        let source_sha = move |pool: &sqlx::PgPool| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, String>("SELECT created_from_sha FROM spec_change WHERE slug = 'lifecycle-test' AND system_id = $1")
                    .bind(system_id)
                    .fetch_one(&pool)
                    .await
                    .unwrap()
            }
        };

        store.replace_changes(spec_repo, system_id, &[unchanged("later-merge-commit")]).await.unwrap();
        assert_eq!(source_sha(&pool).await, "spec-sha", "an unrelated push must not move the commit the change's content came from");

        let mut edited = unchanged("another-merge-commit");
        edited.tasks[0].text = "Implement lifecycle differently".to_string();
        store.replace_changes(spec_repo, system_id, &[edited]).await.unwrap();
        assert_eq!(source_sha(&pool).await, "another-merge-commit", "a real content change takes the commit that carries it");
    }

    /// User-reported (2026-09-11): a change's own list-page summary and its
    /// detail-page progress banner both kept reporting "0 of N, not
    /// started" for a change whose adopted tasks were genuinely in
    /// progress/done. Root cause: both read `spec_change_task.done`, a
    /// one-shot snapshot of the `tasks.md` checkbox taken at import time
    /// and never updated again -- real progress lives in
    /// `agent_task.status`, live-updated by `claim_task`/`complete_task`.
    /// This proves `get_changes`/`get_change` now derive "done" from the
    /// adopted task's own status instead, even though the stale
    /// `spec_change_task.done` column is left `false` on purpose here, to
    /// prove the fix isn't just coincidentally reading the right value.
    #[tokio::test]
    async fn task_progress_reflects_live_agent_task_status_not_the_stale_markdown_checkbox() {
        let pool = test_support::ephemeral_db_pool().await;
        let system_id = make_system(&pool).await;
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("progress-{repo_id}"))
            .bind(format!("/tmp/progress-{repo_id}"))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'spec-sha')")
            .bind(repo_id.as_uuid())
            .bind(system_id)
            .execute(&pool)
            .await
            .unwrap();
        let spec_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'progress-test', 'spec-sha')")
            .bind(spec_change_id)
            .bind(system_id)
            .bind(repo_id.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        let done_task_id = Uuid::new_v4();
        let open_task_id = Uuid::new_v4();
        for (task_id, position) in [(done_task_id, 0), (open_task_id, 1)] {
            sqlx::query(
                "INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) \
                 VALUES ($1, $2, 'Задачи', $3, 'A task', false, $4)",
            )
            .bind(task_id)
            .bind(spec_change_id)
            .bind(format!("1.{position}"))
            .bind(position)
            .execute(&pool)
            .await
            .unwrap();
        }
        let repository_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'IN_PROGRESS')")
            .bind(repository_change_id)
            .bind(spec_change_id)
            .bind(repo_id.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO agent_task (id, repo_id, title, status, priority, completed_at, author_subject, spec_change_task_id, repository_change_id) \
             VALUES (gen_random_uuid(), $1, 'Done task', 'done', 'normal', now(), 'agent-test', $2, $3)",
        )
        .bind(repo_id.as_uuid())
        .bind(done_task_id)
        .bind(repository_change_id)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO agent_task (id, repo_id, title, status, priority, author_subject, spec_change_task_id, repository_change_id) \
             VALUES (gen_random_uuid(), $1, 'Open task', 'in_progress', 'normal', 'agent-test', $2, $3)",
        )
        .bind(repo_id.as_uuid())
        .bind(open_task_id)
        .bind(repository_change_id)
        .execute(&pool)
        .await
        .unwrap();

        let store = SpecStore::new(pool.clone());

        let summary = store.get_changes(system_id).await.unwrap().into_iter().find(|c| c.slug == "progress-test").unwrap();
        assert_eq!(summary.task_count, 2, "{summary:?}");
        assert_eq!(summary.completed_task_count, 1, "only the adopted-and-done task should count, despite spec_change_task.done being false for both: {summary:?}");

        let detail = store.get_change(system_id, "progress-test").await.unwrap().unwrap();
        let done = detail.tasks.iter().find(|t| t.id == Some(done_task_id)).unwrap();
        let open = detail.tasks.iter().find(|t| t.id == Some(open_task_id)).unwrap();
        assert!(done.done, "the done adopted task must report done=true even though its own spec_change_task.done row is false");
        assert!(!open.done, "the in_progress adopted task must not report done=true");
    }

    // -------------------------------------------------------------------
    // `resolve_specs_for`: which tree answers a repository inside a System
    // (REQ-AGENT-SDD-021). Client incident: five implementation
    // repositories each kept their own `openspec/specs/`, so the old
    // "own projection first" order hid the System's specification and the
    // UI said "not attached to a System".
    // -------------------------------------------------------------------

    async fn resolution_repo(pool: &PgPool) -> RepoId {
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("repo-{repo_id}"))
            .bind(format!("/tmp/{repo_id}"))
            .execute(pool)
            .await
            .unwrap();
        repo_id
    }

    async fn resolution_register(pool: &PgPool, system_id: Uuid, repo_id: RepoId, role: &str) {
        sqlx::query("INSERT INTO system_repository (system_id, repo_id, role, created_at) VALUES ($1, $2, $3, now())")
            .bind(system_id)
            .bind(repo_id.as_uuid())
            .bind(role)
            .execute(pool)
            .await
            .unwrap();
    }

    fn resolution_capability(id: &str) -> Capability {
        Capability { id: id.to_string(), title: None, purpose: None, requirements: Vec::new(), findings: Vec::new() }
    }

    async fn resolution_capability_ids(store: &SpecStore, repo_id: RepoId) -> Vec<String> {
        let resolved = store.resolve_specs_for(repo_id).await.unwrap().expect("a projection should resolve");
        resolved.capabilities.into_iter().map(|capability| capability.id).collect()
    }

    #[tokio::test]
    async fn resolve_prefers_the_systems_specification_over_an_implementations_own_tree() {
        let pool = test_support::ephemeral_db_pool().await;
        let store = SpecStore::new(pool.clone());
        let system_id = make_system(&pool).await;
        let spec_repo = resolution_repo(&pool).await;
        let implementation_repo = resolution_repo(&pool).await;
        resolution_register(&pool, system_id, spec_repo, "SPEC").await;
        resolution_register(&pool, system_id, implementation_repo, "IMPLEMENTATION").await;

        store.replace_specs(spec_repo, Some(system_id), SpecScope::System, "system-sha", &[resolution_capability("system-wide")]).await.unwrap();
        store.replace_specs(implementation_repo, None, SpecScope::Repository, "local-sha", &[resolution_capability("local-only")]).await.unwrap();

        let resolved = store.resolve_specs_for(implementation_repo).await.unwrap().unwrap();
        assert_eq!(resolved.source_repo_id, spec_repo, "the System's SPEC repository is the source, not the implementation's leftover tree");
        assert_eq!(resolved.resolution, SpecResolution::System { system_id });
        assert!(resolved.requested_repo_has_own_projection, "the page may only claim the local tree exists when it does");
        assert_eq!(resolved.source_sha, "system-sha");
        assert_eq!(resolved.capabilities.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec!["system-wide"]);
        assert_eq!(resolved.system_id, Some(system_id));
        assert_eq!(resolved.scope, SpecScope::System);
    }

    #[tokio::test]
    async fn resolve_answers_the_spec_repository_from_its_own_tree() {
        let pool = test_support::ephemeral_db_pool().await;
        let store = SpecStore::new(pool.clone());
        let system_id = make_system(&pool).await;
        let spec_repo = resolution_repo(&pool).await;
        resolution_register(&pool, system_id, spec_repo, "SPEC").await;
        store.replace_specs(spec_repo, Some(system_id), SpecScope::System, "own-sha", &[resolution_capability("own")]).await.unwrap();

        let resolved = store.resolve_specs_for(spec_repo).await.unwrap().unwrap();
        assert_eq!(resolved.source_repo_id, spec_repo);
        assert_eq!(resolved.resolution, SpecResolution::Own, "the SPEC repository is the authority; it must not redirect to itself as a System lookup");
        assert_eq!(resolved.source_sha, "own-sha");
    }

    #[tokio::test]
    async fn resolve_falls_back_to_an_implementations_own_tree_while_the_system_has_no_specification() {
        let pool = test_support::ephemeral_db_pool().await;
        let store = SpecStore::new(pool.clone());
        let system_id = make_system(&pool).await;
        let implementation_repo = resolution_repo(&pool).await;
        resolution_register(&pool, system_id, implementation_repo, "IMPLEMENTATION").await;
        store.replace_specs(implementation_repo, None, SpecScope::Repository, "local-sha", &[resolution_capability("local-only")]).await.unwrap();

        // No `SPEC` member at all.
        assert_eq!(resolution_capability_ids(&store, implementation_repo).await, vec!["local-only"]);
        let resolved = store.resolve_specs_for(implementation_repo).await.unwrap().unwrap();
        assert_eq!(resolved.source_repo_id, implementation_repo);
        assert_eq!(resolved.resolution, SpecResolution::OwnFallback { system_id });

        // A `SPEC` member exists but has never been pushed/imported: still a
        // fallback, never "nothing to show".
        let spec_repo = resolution_repo(&pool).await;
        resolution_register(&pool, system_id, spec_repo, "SPEC").await;
        let resolved = store.resolve_specs_for(implementation_repo).await.unwrap().unwrap();
        assert_eq!(resolved.source_repo_id, implementation_repo);
        assert_eq!(resolved.resolution, SpecResolution::OwnFallback { system_id });
    }

    #[tokio::test]
    async fn resolve_keeps_its_own_tree_for_a_repository_outside_every_system() {
        let pool = test_support::ephemeral_db_pool().await;
        let store = SpecStore::new(pool.clone());
        let repo_id = resolution_repo(&pool).await;
        store.replace_specs(repo_id, None, SpecScope::Repository, "local-sha", &[resolution_capability("local-only")]).await.unwrap();

        let resolved = store.resolve_specs_for(repo_id).await.unwrap().unwrap();
        assert_eq!(resolved.source_repo_id, repo_id);
        assert_eq!(resolved.resolution, SpecResolution::Own);
        assert!(!resolved.requested_repo_has_own_projection, "the shown tree is the request's own, not an ignored one");
        assert_eq!(resolved.capabilities.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec!["local-only"]);
    }

    #[tokio::test]
    async fn resolve_refuses_to_guess_between_several_systems_even_when_an_own_tree_exists() {
        let pool = test_support::ephemeral_db_pool().await;
        let store = SpecStore::new(pool.clone());
        let first = make_system(&pool).await;
        let second = make_system(&pool).await;
        let repository = resolution_repo(&pool).await;
        resolution_register(&pool, first, repository, "IMPLEMENTATION").await;
        resolution_register(&pool, second, repository, "IMPLEMENTATION").await;
        store.replace_specs(repository, None, SpecScope::Repository, "local-sha", &[resolution_capability("local-only")]).await.unwrap();

        let error = store.resolve_specs_for(repository).await.expect_err("two Systems with different specifications cannot be resolved without being named");
        assert!(matches!(error, Error::Conflict(_)), "expected a conflict, got {error:?}");
    }

    #[tokio::test]
    async fn resolve_uses_the_system_for_an_implementation_that_has_no_own_tree() {
        let pool = test_support::ephemeral_db_pool().await;
        let store = SpecStore::new(pool.clone());
        let system_id = make_system(&pool).await;
        let spec_repo = resolution_repo(&pool).await;
        let implementation_repo = resolution_repo(&pool).await;
        resolution_register(&pool, system_id, spec_repo, "SPEC").await;
        resolution_register(&pool, system_id, implementation_repo, "IMPLEMENTATION").await;
        store.replace_specs(spec_repo, Some(system_id), SpecScope::System, "system-sha", &[resolution_capability("system-wide")]).await.unwrap();

        let resolved = store.resolve_specs_for(implementation_repo).await.unwrap().unwrap();
        assert_eq!(resolved.source_repo_id, spec_repo);
        assert_eq!(resolved.resolution, SpecResolution::System { system_id });
        assert!(!resolved.requested_repo_has_own_projection, "this implementation never had a local tree");

        // Neither tree exists at all: an honest `None`, not an empty
        // projection invented from an unrelated System.
        let unrelated = resolution_repo(&pool).await;
        assert!(store.resolve_specs_for(unrelated).await.unwrap().is_none());
    }

    fn consolidation_capability(key: &str, title: &str, requirements: &[(&str, &str)]) -> Capability {
        Capability {
            id: key.to_string(),
            title: Some(title.to_string()),
            purpose: None,
            requirements: requirements
                .iter()
                .map(|(id, text)| Requirement { id: stable(id), name: format!("{id} name"), text: (*text).to_string(), scenarios: Vec::new() })
                .collect(),
            findings: Vec::new(),
        }
    }

    /// spec-consolidation REQ-SCN-001: the preview names what is new, what
    /// already matches and what a person must decide, and writes nothing.
    #[tokio::test]
    async fn consolidation_preview_classifies_new_identical_and_colliding_requirements() {
        let pool = test_support::ephemeral_db_pool().await;
        let store = SpecStore::new(pool.clone());
        let system_id = make_system(&pool).await;
        let spec_repo = resolution_repo(&pool).await;
        let implementation_repo = resolution_repo(&pool).await;
        resolution_register(&pool, system_id, spec_repo, "SPEC").await;
        resolution_register(&pool, system_id, implementation_repo, "IMPLEMENTATION").await;

        store.replace_specs(
            spec_repo,
            Some(system_id),
            SpecScope::System,
            "system-sha",
            &[consolidation_capability("billing", "Billing", &[("REQ-BIL-001", "A retried charge MUST NOT double-bill."), ("REQ-BIL-002", "The System wording.")])],
        ).await.unwrap();
        store.replace_specs(
            implementation_repo,
            None,
            SpecScope::Repository,
            "local-sha",
            &[
                consolidation_capability("billing", "Billing", &[
                    ("REQ-BIL-001", "A retried charge MUST NOT double-bill."),
                    ("REQ-BIL-002", "The repository wording."),
                    ("REQ-BIL-003", "A new local rule."),
                ]),
                consolidation_capability("local-only", "Local only", &[("REQ-LOC-001", "Only this repository has it.")]),
            ],
        ).await.unwrap();

        let preview = store.consolidation_preview(implementation_repo, system_id).await.unwrap().expect("the repository has a tree to migrate");
        assert_eq!(preview.spec_repo_id, Some(spec_repo));
        assert_eq!(preview.system_source_sha.as_deref(), Some("system-sha"));
        assert_eq!(preview.identical_requirements, 1, "REQ-BIL-001 is the same on both sides");
        let new_capabilities: Vec<&str> = preview.new_capabilities.iter().map(|capability| capability.key.as_str()).collect();
        assert_eq!(new_capabilities, vec!["local-only"]);
        let new_requirements: Vec<&str> = preview.new_requirements.iter().map(|requirement| requirement.requirement_key.as_str()).collect();
        assert_eq!(new_requirements, vec!["REQ-BIL-003", "REQ-LOC-001"]);
        assert!(preview.new_requirements.iter().all(|requirement| requirement.stable && !requirement.id_issued), "neither id is allocated in this System yet");
        assert_eq!(preview.collisions.len(), 1);
        assert_eq!(preview.collisions[0].kind, ConsolidationCollisionKind::RequirementTextDiffers);
        assert_eq!(preview.collisions[0].requirement_key.as_deref(), Some("REQ-BIL-002"));

        // Read-only: the local projection is exactly what it was.
        let after = store.get_specs(implementation_repo).await.unwrap().unwrap();
        assert_eq!(after.source_sha, "local-sha");
        assert_eq!(after.capabilities.len(), 2);
    }

    #[tokio::test]
    async fn consolidation_preview_is_none_without_an_own_projection() {
        let pool = test_support::ephemeral_db_pool().await;
        let store = SpecStore::new(pool.clone());
        let system_id = make_system(&pool).await;
        let spec_repo = resolution_repo(&pool).await;
        let implementation_repo = resolution_repo(&pool).await;
        resolution_register(&pool, system_id, spec_repo, "SPEC").await;
        resolution_register(&pool, system_id, implementation_repo, "IMPLEMENTATION").await;

        assert!(store.consolidation_preview(implementation_repo, system_id).await.unwrap().is_none(), "nothing to migrate");
    }
}
