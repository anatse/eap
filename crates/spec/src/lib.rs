//! Specification parsing (Phase 9, `ARCHITECTURE.md` §4.15,
//! `tasks/phase-9-specification-traceability.md`). Turns OpenSpec's
//! `openspec/specs/<capability>/spec.md` from prose into a model with
//! **stable requirement identity**, so a requirement can be the top node
//! of the traceability chain `explain_commit` already walks (requirement
//! → change → task → commit → review → decision).
//!
//! Git is the source of truth. The `parser`/`render` modules are I/O-free
//! and know nothing about Postgres — their job is to hand [`store`] either
//! a [`Capability`] or a [`ParseError`] worth recording in
//! `spec_source.parse_error`. [`store`] (task 9a-4,
//! `db/changelogs/0065-spec-projection.sql`) owns the Postgres projection
//! itself — `spec_source`/`spec_capability`/`spec_requirement`/
//! `spec_scenario`/`spec_finding` — following the same "domain-specific
//! tables, not routed through `metadata`" convention `crates/architecture`
//! and `crates/secrets` established. The reimport trigger (deciding *when*
//! to call [`SpecStore::replace_specs`]/[`SpecStore::record_import_error`]
//! on a push, plus the read-side REST route) is 9a-5's business, not this
//! crate's.
//!
//! # Compatibility with the real OpenSpec tool
//!
//! Everything this module assumes about the file format was obtained by
//! running `@fission-ai/openspec@1.11.0`, not by reading its docs — see
//! `tasks/phase-9-context.md`, section "9a-2". Two findings from that
//! spike are load-bearing here:
//!
//! - **`<!-- id: REQ-... -->` survives the real tool untouched**,
//!   including `openspec archive`, which rewrites the whole spec file.
//!   That is what makes decision **D4** (platform-allocated, immutable
//!   requirement IDs carried in the file itself) viable at all.
//! - **The tool associates that comment by position**, and gets it wrong
//!   silently when the comment is misplaced: an ID sitting after a
//!   `#### Scenario:` heading is parsed into *that scenario's* raw text,
//!   not the next requirement's. [`parse`] therefore uses the tool's own
//!   real association rule (see [`parser`]) and reports a misplaced ID as
//!   a [`Finding`] rather than silently binding it to the wrong
//!   requirement.

mod adoption_binding;
pub mod scenario_identity;
pub mod change_set;
pub mod merge_order;
mod dependency_cycles;
mod work_graph;
mod archive;
mod change;
mod config;
mod parser;
mod evidence_gate;
mod product_process;
mod task_graph;
mod task_result;
mod proposal_check;
mod render;
mod store;
mod task_line;
mod evidence_binding;

pub use evidence_binding::{bind_task_evidence, BindingSource, BoundScenario, EvidenceBinding, EvidenceSources, UnresolvedScenario};
pub use task_line::{parse_task_line, resolve_task_repository_bindings, ScenarioRef, TaskFields, TaskRepositoryBinding, TaskRepositoryBindingProblem, TaskRepositoryScope};

pub use dependency_cycles::declared_dependency_cycles;
pub use work_graph::{WorkGraph, WorkGraphEdge, WorkPackageNode, WORK_PACKAGE_SUMMARY_CHARS};
pub use archive::{apply_change_delta, SyncError};
pub use config::{parse_config, resolve_agreement, resolve_agreement_layered, AgreementChannel, AgreementLayer, AgreementLevel, AgreementProvenance, AvailableArtifactType, ConfigParseError, ResolvedAgreement, ResolvedRule, WorkingAgreementConfig, MAX_CONFIG_BYTES, NO_AGREEMENT_DECLARED};
pub use change::{
    is_valid_slug, parse_archived_dir_name, parse_change_class_file, parse_delta_file, parse_proposal, parse_scope_file, parse_tasks, render_change_class_file, render_scope_file,
    ChangeClassFile, ChangeDelta, ChangeOperation, ChangeParseError, ChangeRequirementRef, ChangeTask, ParsedProposal, MAX_PROPOSAL_BYTES, MAX_TASKS, MAX_TASKS_BYTES,
};
pub use parser::{
    check_unique_ids, parse, scenario_requires_verification, scenario_verifications, Capability, DuplicateId, Finding, FindingKind, ParseError, Requirement, RequirementId, Scenario,
    ScenarioVerification, MAX_FILE_BYTES, MAX_REQUIREMENTS, MAX_SCENARIOS_PER_REQUIREMENT,
};
pub use evidence_gate::{evaluate_requirements, evaluate_requirements_covered, transition_enforcement, unmet_requirements, unmet_requirements_covered, RequirementGap, RequirementState, RequirementStatus, ReviewCoverage, TransitionEnforcement};
pub use product_process::{parse_product_process, validate_product_process, ParsedProductProcess, ProductProcessAdapter, ProductProcessAgentBinding, ProductProcessCondition, ProductProcessDefinition, ProductProcessDiscoveryOutcome, ProductProcessDiscoveryResult, ProductProcessDiscoverySource, ProductProcessError, ProductProcessExecutionBackend, ProductProcessExecutionMode, ProductProcessGate, ProductProcessHumanDecision, ProductProcessJoin, ProductProcessRequirement, ProductProcessSkillsetBinding, ProductProcessStage, ProductProcessTrack, ProductProcessTransition, ProductProcessTransitionKind, MAX_PRODUCT_PROCESS_BYTES};
pub use task_graph::{
    bind_scenario_tasks, declared_task_checks, parse_repository_task_graph, DeclaredCheckError, scenario_key, select_scenario_tasks, RepositoryTask,
    RepositoryTaskGraph, ScenarioTaskBinding, ScenarioTaskExecution, TaskBindingError,
    TaskBindingStatus, TestFilter, TestNameFormat, TEST_PLACEHOLDER,
};
pub use task_result::{canonical_context, persist_task_result, persist_task_result_for_contexts, RepositoryTaskArtifact, RepositoryTaskResult, RepositoryTaskResultError, MAX_LOGS_BYTES};
pub use proposal_check::{check_proposal, check_proposal_with_scope, check_sources, requirement_ids_in, ProposalFiles, ProposalProblem, RequirementCatalog, SourceLedger};
pub use render::render;
pub use store::{
    validate_allocation_count, validate_allocation_prefix, BindingRestoreDecisionInput, ChangeSnapshotInput, ChangeSnapshotSourceInput, FutureTargetDecisionInput, OperationsChange, ParsedChangeInput, RepositoryChangeProgress, RepositoryChangeStatus, SpecScope, SpecStore,
    CommitAncestry,
    ProductProcessArtifactEvidence, ProductProcessAttemptEvidence, ProductProcessCheckEvidence, ProductProcessCheckpointEvidence, ProductProcessDevEvidence, ProductProcessTaskEvidence,
    EvidenceRowRef, RequirementExplanation, TransitionExplanation, StoredChange, StoredChangeSnapshot, StoredChangeSummary, StoredExecutionPlan, StoredProcessDefinition, StoredProductProcessDeliveryStage, StoredProductProcessExecution,
    StoredProductProcessStageVisit, StoredRepositoryChange, StoredSpecs, SpecResolution,
    ConsolidationCollision, ConsolidationCollisionKind, ConsolidationCapability, ConsolidationPreview, ConsolidationRequirement,
    StoredLineBinding,
    DEFAULT_ALLOCATION_COUNT, MAX_ALLOCATION_COUNT, MAX_ALLOCATION_PREFIX_LEN,
};
