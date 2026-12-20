//! `MetadataRepository` — the metadata-row side of a repository
//! (`ARCHITECTURE.md` §3.4), backed by Postgres (`ARCHITECTURE.md` §5,
//! §4.4: Postgres-only per the 2026-07-27 Phase-1 decomposition decision,
//! `ltree` for the org tree, no SQLite dual-support).
//!
//! `create_repository`/`get_repository`/`resolve_path` are real — Phase 0's
//! `repos.rs` already built the create/get half of this. **PFIX-1** (Phase
//! FIX, Finding 2) split what used to be a single slug-typed `RepoId` into
//! the stable `RepoId` (the Postgres PK, `repository.id`) and the
//! human-facing `RepoPath` (`repository.path`) — `get_repository` now does
//! a real PK lookup instead of querying by a column named `slug` despite
//! taking a parameter called `id`; `resolve_path` is the new path->id
//! lookup direction the API/git-HTTP layer needs.
//!
//! **P1-5** made `list_permissions` real (it returns the `ORG_ROLE_BINDING`
//! rows that apply to a repository, inherited ones included, most-specific
//! first — see [`role_binding`]) and added `resolve_org_qualified_path`, the
//! lookup a `git clone` URL for an org-owned repository needs.
//! `cas_update_ref` still returns a clear `NotImplemented` — no `ref` table
//! is a write boundary; git's own on-disk refs are the CAS boundary
//! (ratified 2026-07-28, see the method's own doc).

pub mod agent_run;
pub mod agent_run_action_budget;
pub mod agent_run_path_policy;
pub mod agent_autonomy_policy;
pub mod agent_task;
pub mod agent_task_event;
pub mod acceptance_projection;
pub mod dispatch_wait;
pub mod dyn_system_param;
pub mod model_limit_wait;
pub mod validation_autostart;
pub mod validation_execution;
pub use validation_execution::{
    CancelOutcome, NewValidationExecution, PostgresValidationExecutionRepository,
    VerificationManifestRow, VerificationStoreOutcome, ValidationExecution,
    ValidationExecutionLease, ValidationExecutionReservation, ValidationExecutionSummary,
    ValidationExecutionView, validation_job_name,
};
pub mod agent_catalog;
pub mod agent_run_feedback;
pub mod agent_write_trace_policy;
pub mod ai_review;
pub mod ai_review_policy;
pub mod ai_review_follow_up;
pub mod ai_review_eval;
pub mod ai_review_process_task;
pub mod ai_review_reviewer;
pub mod ai_review_summary;
pub mod architecture_conformance;
pub mod branch_protection;
pub mod check_run;
pub mod checkpoint;
pub mod commit_comment;
pub mod commit_index;
pub mod context_pack;
pub mod conversation;
pub mod evidence;
pub mod external_issue;
pub mod external_operation;
pub mod lfs;
pub mod mcp_audit;
pub mod merge_gate;
pub mod merge_request;
pub mod mirror;
pub mod model_catalog;
pub mod mr_requested_reviewer;
pub mod mr_review;
pub mod organization;
pub mod outbox;
pub mod ref_lock;
pub mod release;
pub mod repo_default_reviewer;
pub mod repo_star;
pub mod risk_policy;
pub mod role_binding;
pub mod stats;
pub mod system_repository;
pub mod task_reference;
pub mod task_tracker;
pub mod verification_identity;
pub mod verification_planner;
pub mod verification_reuse;
pub mod working_agreement;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, Oid, RepoId, RepoPath, Result};
use sqlx::PgPool;
use std::fmt;
use uuid::Uuid;

pub use agent_run::JournalEntryRow;
pub use agent_run::{
    AgentRun, AgentRunFailure, AgentRunRepository, AgentRunStatus, AgentRunUsageReport,
    NewAgentRun, PostgresAgentRunRepository,
};
pub use agent_run::{FAILURE_CLASSES, MAX_FAILURE_DATA_BYTES, validate_failure};
pub use agent_run_action_budget::{
    AgentRunActionBudgetOverrides, AgentRunActionBudgetRepository,
    PostgresAgentRunActionBudgetRepository,
};
pub use agent_run_feedback::{
    AgentRunFeedbackEvent, AgentRunFeedbackRepository, NewAgentRunFeedbackEvent,
    PostgresAgentRunFeedbackRepository,
};
pub use agent_run_path_policy::{
    AgentRunPathPolicyRepository, PathPolicySource, PostgresAgentRunPathPolicyRepository,
    ResolvedPathPolicy,
};
pub use agent_autonomy_policy::{AutonomyMode, AutonomySource, ResolvedAutonomyPolicy};
pub use agent_task::{
    AgentTask, AgentTaskBlockedReason, AgentTaskPage, AgentTaskPageFilters, AgentTaskPriority,
    AgentTaskRepository, AgentTaskStatus, EvidenceBindingUpdate, MAX_START_DELAY_DAYS,
    PostgresAgentTaskRepository, cancel_pending_retries, carries_execution_pin,
    validate_start_not_before,
};
pub use agent_write_trace_policy::{
    AgentWriteTracePolicyRepository, PostgresAgentWriteTracePolicyRepository, ResolvedTracePolicy,
    TracePolicySource,
};
pub use agent_controller_core::AiReviewLanguage;
pub use ai_review::{
    AiReviewBlock, AiReviewBranchCase, AiReviewCondition, AiReviewConditionContext,
    AiReviewGeneration, AiReviewProcess, AiReviewProcessConfig, AiReviewProcessStage,
    AiReviewReviewer, AiReviewRule, AiReviewRuleConfig, AiReviewRuleRepository, AiReviewRun,
    AiReviewRunState, AiReviewSelection, AiReviewSequenceMode, AiReviewTreeSelection,
    AiReviewTriggerMode, MAX_REVIEWERS,
    ManualAiReviewRerun, NewAiReviewReviewer, NewAiReviewRun, PostgresAiReviewRuleRepository,
};
pub use ai_review_follow_up::{
    AiReviewFollowUpKey, AiReviewFollowUpRepository, PostgresAiReviewFollowUpRepository,
};
pub use ai_review_eval::{
    AiReviewEvalCase, AiReviewEvalRepository, AiReviewEvalRun, NewAiReviewEvalCase,
    NewAiReviewEvalRun, PostgresAiReviewEvalRepository,
};
pub use ai_review_process_task::{
    AiReviewProcessTask, AiReviewProcessTaskKind, AiReviewProcessTaskRepository,
    PostgresAiReviewProcessTaskRepository, deterministic_process_task_id,
};
pub use ai_review_reviewer::{
    AiReviewReviewerJob, AiReviewReviewerKind, AiReviewReviewerRepository, AiReviewReviewerResult,
    PostgresAiReviewReviewerRepository,
};
pub use ai_review_summary::{
    AiReviewSummary, AiReviewSummaryIdentity, AiReviewSummaryRepository,
    PostgresAiReviewSummaryRepository,
};
pub use branch_protection::{
    BranchProtection, BranchProtectionRepository, InheritedBranchProtectionDefault,
    OrgBranchProtectionDefault, PostgresBranchProtectionRepository, matching_rule,
};
pub use check_run::{
    Annotation, CheckConclusion, CheckRun, CheckRunRepository, CheckStatus, NewAnnotation,
    PostgresCheckRunRepository,
};
pub use checkpoint::{
    Checkpoint, CheckpointArtifact, CheckpointRepository, CheckpointState, NewCheckpoint,
    PostgresCheckpointRepository, canonical_json_bytes,
};
pub use commit_comment::{
    CommentAttribution, CommentCategory, CommentSeverity, CommentTarget, CommitComment,
    CommitCommentRepository, DiffAnchor, DiffSide, PostgresCommitCommentRepository, ReplyTo,
    ReviewTaskHistory, ReviewTaskState, is_unresolved_blocking_review_task,
    validate_review_task_transition,
};
pub use commit_index::{
    BranchMetadataRow, CommitIndexRepository, IndexedCommit, NewCommit,
    PostgresCommitIndexRepository,
};
pub use context_pack::{
    ContextPack, ContextPackRepository, NewContextPack, PostgresContextPackRepository,
};
pub use conversation::{
    ConversationEvent, ConversationMode, ConversationRepository, ConversationSession,
    ConversationVersionApproval, ConversationVisibility, ExploreRequest, ExploreTurn,
    NewConversationEvent, NewConversationSession, PostgresConversationRepository,
    QUESTION_STUCK_AFTER_SECS, QuestionRow, QuestionStatus, question_status,
    refuse_reserved_shapes_on_plain_append,
};
pub use dyn_system_param::{
    definition as dyn_system_param_definition, DYNAMIC_PARAMETERS, DynParamKind,
    DynSystemParamDefinition, DynSystemParamView, DynSystemParams,
    VALIDATION_AUTOMATIC_MAX_ACTIVE, VALIDATION_BUILD_PROFILES,
    VALIDATION_DISPATCHER_LEASE_DEFAULT_SECONDS, VALIDATION_DISPATCHER_LEASE_SECONDS,
    VALIDATION_DISPATCHER_MAX_ACTIVE, VALIDATION_OPERATOR_MAX_ACTIVE,
};
pub use external_issue::{
    ExternalIssue, ExternalIssueComment, ExternalIssueKind, ExternalIssueRepository,
    PostgresExternalIssueRepository,
};
pub use external_operation::{
    ExternalOperation, ExternalOperationRepository, ExternalOperationStatus,
    PostgresExternalOperationRepository,
};
pub use lfs::{LfsObjectMeta, LfsObjectMetaRepository, PostgresLfsObjectMetaRepository};
pub use mcp_audit::McpAuditPublisher;
pub use merge_request::{
    MergeRequest, MergeRequestRepository, MergeRequestStatus, PostgresMergeRequestRepository,
};
pub use mirror::{MirrorConfig, MirrorDirection, MirrorRepository, MirrorSyncWork, PostgresMirrorRepository};
pub use model_catalog::rehash_standing_checks;
pub use model_catalog::{
    CatalogEntity, CatalogKind, ModelCatalogRepository, PostgresModelCatalogRepository,
};
pub use mr_requested_reviewer::{
    MrRequestedReviewerRepository, PostgresMrRequestedReviewerRepository,
};
pub use mr_review::{
    MrReview, MrReviewRepository, PostgresMrReviewRepository, ReviewAuthorKind, ReviewState,
    required_approvals_satisfied, required_human_approvals_satisfied,
};
pub use organization::{
    AgentRunJournalSettings, OrgKind, Organization, OrganizationRepository,
    PostgresOrganizationRepository,
};
pub use release::{PostgresReleaseRepository, Release, ReleaseAsset, ReleaseRepository};
pub use repo_default_reviewer::{
    PostgresRepoDefaultReviewerRepository, RepoDefaultReviewerRepository,
};
pub use repo_star::{PostgresRepoStarRepository, RepoStarRepository};
pub use risk_policy::{
    RISK_POLICY_VERSION, RiskClass, RiskDecision, RiskFacts, evaluate as evaluate_risk,
    observe_changed_paths,
};
pub use role_binding::{
    Effect, PolicyLine, PostgresRoleBindingRepository, Role, RoleBinding, RoleBindingRepository,
};
pub use system_repository::{
    PostgresSystemRepositoryRepository, SystemRepository, SystemRepositoryRepository,
    SystemRepositoryRole,
};
pub use task_reference::{
    PostgresTaskReferenceRepository, TaskReference, TaskReferencePattern, TaskReferenceRepository,
    extract_references, resolve_reference_url,
};
pub use task_tracker::{HttpTaskTrackerConnector, TaskTrackerConnector};
pub use validation_autostart::{PostgresValidationAutostartRepository, ValidationAutostart};
pub use working_agreement::{
    PlatformAgreementLayer, PostgresWorkingAgreementDeclarationRepository,
    WorkingAgreementDeclarationRepository,
};

/// A repository's visibility (NF-9, `tasks/new_features_plan.md` §3.1).
///
/// Three-valued as of NF-36. `Public` was deliberately withheld until a
/// real anonymous-read path existed to differentiate it from `Internal`
/// (`0033-repository-visibility-and-archived-at.sql`'s own doc) — that
/// path is `Authorizer::enforce_anonymous`/
/// `apps/server::authn::authenticate_or_anonymous`, added the same task
/// this variant landed in (`0041-repository-public-visibility.sql`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RepoVisibility {
    /// Governed strictly by `ORG_ROLE_BINDING`s — today's behaviour,
    /// preserved exactly, and the default for every repository (new or
    /// pre-existing, via the migration's own column default).
    Private,
    /// Any authenticated caller may `read` (clone/fetch), bypassing role
    /// bindings entirely for that one action. Write/Admin/Grant are
    /// unaffected — this is a read-visibility switch, not a second role.
    Internal,
    /// NF-36: any caller may `read` (clone/fetch/browse), authenticated
    /// or not — the one visibility value an unauthenticated caller can
    /// ever see content through. Write/Admin/Grant are unaffected, same
    /// as `Internal`.
    Public,
}

impl RepoVisibility {
    pub fn as_str(&self) -> &'static str {
        match self {
            RepoVisibility::Private => "private",
            RepoVisibility::Internal => "internal",
            RepoVisibility::Public => "public",
        }
    }

    /// Parses the stored/wire form. Inherent method rather than `FromStr`
    /// so the error is `common::Error::InvalidInput`, matching
    /// `role_binding::Role::parse`'s precedent.
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "private" => Ok(RepoVisibility::Private),
            "internal" => Ok(RepoVisibility::Internal),
            "public" => Ok(RepoVisibility::Public),
            other => Err(Error::InvalidInput(format!(
                "unknown visibility {other:?} (expected `private`, `internal`, or `public`)"
            ))),
        }
    }
}

impl fmt::Display for RepoVisibility {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    pub id: RepoId,
    pub org_id: Option<Uuid>,
    pub path: RepoPath,
    pub disk_path: String,
    pub created_at: DateTime<Utc>,
    /// The repository this one was directly forked from (P1-8,
    /// `ARCHITECTURE.md` §4.6). `None` for a non-fork repository.
    pub fork_parent_id: Option<RepoId>,
    /// The root of the whole fork tree — the same value for every
    /// repository in one network, so "all forks in this network" is one
    /// indexed query (`list_fork_network`) instead of a recursive walk up
    /// `fork_parent_id` chains. `None` for a non-fork repository.
    pub fork_network_id: Option<RepoId>,
    /// NF-9: `private` (the default, current behaviour) or `internal`
    /// (any authenticated caller may read it).
    pub visibility: RepoVisibility,
    /// NF-9b: when this repository was archived, if it was. `Some` denies
    /// `Write` (only) in `CasbinAuthorizer::enforce` — `Admin` stays live
    /// so an archived repository can still be unarchived.
    pub archived_at: Option<DateTime<Utc>>,
    /// Backlog item 2: a free-text repository description, shown on the
    /// "about this repository" sidebar. `None` (the default) means never
    /// set — distinct from `Some(String::new())` (deliberately cleared).
    pub description: Option<String>,
}

/// One `ORG_ROLE_BINDING` that applies to a repository — either attached
/// to the repository's own org node or inherited from an ancestor.
///
/// **Amended 2026-07-28 (P1-5).** Until now this was a two-field
/// placeholder (`subject`, `role: String`) with a doc comment saying the
/// real shape was P1-4/P1-5's job. It is now that real shape: `role` is
/// the typed [`role_binding::Role`], and the two fields the placeholder was
/// missing — *where* in the tree the grant sits (`org_path`) and whether
/// it grants or refuses (`effect`) — are what make most-specific-wins
/// resolvable at all. Amended rather than superseded by a new type, per the
/// precedent P1-1 set for `MetadataRepository`/`IdentityProvider`/
/// `SecretStore` (see `tasks/phase-1-context.md`): the trait method that
/// returns it was always meant to mean this.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Permission {
    pub subject: String,
    pub role: role_binding::Role,
    pub effect: role_binding::Effect,
    /// The `ltree` path of the org node the binding is attached to. Equal
    /// to the repository's own org path for a directly-attached binding,
    /// a strict prefix of it for an inherited one.
    pub org_path: String,
}

#[async_trait]
pub trait MetadataRepository: Send + Sync {
    /// `id` is the caller-generated `RepoId` (`RepoId::generate()`) that
    /// already determined the on-disk directory via `RepositoryStorage`
    /// — **must** be stored verbatim as the row's PK, not left for
    /// Postgres to mint its own via a column default, or the metadata
    /// row and the actual bare-repo directory silently diverge.
    async fn create_repository(
        &self,
        id: RepoId,
        path: RepoPath,
        org_id: Option<Uuid>,
        disk_path: &str,
    ) -> Result<Repository>;
    async fn get_repository(&self, id: RepoId) -> Result<Repository>;
    /// Human-facing lookup direction: resolves the path a client addresses
    /// a repo by (§ the git-HTTP route, PFIX-2) into its stable [`RepoId`].
    /// `org_id` narrows the lookup once P1-4 populates it; `None` matches
    /// today's single global (org-less) path space.
    async fn resolve_path(&self, path: RepoPath, org_id: Option<Uuid>) -> Result<RepoId>;
    /// Resolves the *org-qualified* address a client uses for a repository
    /// owned by an org node: the node's `ltree` path with `.` replaced by
    /// `/`, then the repository's own [`RepoPath`] — so an org at
    /// `acme.platform` owning a repo at `backend` is addressed as
    /// `acme/platform/backend` (P1-5).
    ///
    /// This exists because [`resolve_path`](Self::resolve_path) can only
    /// address the org-less path space (`org_id IS NULL`) or an org whose
    /// id the caller already knows — neither of which a `git clone` URL
    /// carries. Longest org path wins, so a nested org is never shadowed
    /// by a shallower one that happens to prefix it.
    async fn resolve_org_qualified_path(&self, address: &str) -> Result<RepoId>;
    /// Every `ORG_ROLE_BINDING` that applies to this repository —
    /// attached to its own org node or inherited from an ancestor —
    /// **most-specific-first** (see
    /// [`RoleBindingRepository::list_policy_lines`](role_binding::RoleBindingRepository::list_policy_lines)
    /// for why that ordering is produced in SQL).
    ///
    /// A repository with no `org_id` returns an **empty list, not an
    /// error**: it sits outside the org tree, so there is genuinely no
    /// policy attached to it. See `apps/server`'s authorization module and
    /// `tasks/phase-1-context.md`'s P1-5 entry for what callers must do
    /// with that emptiness — it is a deliberate, tracked decision, not an
    /// oversight.
    async fn list_permissions(&self, id: RepoId) -> Result<Vec<Permission>>;
    async fn cas_update_ref(&self, id: RepoId, name: &str, old: Oid, new: Oid) -> Result<()>;

    /// Records a repository as a fork (P1-8, `ARCHITECTURE.md` §4.6) — the
    /// metadata half of forking; `GitBackend::create_repo_as_fork` is the
    /// on-disk half, and the caller (`repos.rs`) is expected to have
    /// already called that before this. Deliberately a separate method
    /// from [`create_repository`](Self::create_repository) rather than two
    /// new optional parameters on it: `create_repository` has many
    /// existing call sites for the overwhelmingly common non-fork case,
    /// and every one of them would need touching for a feature that's
    /// genuinely optional per-repository.
    async fn create_fork_repository(
        &self,
        id: RepoId,
        path: RepoPath,
        org_id: Option<Uuid>,
        disk_path: &str,
        fork_parent_id: RepoId,
        fork_network_id: RepoId,
    ) -> Result<Repository>;

    /// Every repository in `network_id`'s fork network, including the
    /// network root itself — the one indexed query `fork_network_id`
    /// exists to make possible (§4.6). The root's own `fork_network_id` is
    /// `NULL` (it isn't a fork of anything), so this matches on `id =
    /// network_id` **or** `fork_network_id = network_id` rather than
    /// requiring every root to carry a self-referential value.
    async fn list_fork_network(&self, network_id: RepoId) -> Result<Vec<Repository>>;

    /// Every repository this platform knows about (P3-3, `apps/server::gc`'s
    /// own periodic maintenance sweep). Deliberately unpaginated and
    /// unfiltered for now — a real deployment at a scale where this
    /// matters would want batching (so one sweep tick doesn't hold a
    /// giant result set) and per-repo scheduling smarter than "gc
    /// everything every tick" (staggered by size/last-gc time, not a
    /// thundering herd) — out of scope for this phase, same "baseline,
    /// not yet an SLO" class of scope limit `tasks/phase-3-scale-out.md`'s
    /// own P3-1/P3-9 rows already accept, recorded rather than silently
    /// assumed away.
    async fn list_all_repository_ids(&self) -> Result<Vec<RepoId>>;

    /// "Наброски" idea #1 (`tasks/impr_and_errors.md`): a real, indexed
    /// `WHERE org_id = $1` query (the composite index
    /// `repository_org_id_path_key` already leads with `org_id`, so this
    /// needs no new index) — `repos::list_repos`'s own real motivation:
    /// a "Project" view listing just its own repos must not sweep and
    /// ACL-check every repository on the whole platform to find them,
    /// the way the unscoped `list_all_repository_ids` above deliberately
    /// still does for the general case. Direct match only — a repo
    /// attached to a *descendant* org node (a sub-project, say) is not
    /// included; that's a different, broader question this method
    /// doesn't answer.
    async fn list_repository_ids_by_org(&self, org_id: Uuid) -> Result<Vec<RepoId>>;

    /// UI: real last-activity time per repo, for `GET /repos`'s own
    /// "which repos have moved recently" question — found live to be a
    /// real gap (the list showed every repo with no way to tell freshness
    /// or which org owned what). `ref.updated_at` (`refs::reconcile`'s own
    /// real `ON CONFLICT ... updated_at = now()`) is the actual signal: a
    /// repo's newest ref update is exactly "the last real push landed,"
    /// not `repository.created_at` (which never moves again after the row
    /// is first inserted). One bulk query for the whole visible list
    /// (`repo_id = ANY($1)`), not N — this rides the same "flat, fine at
    /// today's scale" list already accepted for `list_repos` itself, but
    /// there's no reason to turn one bulk-queryable question into N round
    /// trips just because the caller loop already has one. A repo with no
    /// ref rows at all (freshly created, never pushed to) is simply
    /// absent from the returned map — the caller falls back to
    /// `Repository::created_at`, the same "no activity yet" answer a
    /// brand-new repo actually has.
    async fn last_activity_at(
        &self,
        repo_ids: &[RepoId],
    ) -> Result<std::collections::HashMap<RepoId, DateTime<Utc>>>;

    /// NF-9: sets a repository's visibility. Returns the updated row so
    /// the caller (`repos.rs`) can respond with the real post-write state
    /// rather than assuming the write matched what was asked.
    async fn set_repository_visibility(
        &self,
        id: RepoId,
        visibility: RepoVisibility,
    ) -> Result<Repository>;

    /// NF-9b: archives or unarchives a repository. `archived_at` is set to
    /// the current time on archive, `NULL` on unarchive — never
    /// caller-supplied, so the timestamp always reflects when the write
    /// actually happened, not a client's clock.
    async fn set_repository_archived(&self, id: RepoId, archived: bool) -> Result<Repository>;

    /// Backlog item 2: sets (or, given `None`, clears) a repository's
    /// description.
    async fn set_repository_description(
        &self,
        id: RepoId,
        description: Option<&str>,
    ) -> Result<Repository>;

    /// NF-37: whether any *other* repository's `fork_network_id` points
    /// at `id` — the one fact `repos::delete_repo` needs to refuse
    /// deleting a repository forks still depend on. `fork_network_id` is
    /// always the *transitive* root (`repos::fork_repo`'s own
    /// `source.fork_network_id.unwrap_or(source_id)`), never an immediate
    /// parent, so this single check is complete: a repository that is
    /// itself a fork but that nothing has ever forked *from* is always
    /// safe to delete, regardless of its own `fork_parent_id`.
    async fn is_fork_network_root_with_live_forks(&self, id: RepoId) -> Result<bool>;

    /// NF-37: deletes the `repository` row outright. Every table with a
    /// real `repo_id` foreign key (`commit_index`, `commit_embedding`,
    /// `merge_request`, `branch_metadata`, `code_symbol_occurrence`,
    /// `decision_record`, `agent_provenance`, `commit_comment`, `secret`,
    /// `webhook_config`, `task_reference`, `mr_status_check`, `lfs_object_meta`,
    /// `organization.repo_id`) is `ON DELETE CASCADE` (or `SET NULL` for
    /// `fork_parent_id`/`fork_network_id` themselves) already — Postgres
    /// does that relational cleanup for free, this call is the one thing
    /// that triggers it. What this does **not** clean up on its own:
    /// the on-disk git directory, the search indexes, and blob-store
    /// (LFS) objects — none of the three is a Postgres table a cascade
    /// can reach, so `repos::delete_repo` (this method's one real
    /// caller) handles all three itself, in the right order relative to
    /// this call: LFS objects are *listed* before this runs (their own
    /// `lfs_object_meta` rows cascade away the instant this succeeds, so
    /// that's the last chance to learn which `BlobStore` keys existed),
    /// then actually deleted after; the on-disk directory and the
    /// `RepositoryDeleted` event (which `search_indexer`/
    /// `code_search_indexer`'s own consumers act on) both follow this
    /// call too. `Ok(())` even if `id` was already gone (delete is
    /// naturally idempotent; the caller already confirmed existence via
    /// its own `get_repository` before reaching here).
    async fn delete_repository(&self, id: RepoId) -> Result<()>;
}

pub struct PostgresMetadataRepository {
    pool: PgPool,
}

impl PostgresMetadataRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

type RepositoryRow = (
    Uuid,
    Option<Uuid>,
    String,
    String,
    DateTime<Utc>,
    Option<Uuid>,
    Option<Uuid>,
    String,
    Option<DateTime<Utc>>,
    Option<String>,
);

fn row_to_repository(row: RepositoryRow) -> Result<Repository> {
    Ok(Repository {
        id: RepoId::new(row.0),
        org_id: row.1,
        path: RepoPath::new(row.2)?,
        disk_path: row.3,
        created_at: row.4,
        fork_parent_id: row.5.map(RepoId::new),
        fork_network_id: row.6.map(RepoId::new),
        visibility: RepoVisibility::parse(&row.7)?,
        archived_at: row.8,
        description: row.9,
    })
}

#[async_trait]
impl MetadataRepository for PostgresMetadataRepository {
    async fn create_repository(
        &self,
        id: RepoId,
        path: RepoPath,
        org_id: Option<Uuid>,
        disk_path: &str,
    ) -> Result<Repository> {
        let row: RepositoryRow = sqlx::query_as(
            "INSERT INTO repository (id, org_id, path, disk_path) VALUES ($1, $2, $3, $4) \
             RETURNING id, org_id, path, disk_path, created_at, fork_parent_id, fork_network_id, visibility, archived_at, description",
        )
        .bind(id.as_uuid())
        .bind(org_id)
        .bind(path.as_str())
        .bind(disk_path)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row_to_repository(row)
    }

    async fn get_repository(&self, id: RepoId) -> Result<Repository> {
        let row: Option<RepositoryRow> = sqlx::query_as(
            "SELECT id, org_id, path, disk_path, created_at, fork_parent_id, fork_network_id, visibility, archived_at, description \
             FROM repository WHERE id = $1",
        )
        .bind(id.as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row_to_repository(row.ok_or_else(|| Error::NotFound(format!("repository {id}")))?)
    }

    async fn resolve_path(&self, path: RepoPath, org_id: Option<Uuid>) -> Result<RepoId> {
        let row: Option<(Uuid,)> = match org_id {
            Some(org_id) => {
                sqlx::query_as("SELECT id FROM repository WHERE org_id = $1 AND path = $2")
                    .bind(org_id)
                    .bind(path.as_str())
                    .fetch_optional(&self.pool)
                    .await
            }
            None => {
                sqlx::query_as("SELECT id FROM repository WHERE org_id IS NULL AND path = $1")
                    .bind(path.as_str())
                    .fetch_optional(&self.pool)
                    .await
            }
        }
        .map_err(|e| Error::Other(e.to_string()))?;

        row.map(|(id,)| RepoId::new(id))
            .ok_or_else(|| Error::NotFound(format!("repository {path}")))
    }

    async fn resolve_org_qualified_path(&self, address: &str) -> Result<RepoId> {
        // One query rather than "try every split point of the address":
        // the join reconstructs each candidate repository's full address
        // (`replace(org.path, '.', '/') || '/' || repo.path`) and compares
        // it to what the client asked for. `ORDER BY nlevel(o.path) DESC`
        // makes the deepest org win, so `acme/platform/backend` resolves
        // against org `acme.platform` even if an org `acme` also owns a
        // repo whose own path is literally `platform/backend`.
        let row: Option<(Uuid,)> = sqlx::query_as(
            "SELECT r.id FROM repository r JOIN organization o ON o.id = r.org_id \
             WHERE replace(o.path::text, '.', '/') || '/' || r.path = $1 \
             ORDER BY nlevel(o.path) DESC LIMIT 1",
        )
        .bind(address)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row.map(|(id,)| RepoId::new(id))
            .ok_or_else(|| Error::NotFound(format!("repository {address}")))
    }

    async fn list_permissions(&self, id: RepoId) -> Result<Vec<Permission>> {
        // `o.path @> ro.path` is "o is an ancestor **or self** of the
        // repository's own org node" — self included deliberately, since
        // the repo's own *org* node is the most specific *org-level*
        // place a binding can sit. `OR o.repo_id = r.id` (NF-25) adds the
        // repository's own **synthetic** node, one level deeper still —
        // it can never match the ancestor-or-self test above (its path is
        // a strict descendant of `ro.path`, never an ancestor of it), so
        // without this clause a repo-scoped binding would silently never
        // appear here at all. `nlevel(o.path) DESC` still sorts it first
        // by construction, same as every other node here. Ordering
        // matches `list_policy_lines`'s, for the same reasons (see its
        // doc).
        let rows: Vec<(String, String, String, String)> = sqlx::query_as(
            "SELECT b.subject, b.role, b.effect, o.path::text \
             FROM repository r \
             JOIN organization ro ON ro.id = r.org_id \
             JOIN organization o ON (o.path @> ro.path OR o.repo_id = r.id) \
             JOIN org_role_binding b ON b.org_id = o.id \
             WHERE r.id = $1 \
             ORDER BY nlevel(o.path) DESC, (b.effect = 'deny') DESC, b.subject, b.role",
        )
        .bind(id.as_uuid())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        rows.into_iter()
            .map(|(subject, role, effect, org_path)| {
                Ok(Permission {
                    subject,
                    role: role_binding::Role::parse(&role)?,
                    effect: role_binding::Effect::parse(&effect)?,
                    org_path,
                })
            })
            .collect()
    }

    async fn cas_update_ref(&self, _id: RepoId, _name: &str, _old: Oid, _new: Oid) -> Result<()> {
        Err(Error::NotImplemented(
            "MetadataRepository::cas_update_ref — intentionally unimplemented, not pending. \
             Refs are CAS'd by git on disk while transport rides the git binary (ARCHITECTURE.md \
             §3.3, ratified 2026-07-28); the `ref` table is a read-model mirrored by a \
             reference-transaction hook, never a write boundary, so a CAS against it would be a \
             second opinion about state git already committed. Concurrent writers are serialised \
             by the per-repo write lease instead. This method becomes meaningful only if transport \
             moves in-process (Phase 3+, §6) and we own the ref write.",
        ))
    }

    async fn create_fork_repository(
        &self,
        id: RepoId,
        path: RepoPath,
        org_id: Option<Uuid>,
        disk_path: &str,
        fork_parent_id: RepoId,
        fork_network_id: RepoId,
    ) -> Result<Repository> {
        let row: RepositoryRow = sqlx::query_as(
            "INSERT INTO repository (id, org_id, path, disk_path, fork_parent_id, fork_network_id) \
             VALUES ($1, $2, $3, $4, $5, $6) \
             RETURNING id, org_id, path, disk_path, created_at, fork_parent_id, fork_network_id, visibility, archived_at, description",
        )
        .bind(id.as_uuid())
        .bind(org_id)
        .bind(path.as_str())
        .bind(disk_path)
        .bind(fork_parent_id.as_uuid())
        .bind(fork_network_id.as_uuid())
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row_to_repository(row)
    }

    async fn list_fork_network(&self, network_id: RepoId) -> Result<Vec<Repository>> {
        let rows: Vec<RepositoryRow> = sqlx::query_as(
            "SELECT id, org_id, path, disk_path, created_at, fork_parent_id, fork_network_id, visibility, archived_at, description \
             FROM repository WHERE id = $1 OR fork_network_id = $1 ORDER BY created_at",
        )
        .bind(network_id.as_uuid())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        rows.into_iter().map(row_to_repository).collect()
    }

    async fn list_all_repository_ids(&self) -> Result<Vec<RepoId>> {
        let rows: Vec<(Uuid,)> = sqlx::query_as("SELECT id FROM repository ORDER BY id")
            .fetch_all(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(rows.into_iter().map(|(id,)| RepoId::new(id)).collect())
    }

    async fn list_repository_ids_by_org(&self, org_id: Uuid) -> Result<Vec<RepoId>> {
        let rows: Vec<(Uuid,)> =
            sqlx::query_as("SELECT id FROM repository WHERE org_id = $1 ORDER BY id")
                .bind(org_id)
                .fetch_all(&self.pool)
                .await
                .map_err(|e| Error::Other(e.to_string()))?;
        Ok(rows.into_iter().map(|(id,)| RepoId::new(id)).collect())
    }

    async fn last_activity_at(
        &self,
        repo_ids: &[RepoId],
    ) -> Result<std::collections::HashMap<RepoId, DateTime<Utc>>> {
        if repo_ids.is_empty() {
            return Ok(std::collections::HashMap::new());
        }
        let ids: Vec<Uuid> = repo_ids.iter().map(|id| id.as_uuid()).collect();
        let rows: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(
            "SELECT repo_id, MAX(updated_at) FROM ref WHERE repo_id = ANY($1) GROUP BY repo_id",
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        Ok(rows
            .into_iter()
            .map(|(id, at)| (RepoId::new(id), at))
            .collect())
    }

    async fn set_repository_visibility(
        &self,
        id: RepoId,
        visibility: RepoVisibility,
    ) -> Result<Repository> {
        let row: Option<RepositoryRow> = sqlx::query_as(
            "UPDATE repository SET visibility = $2 WHERE id = $1 \
             RETURNING id, org_id, path, disk_path, created_at, fork_parent_id, fork_network_id, visibility, archived_at, description",
        )
        .bind(id.as_uuid())
        .bind(visibility.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row_to_repository(row.ok_or_else(|| Error::NotFound(format!("repository {id}")))?)
    }

    async fn set_repository_archived(&self, id: RepoId, archived: bool) -> Result<Repository> {
        // `archived_at` is set from Postgres's own clock (`now()`), never
        // a caller-supplied timestamp -- see the trait doc.
        let row: Option<RepositoryRow> = sqlx::query_as(
            "UPDATE repository SET archived_at = CASE WHEN $2 THEN now() ELSE NULL END WHERE id = $1 \
             RETURNING id, org_id, path, disk_path, created_at, fork_parent_id, fork_network_id, visibility, archived_at, description",
        )
        .bind(id.as_uuid())
        .bind(archived)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row_to_repository(row.ok_or_else(|| Error::NotFound(format!("repository {id}")))?)
    }

    async fn set_repository_description(
        &self,
        id: RepoId,
        description: Option<&str>,
    ) -> Result<Repository> {
        let row: Option<RepositoryRow> = sqlx::query_as(
            "UPDATE repository SET description = $2 WHERE id = $1 \
             RETURNING id, org_id, path, disk_path, created_at, fork_parent_id, fork_network_id, visibility, archived_at, description",
        )
        .bind(id.as_uuid())
        .bind(description)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        row_to_repository(row.ok_or_else(|| Error::NotFound(format!("repository {id}")))?)
    }

    async fn is_fork_network_root_with_live_forks(&self, id: RepoId) -> Result<bool> {
        let (exists,): (bool,) =
            sqlx::query_as("SELECT EXISTS(SELECT 1 FROM repository WHERE fork_network_id = $1)")
                .bind(id.as_uuid())
                .fetch_one(&self.pool)
                .await
                .map_err(|e| Error::Other(e.to_string()))?;
        Ok(exists)
    }

    async fn delete_repository(&self, id: RepoId) -> Result<()> {
        sqlx::query("DELETE FROM repository WHERE id = $1")
            .bind(id.as_uuid())
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_path(prefix: &str) -> RepoPath {
        RepoPath::new(format!("{prefix}-{}", Uuid::new_v4().simple())).unwrap()
    }

    #[tokio::test]
    async fn create_then_get_repository_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);
        let path = unique_path("meta");

        let id = RepoId::generate();
        let created = repo
            .create_repository(id, path.clone(), None, "/data/repos/meta.git")
            .await
            .unwrap();
        assert_eq!(
            created.id, id,
            "the stored id must be the caller-generated RepoId, not a DB-minted one"
        );
        assert_eq!(created.path, path);
        assert_eq!(created.org_id, None);
        assert_eq!(created.disk_path, "/data/repos/meta.git");

        let fetched = repo.get_repository(created.id).await.unwrap();
        assert_eq!(fetched.id, created.id);
        assert_eq!(fetched.disk_path, created.disk_path);
        assert_eq!(
            fetched.fork_parent_id, None,
            "a normal repository must not carry fork lineage"
        );
        assert_eq!(fetched.fork_network_id, None);
    }

    /// NF-37: `is_fork_network_root_with_live_forks` is the one real fact
    /// `repos::delete_repo` refuses a deletion on -- a network root with a
    /// real, live fork reports `true`; the fork itself (whose own
    /// `fork_network_id` points at a *different* row, the root) reports
    /// `false`, since nothing's `fork_network_id` points at the fork
    /// itself. An ordinary, never-forked repository also reports `false`.
    #[tokio::test]
    async fn is_fork_network_root_with_live_forks_is_true_only_for_a_root_with_a_real_fork() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);

        let root_id = RepoId::generate();
        repo.create_repository(root_id, unique_path("root"), None, "/data/repos/root.git")
            .await
            .unwrap();
        let fork_id = RepoId::generate();
        repo.create_fork_repository(
            fork_id,
            unique_path("fork"),
            None,
            "/data/repos/fork.git",
            root_id,
            root_id,
        )
        .await
        .unwrap();

        assert!(
            repo.is_fork_network_root_with_live_forks(root_id)
                .await
                .unwrap(),
            "the network root has a real, live fork"
        );
        assert!(
            !repo
                .is_fork_network_root_with_live_forks(fork_id)
                .await
                .unwrap(),
            "the fork itself has no forks of its own"
        );

        let never_forked_id = RepoId::generate();
        repo.create_repository(
            never_forked_id,
            unique_path("standalone"),
            None,
            "/data/repos/standalone.git",
        )
        .await
        .unwrap();
        assert!(
            !repo
                .is_fork_network_root_with_live_forks(never_forked_id)
                .await
                .unwrap(),
            "an ordinary repository has no forks"
        );
    }

    /// NF-37: `delete_repository` actually removes the row, and does so
    /// idempotently -- a second delete of an already-gone repository must
    /// not error (`repos::delete_repo`'s own doc: the caller already
    /// confirmed existence before reaching here, so idempotency here is a
    /// safety margin, not something normal operation relies on).
    #[tokio::test]
    async fn delete_repository_removes_the_row_and_is_idempotent() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);
        let id = RepoId::generate();
        repo.create_repository(
            id,
            unique_path("todelete"),
            None,
            "/data/repos/todelete.git",
        )
        .await
        .unwrap();

        repo.delete_repository(id).await.unwrap();
        assert!(
            matches!(repo.get_repository(id).await, Err(Error::NotFound(_))),
            "the row must actually be gone"
        );

        repo.delete_repository(id).await.unwrap();
    }

    /// The literal text of `0034-unclaimed-org-repo-backfill.sql`, brought
    /// in at compile time so a moved/renamed migration file is a build
    /// failure for this test, not a silent skip
    /// (`IMPLEMENTATION_PRINCIPLES.md` §4b).
    const MIGRATION_0034: &str =
        include_str!("../../../db/changelogs/0034-unclaimed-org-repo-backfill.sql");

    /// NF-11 (`tasks/new_features_plan.md`): the DoD's own test, "no
    /// repository row has a null org_id after the backfill," proven by
    /// running `0034`'s own two changesets -- read from the file itself
    /// (`MIGRATION_0034`, via `test_support::extract_changeset`), not a
    /// hand-retyped copy (`IMPLEMENTATION_PRINCIPLES.md` §4b: a copy
    /// verifies itself, not the migration, and stays green through an
    /// edited/inverted/dropped statement in the real file) -- against the
    /// real `organization`/`repository` tables in a fresh ephemeral
    /// database (where the real migration itself is already a no-op,
    /// since no repository rows exist yet when it applies during
    /// `apply_changelogs`, and the id/parent_id/name/slug/org_id shape
    /// these statements touch is unchanged by every later migration).
    /// This proves the *mechanism*: an org-less repo is assigned to
    /// `unclaimed`, an already org-scoped repo is left alone, and no
    /// `org_id` is null afterward.
    #[tokio::test]
    async fn the_nf11_backfill_query_assigns_every_org_less_repo_to_unclaimed_and_leaves_scoped_ones_alone()
     {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool.clone());
        let orgs = PostgresOrganizationRepository::new(pool.clone());

        let real_org = orgs
            .create_organization(
                common::OrgId::generate(),
                None,
                "Acme",
                common::OrgSlug::new(format!("acme_{}", Uuid::new_v4().simple())).unwrap(),
            )
            .await
            .unwrap();

        let org_less_id = RepoId::generate();
        repo.create_repository(
            org_less_id,
            unique_path("orgless"),
            None,
            "/data/repos/orgless.git",
        )
        .await
        .unwrap();
        let scoped_id = RepoId::generate();
        repo.create_repository(
            scoped_id,
            unique_path("scoped"),
            Some(real_org.id.as_uuid()),
            "/data/repos/scoped.git",
        )
        .await
        .unwrap();

        // The migration file's own two changesets -- read from disk (via
        // `include_str!` above), not retyped -- run exactly as written.
        let create_unclaimed_org = test_support::extract_changeset(
            MIGRATION_0034,
            "ai-author:0034-unclaimed-org-repo-backfill-create-org",
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(create_unclaimed_org))
            .execute(&pool)
            .await
            .unwrap();
        let assign_org_less_repos = test_support::extract_changeset(
            MIGRATION_0034,
            "ai-author:0034-unclaimed-org-repo-backfill-assign-repos",
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(assign_org_less_repos))
            .execute(&pool)
            .await
            .unwrap();

        let (unclaimed_id,): (Uuid,) = sqlx::query_as(
            "SELECT id FROM organization WHERE slug = 'unclaimed' AND parent_id IS NULL",
        )
        .fetch_one(&pool)
        .await
        .unwrap();

        let backfilled = repo.get_repository(org_less_id).await.unwrap();
        assert_eq!(
            backfilled.org_id,
            Some(unclaimed_id),
            "an org-less repo must be assigned to 'unclaimed'"
        );

        let untouched = repo.get_repository(scoped_id).await.unwrap();
        assert_eq!(
            untouched.org_id,
            Some(real_org.id.as_uuid()),
            "an already org-scoped repo must not be reassigned"
        );

        // Scoped to this test's own two repos, not a bare `WHERE org_id IS
        // NULL` -- a real flake found by hand: every test in this crate
        // shares one ephemeral database for the whole binary run (see
        // `test-support`'s own doc), so an unscoped count here races any
        // *other* concurrently-running test that creates its own org-less
        // repo (e.g. `list_permissions_on_an_org_less_repository_is_empty_not_an_error`),
        // spuriously failing this assertion even though this test's own
        // backfill behaved correctly.
        let (remaining_null,): (i64,) =
            sqlx::query_as("SELECT count(*) FROM repository WHERE org_id IS NULL AND id = ANY($1)")
                .bind([org_less_id.as_uuid(), scoped_id.as_uuid()])
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(
            remaining_null, 0,
            "no repository row should have a null org_id after the backfill"
        );
    }

    #[tokio::test]
    async fn create_fork_repository_records_its_lineage() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);
        let network_root_id = RepoId::generate();
        repo.create_repository(
            network_root_id,
            unique_path("upstream"),
            None,
            "/data/repos/upstream.git",
        )
        .await
        .unwrap();

        let fork_id = RepoId::generate();
        let fork = repo
            .create_fork_repository(
                fork_id,
                unique_path("fork"),
                None,
                "/data/repos/fork.git",
                network_root_id,
                network_root_id,
            )
            .await
            .unwrap();

        assert_eq!(fork.fork_parent_id, Some(network_root_id));
        assert_eq!(fork.fork_network_id, Some(network_root_id));

        let fetched = repo.get_repository(fork_id).await.unwrap();
        assert_eq!(fetched.fork_parent_id, Some(network_root_id));
        assert_eq!(fetched.fork_network_id, Some(network_root_id));
    }

    /// The §4.6 design point `fork_network_id` exists for: every repository
    /// in a network is one indexed query, including a fork-of-a-fork (whose
    /// own `fork_parent_id` is the intermediate fork, not the root) and the
    /// root itself (whose `fork_network_id` column is `NULL` — it isn't a
    /// fork of anything).
    #[tokio::test]
    async fn list_fork_network_returns_the_root_and_every_fork_including_forks_of_forks() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);
        let root_id = RepoId::generate();
        repo.create_repository(root_id, unique_path("root"), None, "/data/repos/root.git")
            .await
            .unwrap();

        let fork_a_id = RepoId::generate();
        repo.create_fork_repository(
            fork_a_id,
            unique_path("fork-a"),
            None,
            "/data/repos/fork-a.git",
            root_id,
            root_id,
        )
        .await
        .unwrap();
        // A fork of fork-a: fork_parent_id is fork-a, but fork_network_id
        // is still the *root* -- the whole point of the column being
        // separate from fork_parent_id.
        let fork_of_fork_id = RepoId::generate();
        repo.create_fork_repository(
            fork_of_fork_id,
            unique_path("fork-of-fork"),
            None,
            "/data/repos/fork-of-fork.git",
            fork_a_id,
            root_id,
        )
        .await
        .unwrap();

        // An unrelated repository, and an unrelated fork network, must not
        // show up in this network's listing.
        let unrelated_root_id = RepoId::generate();
        repo.create_repository(
            unrelated_root_id,
            unique_path("unrelated"),
            None,
            "/data/repos/unrelated.git",
        )
        .await
        .unwrap();
        let unrelated_fork_id = RepoId::generate();
        repo.create_fork_repository(
            unrelated_fork_id,
            unique_path("unrelated-fork"),
            None,
            "/data/repos/unrelated-fork.git",
            unrelated_root_id,
            unrelated_root_id,
        )
        .await
        .unwrap();

        let mut network = repo.list_fork_network(root_id).await.unwrap();
        network.sort_by_key(|r| r.id.as_uuid());
        let mut expected_ids = vec![root_id, fork_a_id, fork_of_fork_id];
        expected_ids.sort_by_key(|id| id.as_uuid());
        let actual_ids: Vec<RepoId> = network.iter().map(|r| r.id).collect();
        assert_eq!(
            actual_ids, expected_ids,
            "the network listing must be exactly the root plus its two forks, no more, no less"
        );

        let fork_of_fork = network.iter().find(|r| r.id == fork_of_fork_id).unwrap();
        assert_eq!(
            fork_of_fork.fork_parent_id,
            Some(fork_a_id),
            "a fork-of-a-fork's parent is the intermediate fork"
        );
        assert_eq!(
            fork_of_fork.fork_network_id,
            Some(root_id),
            "but its network is still the root, not the intermediate fork"
        );
    }

    /// P3-3: the gc scheduler's own discovery query. Unlike
    /// `list_fork_network` (scoped, so an exact-set assertion is
    /// meaningful), this is deliberately global/unscoped — the ephemeral
    /// test database is shared across every test in this binary, so this
    /// only asserts the *subset* property (every repo this test itself
    /// created is present), not an exact full list.
    #[tokio::test]
    async fn list_all_repository_ids_includes_every_created_repository() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);

        let id_a = RepoId::generate();
        repo.create_repository(
            id_a,
            unique_path("list-all-a"),
            None,
            "/data/repos/list-all-a.git",
        )
        .await
        .unwrap();
        let id_b = RepoId::generate();
        repo.create_repository(
            id_b,
            unique_path("list-all-b"),
            None,
            "/data/repos/list-all-b.git",
        )
        .await
        .unwrap();

        let all_ids = repo.list_all_repository_ids().await.unwrap();
        assert!(
            all_ids.contains(&id_a),
            "list_all_repository_ids must include a just-created repository"
        );
        assert!(
            all_ids.contains(&id_b),
            "list_all_repository_ids must include every just-created repository, not just the first"
        );
    }

    /// "Наброски" idea #1: a real "Project" view listing just its own
    /// repos needs this scoped to one `org_id`, not the unscoped sweep
    /// `list_all_repository_ids` deliberately still does.
    #[tokio::test]
    async fn list_repository_ids_by_org_is_scoped_to_one_org_not_the_global_list() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool.clone());
        let orgs = crate::organization::PostgresOrganizationRepository::new(pool);

        let org_a = common::OrgId::generate();
        orgs.create_organization(
            org_a,
            None,
            "Org A",
            common::OrgSlug::new(format!("orga{}", uuid::Uuid::new_v4().simple())).unwrap(),
        )
        .await
        .unwrap();
        let org_b = common::OrgId::generate();
        orgs.create_organization(
            org_b,
            None,
            "Org B",
            common::OrgSlug::new(format!("orgb{}", uuid::Uuid::new_v4().simple())).unwrap(),
        )
        .await
        .unwrap();

        let id_a = RepoId::generate();
        repo.create_repository(
            id_a,
            unique_path("byorg-a"),
            Some(org_a.as_uuid()),
            "/data/repos/byorg-a.git",
        )
        .await
        .unwrap();
        let id_b = RepoId::generate();
        repo.create_repository(
            id_b,
            unique_path("byorg-b"),
            Some(org_b.as_uuid()),
            "/data/repos/byorg-b.git",
        )
        .await
        .unwrap();
        let id_orgless = RepoId::generate();
        repo.create_repository(
            id_orgless,
            unique_path("byorg-none"),
            None,
            "/data/repos/byorg-none.git",
        )
        .await
        .unwrap();

        let for_a = repo
            .list_repository_ids_by_org(org_a.as_uuid())
            .await
            .unwrap();
        assert_eq!(
            for_a,
            vec![id_a],
            "org_b's and the org-less repo must not leak into org_a's own list"
        );
    }

    /// UI: `last_activity_at`'s real signal is `ref.updated_at`
    /// (`refs::reconcile`'s own real `ON CONFLICT ... updated_at = now()`),
    /// not `repository.created_at` -- a repo whose ref moved *after*
    /// creation must report the later time, and a repo with no ref rows
    /// at all must be absent from the map rather than default to
    /// anything, so its own caller falls back to `created_at` honestly.
    #[tokio::test]
    async fn last_activity_at_reflects_the_real_newest_ref_update_not_repo_creation_time() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool.clone());

        let active_id = RepoId::generate();
        repo.create_repository(
            active_id,
            unique_path("activity-active"),
            None,
            "/data/repos/activity-active.git",
        )
        .await
        .unwrap();
        let untouched_id = RepoId::generate();
        repo.create_repository(
            untouched_id,
            unique_path("activity-untouched"),
            None,
            "/data/repos/activity-untouched.git",
        )
        .await
        .unwrap();

        // A real ref row, inserted directly (this crate's own boundary --
        // `refs::reconcile` is `apps/server`'s job) with a timestamp well
        // after both repos' own `created_at`, so this test can't
        // accidentally pass by comparing against creation time instead.
        let ref_time = Utc::now() + chrono::Duration::seconds(5);
        sqlx::query("INSERT INTO ref (repo_id, name, target_oid, updated_at) VALUES ($1, 'refs/heads/main', $2, $3)")
            .bind(active_id.as_uuid())
            .bind("a".repeat(40))
            .bind(ref_time)
            .execute(&pool)
            .await
            .unwrap();

        let activity = repo
            .last_activity_at(&[active_id, untouched_id])
            .await
            .unwrap();
        // Postgres `TIMESTAMPTZ` is microsecond-precision, `Utc::now()`
        // is nanosecond -- a real, expected round-trip truncation, not a
        // bug, so this compares within a millisecond rather than for
        // exact equality.
        let reported = activity
            .get(&active_id)
            .copied()
            .expect("the active repo must have a reported last-activity time");
        assert!(
            (reported - ref_time).num_milliseconds().abs() < 1,
            "must report the real ref update time, not created_at: got {reported}, expected {ref_time}"
        );
        assert!(
            !activity.contains_key(&untouched_id),
            "a repo with no ref rows at all must be absent from the map, not defaulted to some value"
        );
    }

    #[tokio::test]
    async fn resolve_path_finds_the_repo_created_at_that_path() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);
        let path = unique_path("resolvable");

        let id = RepoId::generate();
        repo.create_repository(id, path.clone(), None, "/data/repos/resolvable.git")
            .await
            .unwrap();
        let resolved = repo.resolve_path(path, None).await.unwrap();
        assert_eq!(resolved, id);
    }

    #[tokio::test]
    async fn get_repository_on_unknown_id_returns_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);

        let err = repo.get_repository(RepoId::generate()).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)));
    }

    #[tokio::test]
    async fn resolve_path_on_unknown_path_returns_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);

        let err = repo
            .resolve_path(unique_path("missing"), None)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::NotFound(_)));
    }

    /// PFIX-1's behavior-pinning test (Finding 2): uniqueness moved off a
    /// single global `slug` column to `(org_id, path)` — two different orgs
    /// (and, separately, two NULL-org repos) must not collide on the same
    /// path unless they actually share an `org_id`.
    #[tokio::test]
    async fn same_path_is_unique_per_org_not_globally() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);
        let path = unique_path("platform");
        let org_a = Uuid::new_v4();
        let org_b = Uuid::new_v4();

        // Two distinct orgs may each own a repo at the same path.
        repo.create_repository(
            RepoId::generate(),
            path.clone(),
            Some(org_a),
            "/data/repos/a.git",
        )
        .await
        .unwrap();
        repo.create_repository(
            RepoId::generate(),
            path.clone(),
            Some(org_b),
            "/data/repos/b.git",
        )
        .await
        .unwrap();

        // The same org, same path, twice: rejected.
        let err = repo
            .create_repository(
                RepoId::generate(),
                path.clone(),
                Some(org_a),
                "/data/repos/a2.git",
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, Error::Other(_)),
            "expected a uniqueness violation, got {err:?}"
        );

        // NULL-org (today's only case) still enforces global uniqueness.
        let global_path = unique_path("global");
        repo.create_repository(
            RepoId::generate(),
            global_path.clone(),
            None,
            "/data/repos/g.git",
        )
        .await
        .unwrap();
        let err = repo
            .create_repository(RepoId::generate(), global_path, None, "/data/repos/g2.git")
            .await
            .unwrap_err();
        assert!(
            matches!(err, Error::Other(_)),
            "expected a uniqueness violation, got {err:?}"
        );
    }

    /// P1-5: a repository outside the org tree has no policy attached to
    /// it, and that is an empty list rather than an error — the distinction
    /// matters, because the authorization layer treats "no bindings apply"
    /// and "this resource is unscoped" very differently (see
    /// `apps/server/src/authz.rs`).
    #[tokio::test]
    async fn list_permissions_on_an_org_less_repository_is_empty_not_an_error() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);
        let id = RepoId::generate();
        repo.create_repository(
            id,
            unique_path("unscoped"),
            None,
            "/data/repos/unscoped.git",
        )
        .await
        .unwrap();

        assert_eq!(repo.list_permissions(id).await.unwrap(), vec![]);
    }

    /// The inheritance half of `list_permissions`: a binding on an
    /// *ancestor* of the repository's own org node still applies to it, and
    /// the closest binding comes back first.
    #[tokio::test]
    async fn list_permissions_returns_inherited_bindings_most_specific_first() {
        use crate::organization::{OrganizationRepository, PostgresOrganizationRepository};
        use crate::role_binding::{
            Effect, PostgresRoleBindingRepository, Role, RoleBindingRepository,
        };
        use common::{OrgId, OrgSlug};

        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool.clone());
        let orgs = PostgresOrganizationRepository::new(pool.clone());
        let bindings = PostgresRoleBindingRepository::new(pool);

        let slug = |p: &str| OrgSlug::new(format!("{p}_{}", Uuid::new_v4().simple())).unwrap();
        let root = OrgId::generate();
        orgs.create_organization(root, None, "Root", slug("root"))
            .await
            .unwrap();
        let child = OrgId::generate();
        let child_org = orgs
            .create_organization(child, Some(root), "Child", slug("child"))
            .await
            .unwrap();

        let repo_id = RepoId::generate();
        repo.create_repository(
            repo_id,
            unique_path("scoped"),
            Some(child.as_uuid()),
            "/data/repos/scoped.git",
        )
        .await
        .unwrap();

        bindings
            .create_binding(Uuid::new_v4(), root, "alice", Role::Reader, Effect::Allow)
            .await
            .unwrap();
        bindings
            .create_binding(Uuid::new_v4(), child, "alice", Role::Reader, Effect::Deny)
            .await
            .unwrap();

        let perms = repo.list_permissions(repo_id).await.unwrap();
        assert_eq!(
            perms.len(),
            2,
            "both the direct and the inherited binding apply: {perms:?}"
        );
        assert_eq!(
            perms[0].org_path, child_org.path,
            "the repo's own org node must come first"
        );
        assert_eq!(perms[0].effect, Effect::Deny);
        assert_eq!(
            perms[1].effect,
            Effect::Allow,
            "the inherited ancestor grant is still listed, just second"
        );
    }

    /// NF-25 follow-up: a repo-scoped binding (on the repository's own
    /// *synthetic* node, `organization.repo_id`) must appear in
    /// `list_permissions` too — it never matched the ancestor-or-self
    /// join alone, since its own path is a *descendant* of the repo's
    /// real org, never an ancestor of it. Sorts ahead of both the org's
    /// own direct binding and the inherited root one, matching
    /// `org_scope_match`'s own most-specific-wins rule.
    #[tokio::test]
    async fn list_permissions_includes_a_repo_scoped_binding_ahead_of_org_level_ones() {
        use crate::organization::{OrganizationRepository, PostgresOrganizationRepository};
        use crate::role_binding::{
            Effect, PostgresRoleBindingRepository, Role, RoleBindingRepository,
        };
        use common::{OrgId, OrgSlug};

        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool.clone());
        let orgs = PostgresOrganizationRepository::new(pool.clone());
        let bindings = PostgresRoleBindingRepository::new(pool);

        let acme = OrgId::generate();
        let acme_slug = OrgSlug::new(format!("acme_{}", Uuid::new_v4().simple())).unwrap();
        let acme_org = orgs
            .create_organization(acme, None, "Acme", acme_slug)
            .await
            .unwrap();

        let repo_id = RepoId::generate();
        repo.create_repository(
            repo_id,
            unique_path("scoped-repo"),
            Some(acme.as_uuid()),
            "/data/repos/scoped-repo.git",
        )
        .await
        .unwrap();

        bindings
            .create_binding(
                Uuid::new_v4(),
                acme,
                "carol",
                Role::Developer,
                Effect::Allow,
            )
            .await
            .unwrap();
        let node = orgs.get_or_create_repo_node(repo_id, acme).await.unwrap();
        bindings
            .create_binding(Uuid::new_v4(), node.id, "carol", Role::Reader, Effect::Deny)
            .await
            .unwrap();

        let perms = repo.list_permissions(repo_id).await.unwrap();
        assert_eq!(
            perms.len(),
            2,
            "both the repo-scoped and the org-level binding must be listed: {perms:?}"
        );
        assert_eq!(
            perms[0].org_path, node.path,
            "the repo's own synthetic node must come first, ahead of its real org"
        );
        assert_eq!(perms[0].effect, Effect::Deny);
        assert_eq!(
            perms[1].org_path, acme_org.path,
            "sanity: still the real org path"
        );
        assert_eq!(perms[1].effect, Effect::Allow);
    }

    /// P1-5: the org-qualified address a `git clone` URL carries for a repo
    /// that lives inside the org tree.
    #[tokio::test]
    async fn resolve_org_qualified_path_addresses_a_repo_through_its_org_tree_path() {
        use crate::organization::{OrganizationRepository, PostgresOrganizationRepository};
        use common::{OrgId, OrgSlug};

        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool.clone());
        let orgs = PostgresOrganizationRepository::new(pool);

        let slug = |p: &str| OrgSlug::new(format!("{p}_{}", Uuid::new_v4().simple())).unwrap();
        let root = OrgId::generate();
        orgs.create_organization(root, None, "Acme", slug("acme"))
            .await
            .unwrap();
        let child = OrgId::generate();
        let child_org = orgs
            .create_organization(child, Some(root), "Platform", slug("platform"))
            .await
            .unwrap();

        let repo_id = RepoId::generate();
        let repo_path = RepoPath::new("backend").unwrap();
        repo.create_repository(
            repo_id,
            repo_path,
            Some(child.as_uuid()),
            "/data/repos/backend.git",
        )
        .await
        .unwrap();

        let address = format!("{}/backend", child_org.path.replace('.', "/"));
        assert_eq!(
            repo.resolve_org_qualified_path(&address).await.unwrap(),
            repo_id
        );
        assert!(matches!(
            repo.resolve_org_qualified_path("nope/nothing/here")
                .await
                .unwrap_err(),
            Error::NotFound(_)
        ));
    }

    #[tokio::test]
    async fn cas_update_ref_is_clearly_not_implemented() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = PostgresMetadataRepository::new(pool);
        let id = RepoId::generate();

        let old = Oid::new("0000000000000000000000000000000000000000").unwrap();
        let new = Oid::new("1111111111111111111111111111111111111111").unwrap();
        assert!(matches!(
            repo.cas_update_ref(id, "refs/heads/main", old, new)
                .await
                .unwrap_err(),
            Error::NotImplemented(_)
        ));
    }
}
