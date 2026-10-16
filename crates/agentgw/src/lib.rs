Warning: truncated output (original token count: 50810)
Total output lines: 3823

//! Agent Gateway (Phase 7, 7A; `ARCHITECTURE.md` §4.13/§6:
//! `agentgw/ # MCP server, agent principals & capability tokens`).
//!
//! Exposes real, typed platform capabilities as
//! typed MCP tools (`rmcp`, the official
//! `modelcontextprotocol/rust-sdk` crate) so an agent consumes them
//! without HTML scraping or a reverse-engineered REST client — the same
//! vision §4.13 names.
//!
//! **Agent identity needs no new auth machinery.** `auth::pat` already
//! supports capability-scoped, short-lived tokens (`expires_at`); the
//! one genuinely new thing is `auth::pat::TokenKind` (Phase 7, 7A's own
//! migration), a `human`/`agent` marker on the token row. An MCP caller
//! authenticates with an ordinary `Authorization: Bearer pat_...` header
//! — [`AgentGateway::authenticate`] resolves it through
//! `auth::pat::verify_with_kind`, then builds `Claims` the exact same
//! way `PlatformIdentityProvider::authenticate` does for every other PAT
//! caller — **no second auth path**, matching this task's own DoD.
//!
//! **Every retrieval path re-applies the real casbin `Authorizer` per
//! resource, not once per request.** `ARCHITECTURE.md` §9 names this
//! phase's own sharpest risk directly: "a semantic/graph index that
//! answers queries without re-applying casbin ACLs will happily surface
//! code across permission boundaries." [`AgentGateway::list_repositories`]
//! is the first tool built against that requirement — it walks every
//! repository and calls `Authorizer::enforce` per one, exactly
//! mirroring `apps/server::repos::list_repos`'s own real ACL-filtered
//! listing (the two now share the same shape, not a shortcut taken only
//! because this is "just an agent tool").
//!
//! **Deliberately does not depend on `axum`.** `rmcp`'s
//! `StreamableHttpService` is a real `tower_service::Service`, which
//! `apps/server` (already an `axum` dependent) mounts directly via
//! `Router::route_service` — this crate only needs `http`'s request-parts
//! type to read the `Authorization` header, not the web framework itself.
//!
//! **`git` is a real dependency as of the second slice (2026-08-15)** —
//! `get_repo_tree`/`get_file_content` wire `GitBackend::list_tree`/
//! `read_blob_at_path` (the same two methods `apps/server::browse`'s own
//! REST routes use) onto MCP tools, closing the "list repos but can't
//! read any of them" gap the first slice knowingly left open. Not a
//! forbidden edge (`ARCHITECTURE.md` §4.1 only forbids `git -> auth`/
//! `git -> metadata`, never the reverse) and exactly the "repo tree,
//! precise diff, blame" vision §4.13 names for this crate. `storage`
//! remains untouched — `GitBackend` is the one seam this crate needs,
//! same as `browse.rs` itself.
//!
//! **`search` is a real dependency as of the third slice (2026-08-15)** —
//! `search_commits` wires `CommitSearchIndex::search` (the same tantivy
//! query `apps/server::search_api::search_commits` runs) onto a fourth
//! tool, with the identical overfetch-then-ACL-filter shape: `ARCHITECTURE.md`
//! §9's "permission-leaking retrieval" warning is written about the
//! future semantic/graph index, but the same failure mode already exists
//! for full-text search today, so this tool re-checks every hit exactly
//! as strictly as the REST route does.
//!
//! **Two write-capable tools as of the fourth/fifth slices (2026-08-15,
//! same day)** — `propose_file_change` (`GitBackend::write_tree_with_file`,
//! a new primitive this slice added, + `create_commit` + `update_ref`'s
//! new "create, refuse if it exists" all-zeros convention) and
//! `open_merge_request` (`MergeRequestRepository::create`, `metadata`
//! already a dependency, no new crate edge needed). Together these are
//! `ARCHITECTURE.md` §4.13's "an agent can open an MR" made real, in two
//! composable calls rather than one — see each tool's own doc for why
//! "propose-not-merge" holds *structurally* here, not just by convention:
//! `propose_file_change` cannot touch an existing ref at all, and
//! `open_merge_request` defaults `is_draft` to `true`, which
//! `MergeRequestRepository::merge` refuses at the database level until a
//! human calls `mark_ready`.
//!
//! **`agent_provenance` (7E) as of the sixth slice (2026-08-16)** —
//! `propose_file_change`/`open_merge_request` each record one row
//! (subject, real `TokenKind`, action, resource ref) on success via a
//! new `authenticate_with_kind` sibling to `authenticate`;
//! `list_agent_activity` reads it back, ACL-filtered. Best-effort: a
//! provenance-write failure is logged, not propagated, since the real
//! action it follows already succeeded. `outcome`/`outcome_at` exist in
//! the schema but nothing writes them yet — wiring merge/close into it
//! is real, separate, deferred scope.
//!
//! **`intelligence` (7B) as of the seventh slice (2026-08-16)** —
//! `index_repository`/`find_code_references`. `intelligence` itself
//! deliberately stays `git`-free (see that crate's own module doc), so
//! `agentgw` owns the real orchestration: `GitBackend::export_worktree`
//! (Phase 7's other new primitive) checks out a real commit to a real
//! temp directory, a real `rust-analyzer scip` subprocess indexes it,
//! and the resulting `.scip` bytes go straight to
//! `intelligence::CodeIntelIndex::index_scip_bytes` — no intermediate
//! file this crate itself needs to understand the format of.
//!
//! **`intelligence::RationaleGraph` (7D) as of the eighth slice
//! (2026-08-16)** — `explain_commit`/`record_decision`. Walks the real
//! `commit -> MR -> review -> task reference` edges `RationaleGraph`
//! already resolves, plus `DecisionRecord`, the phase's one genuinely
//! new "why" node. **Named honestly, not glossed over:**
//! `explain_commit`'s MR-shaped fields (`merge_request`/`mr_reviews`/
//! `mr_decision_records`) only ever populate when the given commit is
//! itself a real merge commit — `merge_request.merge_commit_oid` is the
//! only persisted link from a commit to the MR it came through, there is
//! no stored "these N commits belong to this MR" list (see
//! `crates/intelligence`'s own module doc). `record_decision` requires
//! only `Action::Read`, the same standing `submit_review`/
//! `open_merge_request` already have — recording a decision is a
//! metadata annotation, not a git-level write.
//!
//! **Semantic search (7C) as of the ninth slice (2026-08-16)** —
//! `semantic_search_commits`. Embeds the query with the same local ONNX
//! model (`fastembed`, `intfloat/multilingual-e5-small` since NF-38's
//! real §5.1-decided swap) every indexed commit
//! message went through (`apps/server::semantic_indexer`'s own
//! `RepositoryUpdated` consumer), then finds real nearest neighbors via
//! pgvector — real vector similarity, not the keyword matching
//! `search_commits` (above) already provides over the identical corpus.
//! `Action::Read`. Single-repo only, matching
//! `intelligence::VectorIndex::search_commits`'s own signature — a real,
//! deliberate scope limit, not silently narrower than `search_commits`'s
//! own optional cross-repo scope by accident.
//!
//! **Ephemeral validation sandbox (7F) as of the tenth slice
//! (2026-08-16)** — `validate_proposed_change`. A real, short-lived
//! Kubernetes `Job` (`kube`/`k8s-openapi`, spiked live against this
//! project's own real cluster before writing any of this tool's code) —
//! the exact object `k8s/ci-job-template.yaml` was designed around,
//! requesting `k8s/kata-runtimeclass.yaml`'s own `RuntimeClass` when the
//! deployment has one configured (`kata_runtime_class`, `None` by
//! default — most deployments of this platform won't have done the
//! P4-4 Kata install at all). The Job's own container clones `ref` over
//! this platform's real git-over-HTTP using a fresh, minutes-lived PAT
//! minted (and revoked afterward) for that one call — never the
//! caller's own longer-lived token, which would otherwise sit readable
//! in the Job's spec for as long as the cluster keeps the finished
//! object around — checks out the exact resolved commit (never a
//! mutable branch tip), and runs the caller's own command.
//! `Action::Read`: nothing about the target repository changes, the
//! same standing `index_repository` already has for deriving a report
//! from existing content.
//!
//! **Scope, named honestly.** The gateway exposes typed tools for
//! (`list_repositories`, `get_repo_tree`, `get_file_content`,
//! `search_commits`, `propose_file_change`, `open_merge_request`,
//! `list_agent_activity`, `index_repository`, `find_code_references`,
//! `explain_commit`, `record_decision`, `semantic_search_commits`,
//! `validate_proposed_change`, `resolve_task_references`,
//! `find_task_references`, `get_impact`) — enough to
//! browse, search (both keyword and semantic), propose a real change,
//! see what agents have done, query real code intelligence, see (or add
//! to) a commit's own rationale, validate a proposed change in a real
//! isolated sandbox before opening an MR, and verify a change against
//! its own referenced task's real, live tracker data, through MCP. No
//! audit-event emission yet (there is no "an MCP tool was
//! called" domain event today — inventing one is real, separate scope,
//! not silently assumed here); no rate-limit or kill-switch yet (nothing
//! to rate-limit or kill with no real multi-caller traffic yet); no
//! diff, blame, comment, or review-read tools yet; no way to self-merge
//! (a real, deliberate gap — nothing here calls
//! `MergeRequestRepository`'s own `merge`/`mark_ready`); no per-push
//! automatic indexing (7B's `index_repository` is on-demand only);
//! `validate_proposed_change` isn't wired into `propose_file_change`/
//! `open_merge_request` automatically — a caller invokes it as its own
//! explicit step; `resolve_task_references` only covers one commit at a
//! time, no MR-wide (target..source range) aggregation across every
//! commit an MR would add -- a real, deliberate scope cut (unlike
//! UI-8b's frontend one, this data genuinely exists per-commit; adding
//! it here means reproducing `apps/server::merge_requests`'s own real
//! two-tip diff-range resolution, a separate, non-trivial slice, not
//! attempted in this one). All named as follow-up in
//! `tasks/phase-7-context.md`, not claimed done here.

pub mod journal_read;
pub mod change_trace;
pub mod task_history;
pub mod edit_scope;
pub mod validation_services;
mod jenkins_runner;
pub mod tool_skills;
mod types;
pub use types::*;
mod gateway;
mod tools;
#[cfg(test)]
mod tool_surface_golden;
use auth::authz::{Action, Authorizer, Resource};
use auth::Claims;
use base64::Engine;
use bytes::Bytes;
use common::{OrgId, OrgSlug, RepoId, RepoPath};
use futures::stream;
use git::GitBackend;
use intelligence::VectorIndex as _;
use k8s_openapi::api::batch::v1::Job;
use k8s_openapi::api::core::v1::Pod;
use kube::api::{Api, DeleteParams, LogParams, PostParams};
use metadata::{
    observe_changed_paths, AgentRun, AgentRunRepository, AgentRunStatus, AgentRunPathPolicyRepository, AgentTask, AgentTaskPriority,
    AgentTaskRepository, AgentTaskStatus, AgentWriteTracePolicyRepository, Annotation, BranchProtectionRepository, CheckConclusion,
    CheckRun, CheckRunRepository, CheckStatus, CommentCategory, CommentSeverity, CommentTarget, CommitComment, CommitCommentRepository,
    ContextPackRepository, CheckpointArtifact, CheckpointState, ConversationEvent, ConversationRepository, ConversationSession, NewConversationEvent, McpAuditPublisher, MergeRequest, MergeRequestRepository,
    MergeRequestStatus, MetadataRepository, MrReview, MrReviewRepository, NewAnnotation,
    Effect, OrgKind, OrganizationRepository, Role, RoleBindingRepository, RiskDecision, RiskFacts,
    ReviewState, ReviewTaskHistory, ReviewTaskState, SystemRepositoryRepository, SystemRepositoryRole, TaskReferenceRepository,
    TaskTrackerConnector,
};
use rmcp::handler::server::tool::Extension;
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{tool, tool_handler, tool_router, ErrorData as McpError, ServerHandler};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[cfg(test)]
#[path = "tests/backend_build_identity_tests.rs"]
mod backend_build_identity_tests;

fn configured_build_value(name: &str, fallback: &str) -> String {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

/// Returns the identity of the backend binary and the database schema it
/// expects. This is shared by the REST diagnostics route and the MCP tool so
/// the two surfaces cannot report different running versions.
pub fn backend_build_info() -> BackendBuildInfo {
    BackendBuildInfo {
        service: "server".to_string(),
        version: configured_build_value("APP_BUILD_VERSION", env!("CARGO_PKG_VERSION")),
        git_sha: option_env!("APP_BUILD_GIT_SHA")
            .filter(|value| !value.trim().is_empty())
            .unwrap_or("unknown")
            .to_string(),
        built_at: option_env!("APP_BUILD_TIMESTAMP")
            .filter(|value| !value.trim().is_empty())
            .unwrap_or("unknown")
            .to_string(),
        schema_head: configured_build_value("APP_DB_SCHEMA_HEAD", "0204"),
    }
}

#[cfg(test)]
#[path = "tests/backend_build_info_tests.rs"]
mod backend_build_info_tests;

/// Phase 9g: the shared impact-analysis service used by both REST and MCP.
/// It deliberately lives next to the agent gateway's typed surface so the
/// two callers cannot grow different URL resolution or ACL behavior.
#[derive(Clone)]
pub struct ImpactAnalysis {
    authorizer: Arc<dyn Authorizer>,
    metadata: Arc<dyn MetadataRepository>,
    architecture: Arc<architecture::ArchitectureStore>,
    git_backend: Arc<dyn GitBackend>,
}

impl ImpactAnalysis {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        metadata: Arc<dyn MetadataRepository>,
        architecture: Arc<architecture::ArchitectureStore>,
        git_backend: Arc<dyn GitBackend>,
    ) -> Self {
        Self { authorizer, metadata, architecture, git_backend }
    }

    /// Computes factual impact for one target repository. Architecture edges
    /// require an explicit stable id; dependency edges require an exact
    /// canonical repository path from `.gitmodules`. Every readable source
    /// repository is authorized independently.
    pub async fn analyze(&self, claims: &Claims, repo_id: RepoId, paths: &[String]) -> common::Result<ImpactAnalysisOutput> {
        if self.authorizer.enforce(claims, Resource::Repository(repo_id), Action::Read).await.is_err() {
            return Err(common::Error::Forbidden("impact target is not readable".to_string()));
        }
        let target = self.metadata.get_repository(repo_id).await?;
        let target_path = target.path.to_string();
        let repo_ids = self.metadata.list_all_repository_ids().await?;

        let mut architecture_impacts = Vec::new();
        for architecture_repo_id in self.architecture.list_repos_with_model().await? {
            if self.authorizer.enforce(claims, Resource::Repository(architecture_repo_id), Action::Read).await.is_err() {
                continue;
            }
            let Some(stored) = self.architecture.get_model(architecture_repo_id).await? else { continue };
            let Ok(architecture_repo) = self.metadata.get_repository(architecture_repo_id).await else { continue };
            for element in &stored.model.elements {
                let Some(element_id) = element.stable_id.as_deref() else { continue };
                for binding in &element.bindings {
                    let Ok(binding_path) = RepoPath::new(&binding.repo) else { continue };
                    let Ok(bound_repo_id) = self.metadata.resolve_path(binding_path, stored.org_id).await else { continue };
                    if bound_repo_id != repo_id || !impact_binding_matches_paths(binding.path_glob.as_deref(), paths) { continue; }
                    architecture_impacts.push(ArchitectureImpactOutput {
                        architecture_repo_id: architecture_repo_id.as_uuid(),
                        architecture_repo: architecture_repo.path.to_string(),
                        element_id: element_id.to_string(),
                        element_name: element.name.clone(),
                        path_glob: binding.path_glob.clone(),
                        evidence: "architecture.yaml stable id + arch_binding".to_string(),
                    });
                }
            }
        }

        let mut submodules = Vec::new();
        let mut unresolved_submodules = Vec::new();
        for dependent_repo_id in repo_ids {
            if dependent_repo_id == repo_id || self.authorizer.enforce(claims, Resource::Repository(dependent_repo_id), Action::Read).await.is_err() { continue; }
            let Ok(dependent_repo) = self.metadata.get_repository(dependent_repo_id).await else { continue };
            let Some(head) = self.git_backend.resolve_head(dependent_repo_id).await? else { continue };
            let refs = self.git_backend.list_refs(dependent_repo_id).await?;
            let Some(head_oid) = refs.iter().find(|r| r.name == format!("refs/heads/{head}")).map(|r| r.target.clone()) else { continue };
            let Ok(Some(bytes)) = self.git_backend.read_blob_at_path(dependent_repo_id, head_oid, ".gitmodules").await else { continue };
            let Ok(content) = String::from_utf8(bytes) else { continue };
            let entries = match git::submodules::parse(&content) {
                Ok(entries) => entries,
                Err(error) => {
                    unresolved_submodules.push(UnresolvedSubmoduleOutput {
                        dependent_repo_id: dependent_repo_id.as_uuid(),
                        dependent_repo: dependent_repo.path.to_string(),
                        submodule_path: ".gitmodules".to_string(),
                        declared_url: String::new(),
                        reason: format!("invalid .gitmodules: {error}"),
                    });
                    continue;
                }
            };
            for entry in entries {
                match impact_resolve_repo_url(&dependent_repo.path.to_string(), &entry.url) {
                    Some(path) if path == target_path => submodules.push(SubmoduleImpactOutput {
                        dependent_repo_id: dependent_repo_id.as_uuid(),
                        dependent_repo: dependent_repo.path.to_string(),
                        submodule_path: entry.path,
                        declared_url: entry.url,
                        evidence: ".gitmodules declared submodule edge".to_string(),
                    }),
                    Some(_) => {}
                    None => unresolved_submodules.push(UnresolvedSubmoduleOutput {
                        dependent_repo_id: dependent_repo_id.as_uuid(),
                        dependent_repo: dependent_repo.path.to_string(),
                        submodule_path: entry.path,
                        declared_url: entry.url,
                        reason: "URL cannot be resolved to a canonical platform repository path".to_string(),
                    }),
                }
            }
        }

        Ok(ImpactAnalysisOutput {
            target_repo_id: repo_id.as_uuid(),
            target_repo: target_path,
            checked_paths: paths.to_vec(),
            architecture: architecture_impacts,
            submodules,
            unresolved_submodules,
        })
    }
}

fn impact_binding_matches_paths(glob: Option<&str>, paths: &[String]) -> bool {
    paths.is_empty() || paths.iter().any(|path| glob.map(|pattern| git::glob::glob_covers_path(pattern, path)).unwrap_or(true))
}

fn impact_resolve_repo_url(source_repo: &str, raw_url: &str) -> Option<String> {
    let url = raw_url.trim().trim_matches('<').trim_matches('>');
    if url.is_empty() { return None; }
    let url = url.split(['#', '?']).next().unwrap_or(url);
    let relative = url.starts_with('.') || !url.contains("://") && !url.contains(':') && !url.starts_with('/');
    let path = if let Some((_, rest)) = url.split_once("://") {
        rest.split_once('/').map(|(_, path)| path).unwrap_or("")
    } else if let Some((_, path)) = url.split_once(':') { path } else { url };
    let base = if relative { source_repo.rsplit_once('/').map(|(parent, _)| parent).unwrap_or("") } else { "" };
    impact_canonical_path(if base.is_empty() { path.to_string() } else { format!("{base}/{path}") })
}

fn impact_canonical_path(path: String) -> Option<String> {
    let mut parts = Vec::new();
    for part in path.trim_start_matches('/').split('/') {
        match part { "" | "." => {}, ".." => { parts.pop()?; }, value => parts.push(value.strip_suffix(".git").unwrap_or(value)) }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

#[cfg(test)]
#[path = "tests/impact_analysis_tests.rs"]
mod impact_analysis_tests;

/// NF-4 (`tasks/new_features_plan.md`): the three attribution fields
/// `ARCHITECTURE.md` §4.13 names for `agent_provenance` --
/// `model_id`/`prompt_hash` are genuinely caller-supplied (this server
/// has no way to know which LLM or prompt drove an MCP client's call);
/// left `None` and stored as real, honest NULL when a caller doesn't
/// send one, never fabricated. `session_id` is the one field that's
/// *not* caller-asserted -- read server-side from the real transport
/// header (see `AgentGateway::session_id_header`). The optional trace fields
/// are caller-provided foreign keys to the adopted specification work; the
/// produced commit/MR fields are written by the server after the artifact is
/// actually created, never inferred from a branch name.
#[derive(Debug, Default)]
pub struct ProvenanceMeta {
    model_id: Option<String>,
    session_id: Option<String>,
    prompt_hash: Option<String>,
    repository_change_id: Option<Uuid>,
    agent_task_id: Option<Uuid>,
    /// Optional durable Agent Run this action belongs to (Pilot Track PT-1).
    agent_run_id: Option<Uuid>,
    commit_sha: Option<String>,
    merge_request_id: Option<Uuid>,
    /// `agent-writes-carry-their-trace`: which level of
    /// `agent_write_trace_policy` decided the trace requirement for this
    /// write (`"repository"` / `"organization"` / `"deployment"` /
    /// `"default"`). `None` when the policy was not evaluated -- a
    /// human-token write.
    trace_policy_source: Option<String>,
}

/// One tool call's own particulars for
/// [`AgentGateway::authorize_and_record`] -- grouped into a struct rather
/// than five more parameters on that method, since `self`/`parts`/`claims`/
/// `kind` are already four fixed ones every call site needs regardless of
/// which tool, and `clippy::too_many_arguments` flags anything past seven.
struct ToolCall<'a> {
    repo_id: RepoId,
    action: Action,
    tool: &'a str,
    path: Option<&'a str>,
    resource_ref: &'a str,
}

/// NF-20: use the repository's existing Git-style glob implementation for
/// agent path scopes. This keeps scoped PATs consistent with architecture
/// bindings and CODEOWNERS: `**`, directory patterns and extension patterns
/// work without inventing a second, subtly different matcher. The empty
/// pattern remains a special root-path scope used by the demo grants.
fn path_glob_matches(path: &str, glob: &str) -> bool {
    glob.is_empty() && path.is_empty() || !glob.is_empty() && git::glob::glob_covers_path(glob, path)
}

#[cfg(test)]
#[path = "tests/path_glob_scope_tests.rs"]
mod path_glob_scope_tests;

/// NF-21 (`tasks/new_features_plan.md` §3.1, closing 7A's own "full
/// audit, rate-limit, kill-switch" exit clause, `DELIVERY_PLAN.md:209`):
/// a real, if deliberately simple, per-subject token bucket — 300 calls of
/// burst headroom (the original 30 was exhausted by three explore runs; an
/// ordinary agent session browses a tree, reads files, opens an MR), then a
/// sustained one call per second once that burst is spent — the point of a rate limit here is catching a
/// runaway or broken agent loop, not comfortably serving sustained
/// high-frequency traffic no real workflow in this codebase generates
/// yet. Both numbers are a judgment call, not measured against real
/// agent traffic (none exists yet); named here as one, not hidden as if
/// derived from data that doesn't exist. Checked (and consumed) inside
/// `AgentGateway::authenticate_with_kind` — the one function every tool
/// call already passes through — so no new tool can bypass it the way a
/// per-tool check could be forgotten on.
/// MCP rate-limit settings supplied by the composition root. Keeping this
/// type here makes the gateway independent of `apps/server::AppConfig`, while
/// still ensuring production and demo use the same code path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RateLimitConfig {
    pub burst: f64,
    pub refill_per_sec: f64,
}

impl RateLimitConfig {
    pub fn new(burst: f64, refill_per_sec: f64) -> Result<Self, String> {
        if !burst.is_finite() || burst < 1.0 {
            return Err(format!("MCP rate-limit burst must be finite and at least 1, got {burst}"));
        }
        if !refill_per_sec.is_finite() || refill_per_sec <= 0.0 {
            return Err(format!("MCP rate-limit refill must be finite and greater than 0, got {refill_per_sec}"));
        }
        Ok(Self { burst, refill_per_sec })
    }
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        // 300-call burst, then one call per second per subject. One explore run
        // makes about ten calls and a coding run a few dozen, so a person can
        // work with several agents in a session; a looping agent still hits the
        // limit within minutes. Operators set both with APP_MCP_RATE_LIMIT_*.
        Self { burst: 300.0, refill_per_sec: 1.0 }
    }
}

/// Operator-controlled repository path policy for low/medium-risk Agent
/// Runs. The policy is kept in the gateway rather than embedded in the risk
/// classifier so monorepositories can describe their real source layout
/// without changing the classifier or rebuilding the product.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentRunPathPolicyConfig {
    pub allowed_path_globs: Vec<String>,
}

impl AgentRunPathPolicyConfig {
    pub fn new(globs: Vec<String>) -> Result<Self, String> {
        let allowed_path_globs = globs.into_iter().map(|glob| glob.trim().to_string()).filter(|glob| !glob.is_empty()).collect::<Vec<_>>();
        if allowed_path_globs.is_empty() {
            return Err("Agent Run allowed path globs must contain at least one non-empty pattern".to_string());
        }
        Ok(Self { allowed_path_globs })
    }
}

impl Default for AgentRunPathPolicyConfig {
    fn default() -> Self {
        Self { allowed_path_globs: vec!["**/src/**".to_string(), "**/tests/**".to_string()] }
    }
}

/// Maximum number of policy-evaluated actions one Agent Run may attempt.
/// Keeping this in the gateway crate avoids coupling the MCP surface to the
/// server's configuration type while letting the composition root choose
/// deployment-specific limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentRunBudgetConfig {
    pub low_actions: i64,
    pub medium_actions: i64,
    pub high_actions: i64,
}

impl AgentRunBudgetConfig {
    pub fn new(low_actions: i64, medium_actions: i64, high_actions: i64) -> Result<Self, String> {
        if low_actions < 1 || medium_actions < 1 || high_actions < 1 {
            return Err(format!(
                "Agent Run action budgets must all be at least 1, got low={low_actions}, medium={medium_actions}, high={high_actions}"
            ));
        }
        Ok(Self { low_actions, medium_actions, high_actions })
    }

}

impl Default for AgentRunBudgetConfig {
    fn default() -> Self {
        // Conservative defaults: high-risk runs have fewer attempts and
        // require the human gate already enforced by the risk policy.
        Self { low_actions: 100, medium_actions: 50, high_actions: 10 }
    }
}

fn effective_agent_run_action_budget(
    overrides: Option<(Option<i64>, Option<i64>, Option<i64>)>,
    risk_class: metadata::RiskClass,
    defaults: AgentRunBudgetConfig,
) -> i64 {
    let configured = match (overrides, risk_class) {
        (Some((Some(value), _, _)), metadata::RiskClass::Low)
        | (Some((_, Some(value), _)), metadata::RiskClass::Medium)
        | (Some((_, _, Some(value))), metadata::RiskClass::High) => Some(value),
        _ => None,
    };
    configured.unwrap_or(match risk_class {
        metadata::RiskClass::Low => defaults.low_actions,
        metadata::RiskClass::Medium => defaults.medium_actions,
        metadata::RiskClass::High => defaults.high_actions,
    })
}

fn agent_run_action_budget_exhausted(limit: i64, consumed: i64) -> bool {
    limit != 0 && consumed >= limit
}

fn agent_run_policy_verdict(
    initial_verdict: &str,
    initial_reason: String,
    budget_exhausted: bool,
    budget_used: i64,
    budget_limit: i64,
    approved_by: Option<String>,
) -> (String, String) {
    if budget_exhausted {
        (
            "deny".to_string(),
            format!("Agent Run action budget exhausted ({budget_used}/{budget_limit} policy evaluations)"),
        )
    } else if let Some(approved_by) = approved_by {
        ("allow".to_string(), format!("human approval by {approved_by} covers this exact action and facts hash"))
    } else {
        (initial_verdict.to_string(), initial_reason)
    }
}

/// Refreshes the task's effective limit without resetting its durable
/// consumption, then atomically reserves one action if the current limit
/// permits it. A zero limit means unlimited, but attempts still advance the
/// accounting ledger so switching back to a finite limit preserves history.
async fn reserve_task_action_budget(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    task_id: Uuid,
    action_limit: i64,
) -> Result<(i64, i64, bool), McpError> {
    sqlx::query(
        "INSERT INTO agent_task_budget (task_id, action_limit, consumed_actions) VALUES ($1, $2, 0) \
         ON CONFLICT (task_id) DO UPDATE SET action_limit = EXCLUDED.action_limit, updated_at = now()",
    )
    .bind(task_id)
    .bind(action_limit)
    .execute(&mut **tx)
    .await
    .map_err(|error| McpError::internal_error(format!("failed to refresh task action budget: {error}"), None))?;

    let reserved: Option<(i64, i64)> = sqlx::query_as(
        "UPDATE agent_task_budget SET consumed_actions = consumed_actions + 1, updated_at = now() \
         WHERE task_id = $1 AND (action_limit = 0 OR consumed_actions < action_limit) \
         RETURNING consumed_actions, action_limit",
    )
    .bind(task_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|error| McpError::internal_error(format!("failed to reserve task action budget: {error}"), None))?;
    match reserved {
        Some((used, limit)) => Ok((used - 1, limit, false)),
        None => {
            let (used, limit): (i64, i64) = sqlx::query_as(
                "SELECT consumed_actions, action_limit FROM agent_task_budget WHERE task_id = $1",
            )
            .bind(task_id)
            .fetch_one(&mut **tx)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to read exhausted task action budget: {error}"), None))?;
            Ok((used, limit, true))
        }
    }
}

struct TokenBucket {
    tokens: f64,
    last_refill: std::time::Instant,
    config: RateLimitConfig,
}

impl TokenBucket {
    fn with_config(config: RateLimitConfig) -> Self {
        Self { tokens: config.burst, last_refill: std::time::Instant::now(), config }
    }

    /// Refills for the elapsed time (capped at full), then consumes one
    /// token if available. `&mut self` behind the caller's own mutex —
    /// see `AgentGateway::rate_limits`'s doc for why a plain
    /// `std::sync::Mutex` is the right tool here, not an async one.
    fn try_consume(&mut self) -> Result<(), u64> {
        let now = std::time::Instant::now();
        let elapsed = now.duration_since(self.last_refill).as_secs_f64();
        self.tokens = (self.tokens + elapsed * self.config.refill_per_sec).min(self.config.burst);
        self.last_refill = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            Ok(())
        } else {
            let seconds = ((1.0 - self.tokens) / self.config.refill_per_sec).ceil().max(1.0) as u64;
            Err(seconds)
        }
    }
}

#[cfg(test)]
#[path = "tests/rate_limit_tests.rs"]
mod rate_limit_tests;

#[cfg(test)]
#[path = "tests/agent_task_action_budget_tests.rs"]
mod agent_task_action_budget_tests;

/// The MCP server state — cheap to clone (all `Arc`/pool handles), which
/// matters because `StreamableHttpService`'s `service_factory` clones one
/// per session (see `service` below).
#[derive(Clone)]
pub struct AgentGateway {
    db_pool: PgPool,
    authorizer: Arc<dyn Authorizer>,
    metadata: Arc<dyn MetadataRepository>,
    /// Phase 9/9c-1: the Postgres projection of Git-authored OpenSpec
    /// capabilities, requirements and System-level changes. Git remains the
    /// source of truth; MCP reads this projection just like the REST routes
    /// do, so an agent never has to scrape markdown or rebuild scope.
    spec: Arc<spec::SpecStore>,
    /// Phase 9g: shared REST/MCP impact-analysis orchestration.
    impact_analysis: Arc<ImpactAnalysis>,
    git_backend: Arc<dyn GitBackend>,
    search_index: Arc<search::CommitSearchIndex>,
    merge_requests: Arc<dyn MergeRequestRepository>,
    /// Branch protection is part of the same Merge Gate facts exposed by
    /// `apps/server`; the feedback read uses its effective rules so an agent
    /// sees the same approval requirements as a human merge attempt.
    branch_protection: Arc<dyn BranchProtectionRepository>,
    /// NF-22: `list_mr_reviews`/`submit_review`'s own backing store.
    mr_reviews: Arc<dyn MrReviewRepository>,
    /// NF-22: `list_comments`'s own backing store.
    commit_comments: Arc<dyn CommitCommentRepository>,
    code_intel: Arc<intelligence::CodeIntelIndex>,
    rationale_graph: Arc<intelligence::RationaleGraph>,
    embedder: Arc<dyn intelligence::Embedder>,
    vector_index: Arc<intelligence::PgVectorIndex>,
    organizations: Arc<dyn OrganizationRepository>,
    /// `ensure_system_for_repository`'s own backing store for the
    /// bootstrap grant a freshly created System needs -- see that tool's
    /// own doc for why it exists at all.
    role_bindings: Arc<dyn RoleBindingRepository>,
    /// `ensure_system_for_repository`'s own backing store for registering
    /// a repository into a System's composition.
    system_repositories: Arc<dyn SystemRepositoryRepository>,
    git_clone_base_url: String,
    kata_runtime_class: Option<String>,
    /// UI-8d: `resolve_task_references`'s own two new dependencies --
    /// `TaskTrackerConnector` moved to `crates/metadata` specifically so
    /// this crate (a library, unlike bin-only `apps/server`) could hold
    /// it at all (see that module's own doc for the full reasoning).
    task_references: Arc<dyn TaskReferenceRepository>,
    task_tracker: Arc<dyn TaskTrackerConnector>,
    /// `delete_branch`'s own dependency, for the identical
    /// `allowed_pushers` `team:` resolution `auth::branch_protection::
    /// evaluate_ref_updates` already needs on the REST side.
    keycloak: Arc<auth::keycloak_admin::KeycloakAdminClient>,
    /// NF-1 (`tasks/new_features_plan.md`): the only images
    /// `validate_proposed_change` will run. Config-driven, never
    /// caller-supplied. Changed by operator request (2026-09-07) from
    /// NF-1's original fail-closed default: an empty list now means no
    /// restriction; a non-empty list is exclusive. See
    /// `image_is_allowed`'s own doc.
    image_allowlist: Vec<String>,
    /// NF-1: one running validation Job per principal at a time — real,
    /// process-wide shared state (this whole struct is cheap-cloned once
    /// per MCP session, `Arc` makes every clone see the same map). See
    /// [`try_acquire_validation_slot`] for the acquire/release mechanics.
    validation_in_flight: Arc<Mutex<HashMap<String, ()>>>,
    /// `None`: validation Jobs run on Kubernetes (see [`ValidationJobRunner`]).
    validation_job_runner: Option<ValidationJobRunner>,
    /// NF-6 (`tasks/new_features_plan.md`): where `validate_proposed_change`
    /// posts its outcome as a real `mr_status_check` row -- the exact
    /// same trait `apps/server::check_runs`'s own inbound REST route
    /// writes through, so branch protection and the Merge Gate
    /// (`apps/server::merge_gate`, a pure function over whatever rows
    /// exist) see it automatically, with zero changes to either.
    check_runs: Arc<dyn CheckRunRepository>,
    /// Backlog item 9: `list_open_tasks`/`claim_task`/`release_task`/
    /// `complete_task`/`create_task`'s own backing store -- a flat,
    /// repo-scoped task queue so multiple agents can pull work without
    /// colliding (`claim` is an atomic CAS at the `metadata` layer).
    agent_tasks: Arc<dyn AgentTaskRepository>,
    /// Pilot Track PT-1: durable lifecycle for one agent execution.
    agent_runs: Arc<dyn AgentRunRepository>,
    /// The ledger of model requests (`model-core`), for the receipt of a model request and for the requests a run leaves unreported when it ends.
    /// Set by the composition root with [`AgentGateway::with_model_ledger`]; a gateway without one refuses a receipt.
    model_ledger: Option<Arc<dyn model_core::ModelLedger>>,
    context_packs: Arc<dyn ContextPackRepository>,
    checkpoints: Arc<dyn metadata::CheckpointRepository>,
    blob_store: Arc<dyn storage::BlobStore>,
    /// NF-19: publishes a real domain event (landing in `audit_event` the
    /// same way `NF-18`'s events do) once per real tool call
    /// `record_provenance` already records — see that trait's own doc
    /// (`crates/metadata::mcp_audit`) for why it's a trait here rather
    /// than a direct `apps/server`-owned publisher.
    mcp_audit: Arc<dyn McpAuditPublisher>,
    /// NF-21: a real, live-toggleable kill-switch — `true` (every
    /// pre-NF-21 clone's exact existing behavior) unless something turns
    /// it off. **Owned by `apps/server`'s own `AppState`** (constructed
    /// there, handed in via [`Self::new`]) rather than built fresh
    /// inside this constructor the way `rate_limits`/`validation_in_flight`
    /// are — this flag needs a live handle something *outside* this one
    /// cloned gateway instance can flip, which only `apps/server`'s own
    /// composition root can provide; a `Arc<AtomicBool>` built in here
    /// would never be reachable from anywhere else. Checked first, in
    /// `authenticate_with_kind`, before even parsing the Authorization
    /// header — a kill-switch refuses everyone, not only already-
    /// authenticated callers.
    mcp_gateway_enabled: Arc<AtomicBool>,
    /// NF-21: per-subject token buckets — process-wide shared state
    /// (`Arc`, same "every clone sees the same map" reasoning
    /// `validation_in_flight` already documents), built fresh here since
    /// nothing outside this crate ever needs to reach it directly.
    rate_limits: Arc<Mutex<HashMap<String, TokenBucket>>>,
    rate_limit_config: RateLimitConfig,
    agent_run_budget_config: AgentRunBudgetConfig,
    agent_run_path_policy_config: AgentRunPathPolicyConfig,
}


impl ConversationEventPayload {
    fn into_…30810 tokens truncated…points it holds, never named by the caller. Only the bound run's own ancestors are read, so a
    /// grant sees nothing outside its chain. `checkpoint` is `null` when no earlier attempt got past rung 0:
    /// the next attempt then starts from the base, as the first one did.
    #[tool(name = "get_best_checkpoint", description = "The checkpoint of the earlier attempts of this run's chain that passed the highest verification rung, with its artifacts; null when none beats the base. After a model provider's limit, the parent's last checkpoint with continuation true")]
    async fn get_best_checkpoint(&self, Parameters(params): Parameters<GetAgentRunParams>, Extension(parts): Extension<http::request::Parts>) -> Result<Json<serde_json::Value>, McpError> {
        self.get_best_checkpoint_impl(params, parts).await
    }

    #[tool(name = "list_checkpoints", description = "List immutable checkpoints for an Agent Run")]
    async fn list_checkpoints(&self, Parameters(params): Parameters<ListCheckpointsParams>, Extension(parts): Extension<http::request::Parts>) -> Result<Json<Vec<serde_json::Value>>, McpError> {
        self.list_checkpoints_impl(params, parts).await
    }

    /// Creates a durable execution and a one-hour, repository-scoped child
    /// grant. The secret is returned once so the worker can use MCP with it.
    ///
    /// See [`CreateAgentRunParams::harness`]'s own doc for what to pass
    /// there -- the field most likely to prompt a "what convention?"
    /// question (user-reported, 2026-09-09) before this was written down.
    #[tool(
        name = "create_agent_run",
        description = "Create a durable agent execution and receive its short-lived repository-scoped MCP grant. harness (required) is free-text attribution for which coding agent/tool is driving this run, e.g. 'codex', 'claude', 'opencode' -- not a fixed enum, any short lowercase identifier for your own tool is equally valid."
    )]
    async fn create_agent_run(
        &self,
        Parameters(params): Parameters<CreateAgentRunParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<AgentRunOutput>, McpError> {
        self.create_agent_run_impl(params, parts).await
    }

    #[tool(name = "list_agent_runs", description = "List durable agent executions for a repository, newest first")]
    async fn list_agent_runs(
        &self,
        Parameters(params): Parameters<ListAgentRunsParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<ListAgentRunsOutput>, McpError> {
        self.list_agent_runs_impl(params, parts).await
    }

    #[tool(name = "get_agent_run", description = "Read one durable agent execution")]
    async fn get_agent_run(
        &self,
        Parameters(params): Parameters<GetAgentRunParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<AgentRunOutput>, McpError> {
        self.get_agent_run_impl(params, parts).await
    }

    #[tool(name = "get_task_history", description = "Read the history of a task page by page: dispatch decisions and waits (with the reason), claims, every run with its outcome, retries, escalations, cancellations. Each run event says whether a detailed journal was written; the journal itself is read with get_agent_run_journal, which needs the rights to read the run")]
    async fn get_task_history(
        &self,
        Parameters(params): Parameters<GetTaskHistoryParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<task_history::TaskHistoryPage>, McpError> {
        self.get_task_history_impl(params, parts).await
    }

    #[tool(name = "get_agent_run_journal", description = "Read the detailed journal of one managed run page by page: the messages sent to the model, its answers, and each tool call with its arguments and result, secrets masked. Readable with the rights to read the run")]
    async fn get_agent_run_journal(
        &self,
        Parameters(params): Parameters<GetAgentRunJournalParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<journal_read::JournalPage>, McpError> {
        self.get_agent_run_journal_impl(params, parts).await
    }

    #[tool(name = "transition_agent_run", description = "Advance an agent execution lifecycle and revoke its child grant when it finishes")]
    async fn transition_agent_run(
        &self,
        Parameters(params): Parameters<TransitionAgentRunParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<AgentRunOutput>, McpError> {
        self.transition_agent_run_impl(params, parts).await
    }

    #[tool(name = "record_agent_run_usage", description = "Record one managed model request's actual token usage idempotently")]
    async fn record_agent_run_usage(
        &self,
        Parameters(params): Parameters<RecordAgentRunUsageParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<RecordAgentRunUsageOutput>, McpError> {
        self.record_agent_run_usage_impl(params, parts).await
    }

    /// PT-6.2/PT-6.3: a human may approve one concrete gated evaluation.
    /// The approval is deliberately separate from the immutable evaluation;
    /// an agent cannot approve its own escalation, and a retry is allowed
    /// only when its action and server-observed facts produce the same hash.
    #[tool(name = "approve_agent_run_policy", description = "Approve one exact human-gated Agent Run policy evaluation; the agent must resume and retry through its scoped grant")]
    async fn approve_agent_run_policy(
        &self,
        Parameters(params): Parameters<ApproveAgentRunPolicyParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<AgentRunPolicyApprovalOutput>, McpError> {
        self.approve_agent_run_policy_impl(params, parts).await
    }

    /// 7E's own read side — every `agent_provenance` row recorded for a
    /// repository, newest first. `Action::Read` only: this is a record of
    /// *what happened*, not a capability that needs `Write` to observe.
    #[tool(name = "list_agent_activity", description = "List recorded agent actions (propose_file_change, open_merge_request, ...) against a repository, newest first")]
    async fn list_agent_activity(
        &self,
        Parameters(params): Parameters<ListAgentActivityParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<ListAgentActivityOutput>, McpError> {
        self.list_agent_activity_impl(params, parts).await
    }

    /// Runs a real `rust-analyzer scip` index over a repository at a
    /// given ref, on demand: `GitBackend::export_worktree` checks out
    /// the real commit to a fresh temp directory, `rust-analyzer scip`
    /// (a real subprocess — the same binary this whole project's own
    /// dev environment already has installed) indexes it, and the real
    /// resulting `.scip` bytes go straight to
    /// `intelligence::CodeIntelIndex::index_scip_bytes`. Replaces
    /// whatever was previously indexed for this exact commit
    /// (idempotent — see that method's own doc); does not touch any
    /// other commit's own index.
    ///
    /// `Action::Read` only: indexing derives a read-model from a
    /// repository's existing content, the same standing a clone/fetch
    /// already has — it doesn't write anything to the repository itself.
    #[tool(
        name = "index_repository",
        description = "Run a real rust-analyzer/SCIP code-intelligence index over a repository at a given ref (on demand, not automatic)"
    )]
    async fn index_repository(
        &self,
        Parameters(params): Parameters<IndexRepositoryParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<IndexRepositoryOutput>, McpError> {
        self.index_repository_impl(params, parts).await
    }

    /// Queries an already-indexed repository (`index_repository` must
    /// have run first — this tool never indexes on the caller's behalf,
    /// so a query against a never-indexed repository just returns no
    /// occurrences, not an error).
    #[tool(
        name = "find_code_references",
        description = "Find real definitions/references of a symbol in an already-indexed repository (see index_repository)"
    )]
    async fn find_code_references(
        &self,
        Parameters(params): Parameters<FindCodeReferencesParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<FindCodeReferencesOutput>, McpError> {
        self.find_code_references_impl(params, parts).await
    }

    /// Resolves the full rationale bundle for one commit
    /// (`intelligence::RationaleGraph::rationale_for_commit`): its own
    /// indexed message/author (if `commit_index` has it), any decision
    /// records attached directly to it, and -- only if it's itself a
    /// real merge commit -- the MR it came through, that MR's reviews,
    /// the MR's own decision records, and the commit's task references.
    /// `Action::Read` only: this is a read over already-existing data,
    /// the same standing `find_code_references` has.
    #[tool(name = "explain_commit", description = "Explain why a commit looks the way it does: its decision records, the MR it was merged through (if any), that MR's reviews, and linked task references")]
    async fn explain_commit(
        &self,
        Parameters(params): Parameters<ExplainCommitParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<ExplainCommitOutput>, McpError> {
        self.explain_commit_impl(params, parts).await
    }

    /// UI-8d: lets an agent verify a proposed/actual change against what
    /// its referenced task claims -- `explain_commit`'s own
    /// `task_references` only ever surfaces `resolved_title` (cached at
    /// index time, possibly stale), never the resolved `url` (UI-8a) and
    /// never a fresh tracker fetch. A dedicated tool, not folded into
    /// `explain_commit`, because a live tracker call has a genuinely
    /// different performance/reliability profile (real network I/O, can
    /// be slow or fail) than the rest of that tool's own graph
    /// traversal -- an agent opts into it explicitly.
    ///
    /// `Action::Read` only: no state here changes (this never calls
    /// `TaskTrackerConnector::transition`, only `resolve`).
    #[tool(
        name = "resolve_task_references",
        description = "For a commit, return its matched task references with a real resolved link and a freshly-fetched live title from the tracker (when reachable) -- lets an agent verify a change against what its referenced task actually says"
    )]
    async fn resolve_task_references(
        &self,
        Parameters(params): Parameters<ResolveTaskReferencesParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<ResolveTaskReferencesOutput>, McpError> {
        self.resolve_task_references_impl(params, parts).await
    }

    /// "Наброски" idea #4 (`tasks/impr_and_errors.md`): the reverse of
    /// `resolve_task_references` above (which starts from a commit and
    /// finds its task references) -- starts from task text and finds
    /// every commit that references it. This is what "so other agents
    /// understand which tasks are already done from repository history"
    /// concretely needs: an agent about to start work on a task can check
    /// here first, rather than having to already know a candidate sha or
    /// grep commit messages by hand. `Action::Read` only, the same
    /// standing every other read-shaped tool here has.
    #[tool(
        name = "find_task_references",
        description = "Find every commit in a repo whose extracted task reference matches the given text, oldest first -- lets an agent check whether a task is already done from repository history before starting work on it"
    )]
    async fn find_task_references(
        &self,
        Parameters(params): Parameters<FindTaskReferencesParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<FindTaskReferencesOutput>, McpError> {
        self.find_task_references_impl(params, parts).await
    }

    /// Records one `decision_record` row (`intelligence::RationaleGraph::create_decision_record`)
    /// -- the "why" a future `explain_commit` call surfaces. `Action::Read`
    /// only, the same standing `submit_review`/`open_merge_request`
    /// already have: this is a metadata annotation, not a git-level
    /// write. Records provenance on success, the same as every other
    /// write-shaped tool here.
    #[tool(name = "record_decision", description = "Record why a change was made the way it was, attached to a commit sha, an MR, or both")]
    async fn record_decision(
        &self,
        Parameters(params): Parameters<RecordDecisionParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<RecordDecisionOutput>, McpError> {
        self.record_decision_impl(params, parts).await
    }

    /// Adds a task to a repository's queue -- `Action::Read` is enough,
    /// the same standing `open_merge_request`/`record_decision` need to
    /// propose *their* own new rows: nothing about creating a queue
    /// entry touches git state.
    ///
    /// **Deliberately unlinked from any System change or `tasks.md`**
    /// (user-reported confusion, 2026-09-10, this doc exists because of
    /// it): a task created here has no `spec_change_task_id` and this
    /// tool has no parameter that could set one, so it can never appear
    /// nested under a checklist line in the spec view no matter what its
    /// title says -- it is a plain, ad-hoc queue entry, the right tool
    /// for work that isn't tracked in any change's own `tasks.md` at all.
    /// If the goal is instead to work through a change's own
    /// already-pushed `tasks.md` checklist as a claimable queue, call
    /// `adopt_spec_change` for that repository/change once -- it bulk-
    /// creates the linked tasks from the real file, this tool does not
    /// and cannot retrofit that link onto a task it already created.
    #[tool(
        name = "create_task",
        description = "Add a plain, ad-hoc task to a repository's agent task queue -- NOT linked to any System change or tasks.md checklist (no field here can set that link). To work through a change's own already-pushed tasks.md as a claimable queue instead, call adopt_spec_change, which creates the properly linked tasks in one call."
    )]
    async fn create_task(&self, Parameters(params): Parameters<CreateTaskParams>, Extension(parts): Extension<http::request::Parts>) -> Result<Json<AgentTaskOutput>, McpError> {
        self.create_task_impl(params, parts).await
    }

    /// The queue's own primary read: every `open` task on a repository,
    /// newest first -- what an idle agent polls before picking up work.
    #[tool(name = "list_open_tasks", description = "List a repository's open (unclaimed) agent tasks, newest first")]
    async fn list_open_tasks(&self, Parameters(params): Parameters<ListOpenTasksParams>, Extension(parts): Extension<http::request::Parts>) -> Result<Json<ListTasksOutput>, McpError> {
        self.list_open_tasks_impl(params, parts).await
    }

    /// List tasks using the same repository, merge-request, and status selectors as REST.
    #[tool(name = "list_tasks", description = "List agent tasks with optional merge-request and status filters")]
    async fn list_tasks(&self, Parameters(params): Parameters<ListTasksParams>, Extension(parts): Extension<http::request::Parts>) -> Result<Json<ListTasksOutput>, McpError> {
        self.list_tasks_impl(params, parts).await
    }


    /// Atomically moves a task `open -> in_progress`, recording the
    /// calling identity as `claimed_by` -- the entire point of this
    /// queue: two agents racing to call this on the same task never both
    /// succeed (`AgentTaskRepository::claim`'s own atomic `UPDATE ...
    /// WHERE status = 'open'`), so a losing caller gets a clear
    /// "already claimed" error instead of silently duplicating work.
    #[tool(name = "claim_task", description = "Atomically claim an open task -- fails if it's already claimed or no longer open")]
    async fn claim_task(&self, Parameters(params): Parameters<TaskIdParams>, Extension(parts): Extension<http::request::Parts>) -> Result<Json<AgentTaskOutput>, McpError> {
        self.claim_task_impl(params, parts).await
    }

    /// `in_progress -> open`, for an agent that claimed a task and can't
    /// finish it -- only the caller who currently holds the claim may
    /// release it (`AgentTaskRepository::release`'s own doc).
    #[tool(name = "release_task", description = "Give up a claimed task, returning it to the open queue for another agent")]
    async fn release_task(&self, Parameters(params): Parameters<TaskIdParams>, Extension(parts): Extension<http::request::Parts>) -> Result<Json<AgentTaskOutput>, McpError> {
        self.release_task_impl(params, parts).await
    }

    /// `in_progress -> done`. Same claimant restriction as
    /// [`Self::release_task`]. This marks the *queue entry* finished --
    /// it has no direct effect on git state; the actual code change (if
    /// any) still goes through the normal `open_merge_request`/human
    /// review path exactly as it would without a task queue at all.
    #[tool(name = "complete_task", description = "Mark a claimed task done")]
    async fn complete_task(&self, Parameters(params): Parameters<TaskIdParams>, Extension(parts): Extension<http::request::Parts>) -> Result<Json<AgentTaskOutput>, McpError> {
        self.complete_task_impl(params, parts).await
    }

    /// A person takes a task out of the queue: an open or in-progress task is cancelled, so no agent
    /// picks it up and no controller dispatches it. Not for a run: cancelling is a person's decision
    /// about what the queue should hold, and a done or already cancelled task stays as it is.
    #[tool(name = "cancel_task", description = "Cancel an open or in-progress task so no agent picks it up (a person's action; refused for a task that is done or already cancelled)")]
    async fn cancel_task(&self, Parameters(params): Parameters<TaskIdParams>, Extension(parts): Extension<http::request::Parts>) -> Result<Json<AgentTaskOutput>, McpError> {
        self.cancel_task_impl(params, parts).await
    }

    /// `agent-task-orchestration` task 1.3 (REQ-AEP-004). Declares that
    /// `task_id` cannot be claimed until `blocking_task_id` is `done`.
    /// The blocking task may live in a different repository --
    /// `authorize_cross_repo_task` checks it independently of the
    /// `repo_id` this call was authorized against.
    #[tool(name = "add_task_dependency", description = "Declare that this task cannot start until another task is done -- the blocking task may be in a different repository")]
    async fn add_task_dependency(&self, Parameters(params): Parameters<TaskDependencyParams>, Extension(parts): Extension<http::request::Parts>) -> Result<Json<AgentTaskOutput>, McpError> {
        self.add_task_dependency_impl(params, parts).await
    }

    /// Drops one dependency edge. If that was the last unfinished
    /// blocker, `remove_dependency` unblocks `task_id` in the same call
    /// -- design.md's own named escape hatch for Развилка 11 (a
    /// `cancelled` blocker leaves its dependent `blocked` forever until
    /// someone removes the edge), so this announces the transition when
    /// it happens rather than only reporting the new state silently.
    #[tool(name = "remove_task_dependency", description = "Drop one dependency edge -- if that was the last unfinished blocker, this unblocks the task")]
    async fn remove_task_dependency(&self, Parameters(params): Parameters<TaskDependencyParams>, Extension(parts): Extension<http::request::Parts>) -> Result<Json<AgentTaskOutput>, McpError> {
        self.remove_task_dependency_impl(params, parts).await
    }

    /// What must finish before `task_id` can start. A blocker in a
    /// repository the caller cannot read is silently omitted, not shown
    /// redacted.
    #[tool(name = "list_task_blockers", description = "List what must finish before this task can start")]
    async fn list_task_blockers(&self, Parameters(params): Parameters<TaskIdParams>, Extension(parts): Extension<http::request::Parts>) -> Result<Json<ListDependencyTasksOutput>, McpError> {
        self.list_task_blockers_impl(params, parts).await
    }

    /// What `task_id` is holding up -- the reverse direction, so a
    /// dependency is visible from both ends, not only from the task
    /// that declared it (task 1.3's own DoD).
    #[tool(name = "list_task_blocked", description = "List what this task is holding up -- the reverse of list_task_blockers")]
    async fn list_task_blocked(&self, Parameters(params): Parameters<TaskIdParams>, Extension(parts): Extension<http::request::Parts>) -> Result<Json<ListDependencyTasksOutput>, McpError> {
        self.list_task_blocked_impl(params, parts).await
    }

    /// Lists every repository the calling identity may read — the exact
    /// ACL-filtered shape `apps/server::repos::list_repos` already
    /// established (list every id, then `Authorizer::enforce` per one,
    /// skip what's denied), reused here rather than re-invented so this
    /// tool inherits that same, already-tested filtering behavior rather
    /// than a second implementation of it that could silently drift.
    #[tool(name = "list_repositories", description = "List repositories the authenticated caller may read")]
    async fn list_repositories(
        &self,
        Parameters(ListRepositoriesParams {}): Parameters<ListRepositoriesParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<ListRepositoriesOutput>, McpError> {
        self.list_repositories_impl(ListRepositoriesParams {}, parts).await
    }

    /// `agent-tool-skills` (REQ-ATS-001): model-facing cards for platform tools,
    /// generated from the tool registry -- the same one `tools/list` answers
    /// from -- so there is no second list of tools to keep in step. A card only
    /// re-describes a tool; asking for one grants nothing.
    #[tool(name = "get_tool_skills", description = "Describe platform tools for a model: what each does, its required and optional parameters, and an example call. Generated from the tool registry")]
    async fn get_tool_skills(
        &self,
        Parameters(params): Parameters<GetToolSkillsParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<GetToolSkillsOutput>, McpError> {
        self.get_tool_skills_impl(params, parts).await
    }

    /// Phase 9/9c-1: list the current projected capabilities of a
    /// repository. This is a read of the platform's parsed OpenSpec model,
    /// not a fresh markdown parse, so the agent also sees source health and
    /// the last-good SHA when a later push was malformed.
    #[tool(name = "list_capabilities", description = "List the projected OpenSpec capabilities in a repository, including projection health")]
    async fn list_capabilities(
        &self,
        Parameters(params): Parameters<ListCapabilitiesParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<ListCapabilitiesOutput>, McpError> {
        self.list_capabilities_impl(params, parts).await
    }

    /// Phase 9/9c-1: resolve one stable requirement id from the projected
    /// model, returning its scenarios and owning capability so the agent can
    /// use the requirement as a traceability root without reading markdown.
    #[tool(name = "get_requirement", description = "Read one projected OpenSpec requirement by stable or provisional id")]
    async fn get_requirement(
        &self,
        Parameters(params): Parameters<GetRequirementParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<GetRequirementOutput>, McpError> {
        self.get_requirement_impl(params, parts).await
    }

    #[tool(
        name = "get_working_agreement",
        description = "Get this repository's own working agreement (rules, project context, and how to work with the tools) before doing anything else -- optionally scoped to one artifact type"
    )]
    async fn get_working_agreement(
        &self,
        Parameters(params): Parameters<GetWorkingAgreementParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<GetWorkingAgreementOutput>, McpError> {
        self.get_working_agreement_impl(params, parts).await
    }

    /// Phase 9g-3: return the same factual impact result exposed by REST.
    /// The shared service applies repository ACLs independently and never
    /// guesses from names, embeddings, or source imports.
    #[tool(name = "get_impact", description = "Find architecture and submodule repositories affected by a repository change")]
    async fn get_impact(
        &self,
        Parameters(params): Parameters<GetImpactParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<ImpactAnalysisOutput>, McpError> {
        self.get_impact_impl(params, parts).await
    }

    /// Phase 9/9c-1: list System-level changes from the SPEC projection.
    /// Authorization is deliberately on the System, not on every scoped
    /// implementation repository: scope is the object the agent is reading.
    #[tool(name = "list_spec_changes", description = "List projected OpenSpec changes for a System")]
    async fn list_spec_changes(
        &self,
        Parameters(params): Parameters<ListSpecChangesParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<ListSpecChangesOutput>, McpError> {
        self.list_spec_changes_impl(params, parts).await
    }

    /// Lists the durable product-process launches for one existing repository change.
    #[tool(name = "list_product_process_executions", description = "List version-pinned product-process executions for one repository change")]
    async fn list_product_process_executions(
        &self,
        Parameters(params): Parameters<ListProductProcessExecutionsParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<serde_json::Value>, McpError> {
        self.list_product_process_executions_impl(params, parts).await
    }

    /// Lists validated Git product-process definitions, preserving whether a profile reference is pinned.
    #[tool(name = "list_product_process_definitions", description = "List validated product-process definitions imported from Git")]
    async fn list_product_process_definitions(
        &self,
        Parameters(params): Parameters<ListProductProcessDefinitionsParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<serde_json::Value>, McpError> {
        self.list_product_process_definitions_impl(params, parts).await
    }

    /// Starts one product-process execution for a repository change. Agent Run grants do not
    /// receive this tool by default; an authorized human can start it through MCP or REST.
    #[tool(name = "start_product_process_execution", description = "Start one version-pinned product-process execution for an existing repository change")]
    async fn start_product_process_execution(
        &self,
        Parameters(params): Parameters<StartProductProcessExecutionParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<serde_json::Value>, McpError> {
        self.start_product_process_execution_impl(params, parts).await
    }

    #[tool(name = "command_product_process_execution", description = "Durably pause, resume, or cancel one product-process execution using an idempotency key and expected revision")]
    async fn command_product_process_execution(
        &self,
        Parameters(params): Parameters<ProductProcessExecutionCommandParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<serde_json::Value>, McpError> {
        self.command_product_process_execution_impl(params, parts).await
    }

    #[tool(name = "link_task_to_product_process_execution", description = "Explicitly associate one repository-change task with a single product-process execution")]
    async fn link_task_to_product_process_execution(
        &self,
        Parameters(params): Parameters<LinkTaskToProductProcessExecutionParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<serde_json::Value>, McpError> {
        self.link_task_to_product_process_execution_impl(params, parts).await
    }

    /// Phase 9/9c-1: read a complete System-level change, including its
    /// declared scope, mutable execution rows and immutable snapshots.
    #[tool(name = "get_spec_change", description = "Read one projected OpenSpec change with scope, repository lifecycle and immutable snapshots")]
    async fn get_spec_change(
        &self,
        Parameters(params): Parameters<GetSpecChangeParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<GetSpecChangeOutput>, McpError> {
        self.get_spec_change_impl(params, parts).await
    }

    /// Phase 9e: read the complete trace for a System-level change. The
    /// System permission reveals the requirement deltas, while every
    /// implementation repository is filtered independently before its tasks
    /// or agent artifacts are loaded. This makes the trace useful to a
    /// coordinator without turning a System membership into repository read
    /// access.
    #[tool(name = "get_change_trace", description = "Trace a System change from requirement deltas through repository changes and adopted agent tasks to commits and Merge Requests")]
    async fn get_change_trace(
        &self,
        Parameters(params): Parameters<GetChangeTraceParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<GetChangeTraceOutput>, McpError> {
        self.get_change_trace_impl(params, parts).await
    }

    #[tool(
        name = "adopt_spec_change",
        description = "Adopt a System change's ALREADY-PUSHED openspec/changes/<slug>/tasks.md checklist into one repository's claimable agent task queue, and start that repository's change lifecycle. This is what makes a task show up nested under its own tasks.md line in the spec view -- create_task does NOT do this, it creates an unrelated, unlinked task. Call this after tasks.md exists in git, before claim_task/create_agent_run for that work."
    )]
    async fn adopt_spec_change(
        &self,
        Parameters(params): Parameters<AdoptSpecChangeParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<AdoptSpecChangeOutput>, McpError> {
        self.adopt_spec_change_impl(params, parts).await
    }

    #[tool(
        name = "ensure_operations_change",
        description = "Establish (idempotently) this repository's standing 'operations' change -- the home for ad-hoc agent work (tests, infra, tooling) that has no behaviour-contract change and no openspec/changes/<slug>/ directory. Returns its repository_change_id; create a task under it per work item with create_task, then create_agent_run, so an agent write carries its trace."
    )]
    async fn ensure_operations_change(
        &self,
        Parameters(params): Parameters<EnsureOperationsChangeParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<EnsureOperationsChangeOutput>, McpError> {
        self.ensure_operations_change_impl(params, parts).await
    }

    /// Phase 9/9c-3: gives a coordinator one traceability-aware view of the
    /// adopted queue for a System change. Repository ACLs are applied to each
    /// group independently, so System visibility cannot be used to enumerate
    /// tasks from an implementation repository the caller cannot read.
    #[tool(name = "list_change_tasks", description = "List adopted agent tasks for a System change, grouped by readable repository")]
    async fn list_change_tasks(
        &self,
        Parameters(params): Parameters<ListChangeTasksParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<ListChangeTasksOutput>, McpError> {
        self.list_change_tasks_impl(params, parts).await
    }

    /// Phase 9/9d-1: reports whether each readable implementation repository
    /// in a System change still points at its immutable snapshot baseline.
    /// This deliberately performs live Git reads instead of trusting a
    /// cached commit-index row: a workspace coordinator needs the current
    /// branch tip, including changes that arrived after the snapshot.
    #[tool(name = "get_workspace_status", description = "Compare readable repositories in a System change with their immutable snapshot baselines")]
    async fn get_workspace_status(
        &self,
        Parameters(params): Parameters<GetWorkspaceStatusParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<GetWorkspaceStatusOutput>, McpError> {
        self.get_workspace_status_impl(params, parts).await
    }

    #[tool(name = "create_workspace", description = "Create or resume a durable coordinated workspace with one baseline branch per repository in a System change")]
    async fn create_workspace(
        &self,
        Parameters(params): Parameters<CreateWorkspaceParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<CreateWorkspaceOutput>, McpError> {
        self.create_workspace_impl(params, parts).await
    }

    #[tool(name = "get_workspace", description = "Read a durable coordinated workspace and the branch result for each repository")]
    async fn get_workspace(
        &self,
        Parameters(params): Parameters<GetWorkspaceParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<GetWorkspaceOutput>, McpError> {
        self.get_workspace_impl(params, parts).await
    }

    #[tool(name = "get_workspace_context", description = "Return changed files and linked agent tasks for each readable repository in a coordinated workspace")]
    async fn get_workspace_context(
        &self,
        Parameters(params): Parameters<GetWorkspaceContextParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<GetWorkspaceContextOutput>, McpError> {
        self.get_workspace_context_impl(params, parts).await
    }

    #[tool(
        name = "ensure_system_for_repository",
        description = "Make an existing repository able to own OpenSpec changes: creates (or reuses) the System it belongs to, registering it with role SPEC. Call this once before pushing openspec/changes/... to a repository that isn't part of a System yet. The repository's own organization/ACL placement is never touched -- System membership is a separate label, not a relocation; pass parent_org_id to nest the new System's own org node under an existing one you admin, instead of getting a disconnected root org. The response's authoring_notes field explains the requirement-id rules that most often trip up a first spec push."
    )]
    async fn ensure_system_for_repository(
        &self,
        Parameters(params): Parameters<EnsureSystemForRepositoryParams>,
        Extension(parts): Extension<http::request::Parts>,
    ) -> Result<Json<EnsureSystemForRepositoryOutput>, McpError> {
        self.ensure_system_for_repository_impl(params, parts).await
    }

}

/// `add-working-agreement-tool` task 1.3 (REQ-AGENT-SDD-029). The MCP
/// protocol reserves exactly one place for "how to use this server":
/// `InitializeResult.instructions`, handed to the client on `initialize` —
/// that is, **before any tool call**, which is what the requirement asks
/// for and what no tool description can offer on its own.
///
/// This is why the `#[tool_router]` above no longer carries
/// `server_handler`: that flag generates this impl and offers no way to set
/// `instructions`. Written by hand, the macro still fills in `call_tool`,
/// `list_tools` and `get_info` — only the instructions text is ours.
///
/// **The text stays a pointer, never a copy of the agreement.** What the
/// rules actually say is per-repository and lives in that repository's own
/// declaration (REQ-AGENT-SDD-031); an instructions string baked into the
/// binary would be exactly the platform-wide default the same requirement
/// forbids. The working *order* likewise lives in the repository's
/// configuration and reaches the agent through `get_working_agreement`'s
/// own answer (`design.md` Р3), not from here.
#[tool_handler(
    instructions = "Before doing any work in a repository here, call get_working_agreement(repo_id). One call returns that repository's own rules for agents, its project context, and the order to work in. Every repository declares its own agreement -- there is no platform-wide default, and a repository that declares none says so explicitly instead of returning one. Pass artifact_type (proposal, specs, tasks, ...) to get the rule for whatever you are about to write. Note: a repository write made with an agent token (proposing a file change, opening a merge request) is rejected unless it is attributed to an Agent Run and an adopted task; the working agreement's order explains how to establish that. You do not need a human to tell you this sequence."
)]
impl ServerHandler for AgentGateway {}

#[cfg(test)]
#[path = "tests/context_manifest_tests.rs"]
mod context_manifest_tests;

/// rmcp ends a session after `keep_alive` without a session event (a client message or a reply from the tool). A
/// tool call that runs longer than that sends no event, so the default of 300 seconds cut every long call -- a
/// validation Job for a cold build -- and dropped its Job with it. The timeout is therefore a setting
/// (`APP_MCP_SESSION_KEEP_ALIVE_SECS`) that has to cover the longest call a tool is allowed to run.
pub fn session_manager(keep_alive: std::time::Duration) -> LocalSessionManager {
    let mut manager = LocalSessionManager::default();
    manager.session_config.keep_alive = Some(keep_alive);
    manager
}

/// Builds the real `tower::Service` `apps/server` mounts at its own MCP
/// route (`/mcp`) via `axum::Router::route_service`. Stateless session
/// management (`LocalSessionManager`, in-memory, per-process) is suitable for
/// the current single-node demo; it must be revisited when a real multi-node
/// deployment needs session affinity or a shared session store.
///
/// `allowed_hosts` feeds `StreamableHttpServerConfig`'s own DNS-rebinding
/// `Host`-header guard directly -- rmcp defaults it to
/// `localhost`/`127.0.0.1`/`::1` with no way to widen it short of
/// constructing this config by hand, so a server reachable under any other
/// name rejects every MCP call with "disallowed Host header" until the
/// caller (here, `main()`, from `config::AppConfig::mcp_allowed_hosts`)
/// passes the real one. An empty slice is rmcp's own "allow any host"
/// escape hatch, not "keep rmcp's default".
///
/// `session_keep_alive` is the idle timeout of one MCP session, see [`session_manager`].
pub fn service(gateway: AgentGateway, allowed_hosts: Vec<String>, session_keep_alive: std::time::Duration) -> StreamableHttpService<AgentGateway, LocalSessionManager> {
    StreamableHttpService::new(
        move || Ok(gateway.clone()),
        Arc::new(session_manager(session_keep_alive)),
        StreamableHttpServerConfig::default().with_allowed_hosts(allowed_hosts),
    )
}

#[cfg(test)]
#[path = "tests/merge_tool_surface_tests.rs"]
mod merge_tool_surface_tests;

#[cfg(test)]
#[path = "tests/validation_postgres_runtime_tests.rs"]
mod validation_postgres_runtime_tests;
