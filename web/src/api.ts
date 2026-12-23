// API wrapper over the real REST routes. Same-origin `/api/*`: the iam-proxy
// web layer injects `Authorization: Bearer <session token>` server-side
// (REQ-AUTH-001) -- the SPA never attaches credentials itself, and any
// Authorization header a caller tried to set would be dropped by the proxy
// anyway (measured, evidence/2.1).

import { config } from "./config";

export interface RepoSummary {
  id: string;
  path: string;
  /// Real visibility level (`RepoResponse::visibility`'s own "private" /
  /// "internal" values) -- surfaced so the repository list can badge each
  /// row the way the rest of the platform talks about exposure, without a
  /// second fetch per repository.
  visibility?: string;
  org_id?: string;
  /// Real last-activity time (`RepoResponse::updated_at`'s own doc) —
  /// the newest real ref update for a repo something has pushed to,
  /// falling back to creation time for one nothing has.
  updated_at: string;
  /// REQ-RMR-013: bulk mirror summary from the same list response. Absent
  /// means the repository has no mirror; the remote URL and secrets are never
  /// part of it.
  mirror?: RepoMirrorSummary;
  /// Whether this caller may open the admin-only mirror history.
  can_admin?: boolean;
}

export interface RepoMirrorSummary {
  mirrors: RepoMirrorEntry[];
}

export interface RepoMirrorEntry {
  mirror_id: string;
  direction: string;
  last_pull_status?: string;
  last_pull_synced_at?: string;
  last_pull_outcome?: string;
  last_push_status?: string;
  last_push_synced_at?: string;
  last_push_outcome?: string;
}

export interface TreeEntry {
  name: string;
  oid: string;
  is_dir: boolean;
  is_submodule: boolean;
}

export interface BlobContent {
  path: string;
  size: number;
  is_binary: boolean;
  content?: string;
}

export interface Signature {
  name: string;
  email: string;
}

export interface CommitInfo {
  oid: string;
  parents: string[];
  author: Signature;
  author_time: string;
  committer: Signature;
  committer_time: string;
  message: string;
}

export interface CommitLogPage {
  commits: CommitInfo[];
  next_cursor?: string;
}

export interface RefInfo {
  name: string;
  target: string;
  /// UI-14/NF-16: whether this ref is the repository's real, current
  /// default branch -- resolved fresh server-side on every call, never
  /// stale. Always false for a tag.
  is_default: boolean;
}

export interface BlameLine {
  oid: string;
  author: Signature;
  author_time: string;
  summary: string;
  line_number: number;
  content: string;
}

export type OrgKind = "ORGANIZATION" | "GROUP" | "SYSTEM";

export interface OrgSummary {
  id: string;
  parent_id?: string;
  name: string;
  slug: string;
  path: string;
  kind: OrgKind;
  architecture_doc?: string | null;
}

export interface RoleBindingInfo {
  id: string;
  org_id: string;
  org_path: string;
  subject: string;
  role: string;
  effect: string;
}

/// Task 9a-1's `SystemRepositoryRole` enum (`system_repositories.rs`,
/// `metadata::SystemRepository`) -- the exact set the server's own
/// `parse_role` accepts, in the same order its 400 message lists them.
export type SystemRepositoryRole = "SPEC" | "IMPLEMENTATION" | "INFRASTRUCTURE" | "DOCUMENTATION" | "TEST" | "SDK" | "OTHER";

/// One row of a System's engineering composition
/// (`GET /orgs/{id}/system-repositories`) -- deliberately just
/// `{system_id, repo_id, role, created_at}`, the server's own
/// `SystemRepositoryResponse` shape. No repository path/name here: this
/// is composition, not ownership (`system_repositories.rs`'s own module
/// doc), so the human-readable path is resolved client-side against
/// `listRepos()`, not denormalized onto this row.
export interface SystemRepositoryInfo {
  system_id: string;
  repo_id: string;
  role: SystemRepositoryRole;
  created_at: string;
}

/// UI-18: one resolved, real applicable-to-this-repo permission --
/// `scope` distinguishes *where* it's granted (`repo_role_bindings.rs`'s
/// own doc): `"repo"` (this repository's own synthetic node, NF-25),
/// `"org"` (the repo's own containing org), or `"inherited"` (some
/// ancestor further up the tree).
export interface RepoPermissionInfo {
  subject: string;
  role: string;
  effect: string;
  org_path: string;
  scope: "repo" | "org" | "inherited";
}

/// UI-8c: an org's own configured `task_reference_pattern` row.
export interface TaskReferencePatternInfo {
  id: string;
  org_id: string;
  tracker_name: string;
  pattern: string;
  url_template?: string;
}

export interface BranchProtectionRule {
  id: string;
  repo_id: string;
  pattern: string;
  block_direct_push: boolean;
  block_force_push: boolean;
  required_approvals: number;
  /// Backlog item 2 (tasks/impove_05_09.md): a human's own approval,
  /// separate from `required_approvals` (which a bot/agent review can
  /// also satisfy) -- real Merge Gate enforcement, not just recorded
  /// (`mr_review::required_human_approvals_satisfied`).
  required_human_approvals: number;
  allowed_pushers: string[];
  /// Backlog item 2: the actual "merge gate" setting -- which CI check
  /// contexts (e.g. `ci/build`, `architecture/conformance`) must report
  /// success before a merge into a matching branch is allowed. Empty
  /// means every reported check counts (the legacy default).
  required_check_contexts: string[];
}

export interface OrgBranchProtectionDefault {
  id: string;
  org_id: string;
  pattern: string;
  block_direct_push: boolean;
  block_force_push: boolean;
  required_approvals: number;
  required_human_approvals: number;
  allowed_pushers: string[];
  required_check_contexts: string[];
}

/// One entry of `GET /repos/{id}/branch-protection`'s own `inherited`
/// list -- an org-level default this repo would apply, unless
/// `shadowed_by_repo_rule` says a rule in `rules` already overrides it
/// for the identical pattern.
export interface InheritedBranchProtectionRule extends OrgBranchProtectionDefault {
  org_path: string;
  shadowed_by_repo_rule: boolean;
}

export interface BranchProtectionListing {
  rules: BranchProtectionRule[];
  inherited: InheritedBranchProtectionRule[];
}

export interface MergeRequestInfo {
  tags?: string[];
  change_intent?: string | null;
  id: string;
  target_repo_id: string;
  target_branch: string;
  source_repo_id: string;
  source_branch: string;
  title: string;
  description: string;
  author_subject: string;
  status: string;
  is_draft: boolean;
  merge_commit_oid?: string;
  created_at: string;
  updated_at: string;
  merged_at?: string;
  closed_at?: string;
  stacked_on_mr_id?: string;
}

/// A lightweight nested MR summary -- `MergeRequestDetail.stacked_on`/
/// `.children`, not the full `MergeRequestInfo` shape (avoids an N+1
/// temptation on the server side -- see `apps/server::merge_requests`'s
/// own `StackedMrSummaryResponse` doc).
export interface StackedMrSummary {
  id: string;
  title: string;
  status: string;
  source_branch: string;
  target_branch: string;
}

/// `openspec/changes/mr-mergeability-status`, REQ-CR-001/002/006 --
/// computed live on every read of `GET .../{mrId}`, never cached.
/// `status` is `"MERGEABLE"`, `"CONFLICT"`, or `"UNKNOWN"` (unknown for a
/// draft, a not-open request, or a real git-level failure resolving
/// either branch -- never used to mean clean or conflicting).
export interface ObligationInfo {
  kind: string;
  name: string;
  state: "satisfied" | "pending" | "running_coverage" | "missing" | "failed" | "stale" | "incompatible";
  detail: string;
}

export interface Mergeability {
  status: "MERGEABLE" | "CONFLICT" | "GATE_BLOCKED" | "UNKNOWN";
  conflicting_paths: string[];
  /// Non-empty only when `status === "GATE_BLOCKED"` -- the Merge Gate's
  /// own reasons (required checks/approvals not satisfied), verbatim.
  /// User-reported: a `MERGEABLE` badge next to a merge that still 409'd
  /// with "a required check is failing" -- the git tree merged cleanly,
  /// but nothing had asked the gate before showing the badge.
  /// Optional for rolling deployments: an older server predates this
  /// field entirely and omits it, same reason `mergeability` itself is
  /// optional on `MergeRequestDetail`.
  gate_reasons?: string[];
  /// REQ-UVE-012 (EE-1 task 3.3): the per-obligation explanation of the
  /// same gate decision — required checks, the AI review, scenario
  /// obligations. Optional for rolling deployments, same as
  /// `gate_reasons`.
  obligations?: ObligationInfo[];
  blocked_by_base: { merge_request_id: string; status: string } | null;
}

/// One sibling repository/MR pair in a `CoordinatedChange` -- see that
/// interface's own doc.
export interface CoordinatedRepository {
  repo_id: string;
  repo_path: string;
  merge_request_id: string | null;
  merge_request_title: string | null;
  merge_request_status: string | null;
}

/// User-reported (2026-09-08): `open_change_set` can open a real MR in
/// several independent repositories for the same coordinated OpenSpec
/// change, with nothing on the MR page itself showing that relationship.
/// `repositories` never includes the MR's own repo -- only the siblings,
/// and only the ones the caller can read.
export interface CoordinatedChange {
  spec_change_id: string;
  system_id: string;
  slug: string;
  title: string | null;
  repositories: CoordinatedRepository[];
}

/// `GET /repos/{id}/merge-requests/{mrId}`'s own real response shape --
/// the flat `MergeRequestInfo` plus, when relevant, the parent this MR is
/// stacked on and the MRs stacked on top of it.
export interface MergeRequestDetail extends MergeRequestInfo {
  stacked_on: StackedMrSummary | null;
  children: StackedMrSummary[];
  /// Optional for the same reason `cross-repo-change-set`'s `workspaces`/
  /// `readiness`/`outstanding` are: a rolling deployment can serve this
  /// page from a frontend build newer than the backend it's talking to,
  /// and `mergeability` is one of the fields that arrived after `stacked_on`/
  /// `children` did.
  mergeability?: Mergeability;
  coordinated_change?: CoordinatedChange | null;
}

/// `POST .../merge`'s 409 body when the refusal is structured
/// (REQ-CR-004/006) rather than a generic error -- a real conflict or a
/// stacked merge request whose base has not merged yet.
export interface MergeFailureBody {
  reason: string;
  conflicting_paths: string[];
  blocked_by_base_mr_id: string | null;
}

/// Thrown by `mergeMergeRequest` on a 409 whose body parsed as
/// `MergeFailureBody` -- callers that only want a message can still read
/// `.message`; callers that want to show conflicting files or the
/// blocking base MR read `.conflictingPaths`/`.blockedByBaseMrId`.
export class MergeFailureError extends Error {
  conflictingPaths: string[];
  blockedByBaseMrId: string | null;
  constructor(body: MergeFailureBody) {
    super(body.reason);
    this.name = "MergeFailureError";
    this.conflictingPaths = body.conflicting_paths;
    this.blockedByBaseMrId = body.blocked_by_base_mr_id;
  }
}

export interface MrReviewInfo {
  id: string;
  mr_id: string;
  reviewer_subject: string;
  state: string;
  submitted_at: string;
}

export interface CheckRunInfo {
  id: string;
  repo_id: string;
  sha: string;
  context: string;
  status: string;
  conclusion?: string;
  details_json: unknown;
  target_url?: string;
  annotations: { file: string; line: number; message: string }[];
  created_at: string;
  updated_at: string;
}

/// One line of a diff hunk -- `kind` is `"context"` / `"added"` /
/// `"removed"`, matching `DiffLineResponse`'s own real values 1:1.
export interface DiffLine {
  kind: "context" | "added" | "removed";
  content: string;
}

export interface DiffHunk {
  old_start: number;
  old_lines: number;
  new_start: number;
  new_lines: number;
  lines: DiffLine[];
}

/// A real Rust enum (`ChangeKindResponse`) flattened via `#[serde(tag =
/// "kind")]` -- `from`/`similarity_percent` are present only when `kind`
/// is `"renamed"` or `"copied"`, matching the backend's own real shape.
export interface FileChange {
  path: string;
  kind: "added" | "deleted" | "modified" | "renamed" | "copied";
  from?: string;
  similarity_percent?: number;
  old_oid?: string;
  new_oid?: string;
  is_binary: boolean;
  hunks: DiffHunk[];
  /// REQ-OPS-010: this file's own content was left out because the
  /// backend's diff budget was already spent -- `hunks` is empty for the
  /// same reason a binary file's is, so this must be checked before
  /// rendering "no content changes" (task 2.6's own named trap). Always
  /// `false` for `CommitDiff`'s files today (that endpoint has no budget
  /// yet), but the field is always present since both responses reuse
  /// the same backend `FileChangeResponse`.
  truncated: boolean;
}

export interface MrDiff {
  target_oid: string;
  source_oid: string;
  files: FileChange[];
  /// REQ-OPS-010: at least one file above was truncated. The file list
  /// itself is always complete, so this is the only way to tell "nothing
  /// more changed" apart from "the backend stopped paying for content."
  truncated: boolean;
  /// Content is loaded for a window of files; the offset of the next window,
  /// `null` when the whole list is covered.
  next_offset?: number | null;
}

/// `GET /repos/{id}/commits/{sha}/diff` (UI-2d) -- a single commit's own
/// diff, against its real first parent. Same shape as `MrDiff` in
/// everything but field names, so `DiffView` accepts either.
export interface CommitDiff {
  oid: string;
  parent_oid: string;
  files: FileChange[];
  /// "Наброски" idea #3: the commit's own full metadata, including its
  /// full message -- previously this response carried only the diff.
  commit: CommitInfo;
}

/// A commit comment (P2-7) -- general (`file_path`/`line` both absent)
/// or inline (both present). UI-4c anchors an MR's own inline comments
/// at its source tip sha, the same real anchor `DiffView` already shows
/// line numbers against.
/// UI-8: a `task_reference` row extracted from this commit's own
/// message (`indexer::extract_and_resolve_task_references`, run once
/// per new commit per push -- MR titles/descriptions are never
/// extracted from, only real commit messages). `url` is already
/// resolved server-side (`metadata::resolve_reference_url`, UI-8a) --
/// `null` when the repo has no org, the matching pattern predates
/// `url_template`, or no pattern with this `tracker_name` exists.
export interface TaskReference {
  id: string;
  repo_id: string;
  sha: string;
  reference_text: string;
  tracker_name: string;
  resolved_title?: string;
  url?: string;
}

/// "Наброски" idea #3 (the AI-agent-metadata half): the same rationale
/// bundle the `explain_commit` MCP tool already exposes to agents, now
/// reachable from the web UI too -- a commit's decision records, the MR
/// it was merged through (if any) with that MR's reviews and its own
/// decision records, and the commit's task references.
export interface IndexedCommitInfo {
  sha: string;
  author_name: string;
  author_email: string;
  author_time: string;
  message: string;
}

export interface DecisionRecord {
  id: string;
  title: string;
  body: string;
  author_subject: string;
  author_kind: "human" | "agent";
  confidence?: number;
  commit_sha?: string;
  mr_id?: string;
  created_at: string;
}

export interface RationaleMergeRequestSummary {
  id: string;
  title: string;
  source_branch: string;
  target_branch: string;
  author_subject: string;
}

export interface RationaleMrReview {
  reviewer_subject: string;
  state: "approved" | "changes_requested";
  author_kind: "human" | "agent";
  submitted_at: string;
}

export interface Rationale {
  /// Null when the commit exists in git but the async commit indexer
  /// hasn't caught up to it yet -- everything else in the bundle still
  /// resolves either way.
  commit?: IndexedCommitInfo;
  decision_records: DecisionRecord[];
  /// Only present when the requested commit is itself a real merge commit.
  merge_request?: RationaleMergeRequestSummary;
  mr_reviews: RationaleMrReview[];
  mr_decision_records: DecisionRecord[];
  task_references: TaskReference[];
}

export interface CommitComment {
  id: string;
  repo_id: string;
  /// Set for a comment anchored to a commit; absent for one posted on a
  /// merge request as a whole (`mr_id` is set instead) -- exactly one of
  /// the two is ever set.
  sha?: string;
  mr_id?: string;
  author_subject: string;
  body: string;
  file_path?: string;
  line?: number;
  /// `"comment" | "improvement" | "issue"`, always optional.
  category?: string;
  /// `"minor" | "major" | "blocking"` -- set exactly when `category` is `"issue"`.
  severity?: string;
  /// Current state of the review remark, independent from the linked task's state.
  review_state?: "open" | "addressed" | "resolved" | "dismissed";
  ai_review_finding: boolean;
  ai_review_confirmed: boolean;
  ai_review_fix_eligible: boolean;
  /// `review-work-items` task 2.1: the diff version this comment was
  /// composed against -- only ever set together, and only on an
  /// `mr_id`-anchored row (a bare commit comment has no second side to
  /// diff against). `side` is `"old" | "new"`.
  diff_base_sha?: string;
  diff_head_sha?: string;
  side?: string;
  line_end?: number;
  /// `review-work-items` task 2.6: real, verified attribution -- `"human"
  /// | "agent"`, the grant's own real name as it was at the moment of
  /// this comment (a later rename never rewrites it), and the durable
  /// Agent Run this grant was minted for, when the grant is run-bound.
  /// All three absent means no attribution was recorded (every comment
  /// from before this task, or a system-generated one) -- shown as an
  /// honest absence, never guessed from `author_subject`.
  author_kind?: "human" | "agent";
  grant_name_snapshot?: string;
  agent_run_id?: string;
  /// `review-work-items` task 2.2: the comment this one replies to, and
  /// that discussion's own root id. Both absent for a root comment
  /// (every comment before this task, and every new top-level comment
  /// since); both set for a reply, however deep the reply chain -- always
  /// the one flat root, never a recursive parent chain.
  parent_id?: string;
  root_id?: string;
  /// Where this diff-anchored MR comment sits in the current diff
  /// (`GET .../merge-requests/{id}/comments` only). `outdated` is display
  /// only -- a vanished line never means the remark was resolved.
  /// Set by the MR comments listing on a root that has replies: the true
  /// total, since only the first 20 are inlined (`listReplies` pages the rest).
  reply_count?: number;
  position?: { state: "same" | "moved"; line: number } | { state: "outdated"; line?: undefined } | null;
  created_at: string;
}

/// `review-work-items` task 2.2: `GET /repos/{id}/comments/{comment_id}/replies`'s
/// own response shape -- one discussion's own next page of replies.
export interface CommentReplyPage {
  replies: CommitComment[];
  /// The true total number of replies under this root, regardless of how
  /// many are in this page.
  total: number;
}

/// UI-6: a `search::CommitHit`, re-checked against casbin per-hit by
/// `search_api.rs` before it's ever returned -- every row this type
/// describes is one the caller could already `git clone` and see for
/// themselves, never a leak of a private repo's own commit history.
export interface CommitHit {
  repo_id: string;
  sha: string;
  message: string;
  author_name: string;
  author_email: string;
  author_time: string;
  score: number;
}

/// NF-35: `search::FileHit`, `CommitHit`'s file-content sibling -- same
/// per-hit casbin re-check as `search_api::search_commits` before it's
/// ever returned.
export interface FileHit {
  repo_id: string;
  path: string;
  blob_oid: string;
  content: string;
  /// A short excerpt of `content` around the best match.
  snippet: string;
  /// `[start, end)` byte offset pairs *into `snippet`* (not `content`),
  /// one per matched term -- plain data, not pre-rendered HTML, so the
  /// caller builds its own highlight markup (see `SearchPage`'s own
  /// `HighlightedSnippet`).
  highlighted_ranges: [number, number][];
  score: number;
}

/// A live `cluster_node` row (`GET /cluster/nodes`) -- only ever
/// includes nodes whose heartbeat is still fresh (`cluster_membership.rs`'s
/// own `STALE_AFTER`), so every row here is a real, currently-live node,
/// not a historical roster.
export interface ClusterNode {
  node_id: string;
  joined_at: string;
  last_heartbeat_at: string;
}

/// UI-6: `mirror_config`'s own real sync bookkeeping, over the wire for
/// the first time. Pull and push are separate (REQ-RMR-009), so a
/// successful pull cannot hide a rejected push; each timestamp is `null`
/// until that direction has been attempted.
export interface MirrorInfo {
  id: string;
  repo_id: string;
  direction: string;
  remote_url: string;
  credentials_secret_id?: string;
  last_pull_status?: string;
  last_pull_synced_at?: string;
  last_pull_outcome?: string;
  last_push_status?: string;
  last_push_synced_at?: string;
  last_push_outcome?: string;
}

export interface MirrorSyncAttempt {
  id: string;
  direction: string;
  status: string;
  started_at: string;
  finished_at?: string;
  updated_refs: string[];
  rejected_refs: string[];
  error?: string;
  duration_ms?: number;
}

export interface MirrorCredentialInfo {
  id: string;
  label: string;
  kind: string;
  active: boolean;
  created_at: string;
  updated_at: string;
}

/// Phase 7, 7E -- one real recorded Agent Gateway action
/// (`GET /repos/{id}/agent-activity`, `agent_activity.rs`). `action` is
/// the MCP tool name ("propose_file_change", "open_merge_request",
/// "record_decision", ...); `resource_ref` is whatever that tool itself
/// produced (a branch name, an MR id, a decision-record id).
export interface AgentActivityEntry {
  subject: string;
  token_kind: "human" | "agent";
  action: string;
  resource_ref: string;
  created_at: string;
  outcome?: string;
  decision_title?: string;
  decision_body?: string;
  decision_commit_sha?: string;
  decision_mr_id?: string;
  model_id?: string;
  session_id?: string;
  repository_change_id?: string;
  agent_task_id?: string;
  commit_sha?: string;
  merge_request_id?: string;
  agent_run_id?: string;
}

/// Pilot Track PT-1 -- one durable external-agent execution. The UI keeps
/// the technical identifiers available in details, but uses harness/model and
/// lifecycle status as the human-facing summary.
export interface AgentRunInfo {
  id: string;
  repo_id: string;
  system_id?: string;
  spec_change_id?: string;
  agent_task_id?: string;
  repository_change_id?: string;
  parent_run_id?: string;
  execution_plan_id?: string | null;
  subject: string;
  token_kind: "human" | "agent";
  harness: string;
  provider?: string;
  model_id?: string;
  status: "created" | "running" | "waiting_feedback" | "waiting_human" | "waiting_external" | "completed" | "failed" | "cancelled" | "timed_out";
  context_pack_id?: string;
  /// Hash of the immutable Context Pack manifest attached to this run.
  /// It lets the UI and auditors pin the exact context used by the agent.
  context_pack_manifest_hash?: string;
  grant_id?: string;
  started_at?: string;
  finished_at?: string;
  input_tokens?: number;
  output_tokens?: number;
  reported_cost_micros?: number;
  usage_source?: string;
  outcome?: string;
  summary?: string;
  /// REQ-ARJ-001: a detailed journal was written for this run (the organization's setting when the run was created).
  journal_enabled?: boolean;
  /// REQ-ARJ-006: the worker could not record some entries; the journal is missing them from `journal_first_missing_seq`.
  journal_incomplete?: boolean;
  journal_first_missing_seq?: number | null;
  created_at: string;
  updated_at: string;
  /// `agent-work-continuity` task 2.7 (REQ-AWC-009): the concrete external
  /// operation this run is parked on, present only while `status` is
  /// `waiting_external`.
  waiting_external_operation?: WaitingExternalOperationInfo;
  diagnostics?: DiagnosticProjection;
}

export interface ManagedStartDiagnostic {
  seq: number;
  run_id: string | null;
  recorded_at: string;
  code: string;
  stage: string;
  retryable: boolean;
  next_action: string;
  last_progress_at: string | null;
  retry_at: string | null;
}

export interface DiagnosticProjection {
  status: "present" | "none" | "not_loaded" | "unavailable" | "manual";
  events: ManagedStartDiagnostic[];
}

export interface WaitingExternalOperationInfo {
  operation_id: string;
  scope: string;
  permission: string;
  status: "intent_recorded" | "submitted" | "unknown" | "succeeded" | "failed" | "blocked";
  reconcile_attempts: number;
  next_reconcile_at?: string;
  reconcile_deadline_at?: string;
}

/// The two auxiliary event streams are intentionally kept separate from the
/// run envelope: they are append-only evidence, while an Agent Run is a
/// mutable lifecycle object. The Agent Activity page joins them by run id.
export interface AgentRunFeedbackEvent {
  id: string;
  agent_run_id: string;
  event_key: string;
  topic: string;
  merge_request_id?: string;
  repo_id?: string;
  sha?: string;
  context?: string;
  conclusion?: string;
  payload: Record<string, unknown>;
  created_at: string;
}

export interface AgentRunPolicyEvaluation {
  id: string;
  agent_run_id: string;
  action: string;
  verdict: string;
  policy_version: string;
  risk_class: string;
  facts: Record<string, unknown>;
  decision: Record<string, unknown>;
  reason: string;
  requested_paths: string[];
  facts_hash: string;
  created_at: string;
  /// Set when a human already approved this evaluation; the evaluation's
  /// `verdict` stays `human_gate`/`escalate` regardless.
  approval_id?: string | null;
  approved_by?: string | null;
  approved_at?: string | null;
}

/// One `agent_run_policy_evaluation` row still awaiting a human decision,
/// with enough of its parent run's own context to render a repo-wide
/// approvals inbox without a second round-trip per row --
/// `repo-scoped-agent-path-policy` task 1.4 (REQ-AEP-003).
export interface PendingAgentRunPolicyEvaluation extends AgentRunPolicyEvaluation {
  run_harness: string;
  run_subject: string;
  run_started_at?: string;
}

/// `GET /repos/{id}/agent-run-path-policy`'s own response shape --
/// `repo-scoped-agent-path-policy` task 1.3 (REQ-AEP-002). `source` is
/// `"repository" | "organization" | "deployment" | "default"`;
/// `source_org_path` is only set when `source === "organization"`.
export interface AgentRunPathPolicy {
  repo_id: string;
  allowed_path_globs: string[];
  source: "repository" | "organization" | "deployment" | "default";
  source_org_path?: string;
}

export type AgentAutonomyMode = "strict_control" | "standard_engineering_autonomy";

export interface AgentAutonomyPolicy {
  repo_id: string;
  mode: AgentAutonomyMode;
  source: "repository" | "organization" | "deployment" | "task" | "default";
  source_org_path?: string | null;
  mandatory: boolean;
}

/// Effective repo-scoped limits and the source of each risk-class value.
export interface AgentRunActionBudget {
  repo_id: string;
  low_actions: number | null;
  medium_actions: number | null;
  high_actions: number | null;
  effective_low_actions: number;
  effective_medium_actions: number;
  effective_high_actions: number;
  low_source: "repository" | "deployment";
  medium_source: "repository" | "deployment";
  high_source: "repository" | "deployment";
}

export interface ContextPackInfo {
  id: string;
  run_id: string;
  repo_id: string;
  source_sha: string;
  manifest: Record<string, unknown>;
  manifest_hash: string;
  created_at: string;
}

/// UI-12: one registered outbound webhook (`GET/POST /repos/{id}/webhooks`,
/// `webhooks.rs`). The signing secret is never returned -- `has_transform`
/// is the only signal a transform plugin exists, same "write-only secret"
/// shape as `MirrorInfo.credentials_secret_id`.
export interface WebhookConfigInfo {
  id: string;
  repo_id: string;
  url: string;
  created_at: string;
  has_transform: boolean;
  /// task-webhooks (REQ-TWH-001): which event types this webhook
  /// receives -- `["push"]` for every webhook registered before this
  /// field existed.
  events: WebhookEventType[];
}

/// task-webhooks: the only two event types a webhook can subscribe to
/// today (`webhooks.rs::KNOWN_EVENTS`).
export type WebhookEventType = "push" | "task_status_changed";

/// One row of a webhook's delivery log (`GET
/// /repos/{id}/webhooks/{webhook_id}/deliveries`). `response_status`/
/// `response_body` are NF-13 additions -- `null` on a row from before
/// that migration, or if every attempt so far failed to even connect.
/// agent-task-orchestration task 3.1 (design.md, Развилка 14): the
/// actual delivered event, verbatim, shaped by `event_type`. A
/// `task_status_changed` row recorded before this migration carries
/// only `task_id`/`old_status`/`new_status`/`occurred_at` and
/// `_reconstructed: true` -- no `title`, `repo_id`, `claimed_by`,
/// `skill_tags`, or `openspec`; the server refuses to redeliver those.
export type WebhookDeliveryPayload = Record<string, unknown> & {
  // push
  repo?: string;
  ref?: string;
  old?: string;
  new?: string;
  // task_status_changed
  task_id?: string;
  old_status?: string;
  new_status?: string;
  occurred_at?: string;
  _reconstructed?: boolean;
};

export interface WebhookDeliveryInfo {
  id: string;
  /// task-webhooks: `"push"`, `"task_status_changed"`, or a future event
  /// type -- shapes `payload` below.
  event_type: WebhookEventType;
  payload: WebhookDeliveryPayload;
  status: "pending" | "delivered" | "dead_lettered";
  attempt_count: number;
  last_error?: string;
  delivered_at?: string;
  created_at: string;
  response_status?: number;
  response_body?: string;
}

/// A registered SSH public key (P3-6, `ssh_keys.rs`) -- `fingerprint` is
/// always server-derived from the key material itself, never trusted
/// from the client (`ssh_keys.rs`'s own doc).
export interface SshKeyInfo {
  id: string;
  name: string;
  key_type: string;
  fingerprint: string;
  created_at: string;
  /// Absent/undefined for an active key. `listSshKeys` intentionally
  /// still returns revoked ones (an audit trail, not just "my active
  /// keys"), so this is the only way to tell them apart.
  revoked_at?: string;
}

/// Any API 401 means the server-side session is dead (the proxy injects
/// credentials itself; the SPA has nothing to renew) -- recover instead of
/// showing dead error states: redirect to the proxy's sign-in, returning
/// to the current page. If the Keycloak SSO session is alive this is
/// seamless; if not, it lands on the login form. The cooldown guard keeps
/// a broken session from looping login -> 401 -> login. Network-level
/// failures are recovered the same way: a dead session can also surface as
/// a 302 that fetch follows cross-origin and dies on CORS (user-reported
/// "network error" after token expiry, 2026-12-07) -- an opaque failure
/// with no status to inspect.
let lastAuthRedirect = 0;
function recoverAuth(): void {
  if (Date.now() - lastAuthRedirect < 10_000) return;
  lastAuthRedirect = Date.now();
  const here = window.location.pathname + window.location.search;
  window.location.assign(`${config.authBaseUrl}/oauth2/start?rd=${encodeURIComponent(here || "/")}`);
}

async function apiFetch(path: string): Promise<Response> {
  let res: Response;
  try {
    res = await fetch(`${config.apiBaseUrl}/api${path}`, {
      headers: { "X-Requested-With": "fetch" },
    });
  } catch {
    recoverAuth();
    throw new Error(`${path}: network error -- redirecting to sign-in`);
  }
  if (res.status === 401) recoverAuth();
  return res;
}

/// Mutating calls (`POST`/`PUT`/`PATCH`/`DELETE`) -- no Authorization header
/// here either; the proxy injects it from the server-side session.
async function apiMutate(path: string, method: "POST" | "PUT" | "PATCH" | "DELETE", body?: unknown, extraHeaders: Record<string, string> = {}): Promise<Response> {
  let res: Response;
  try {
    res = await fetch(`${config.apiBaseUrl}/api${path}`, {
      method,
      headers: {
        "X-Requested-With": "fetch",
        ...extraHeaders,
        ...(body !== undefined ? { "Content-Type": "application/json" } : {}),
      },
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
  } catch {
    recoverAuth();
    throw new Error(`${path}: network error -- redirecting to sign-in`);
  }
  if (res.status === 401) recoverAuth();
  return res;
}

async function expectOk(res: Response, what: string): Promise<Response> {
  if (!res.ok) {
    const text = await res.text().catch(() => "");
    throw new Error(`${what} -> HTTP ${res.status}${text ? `: ${text}` : ""}`);
  }
  return res;
}

/// `orgId`: a real, indexed server-side filter (`?org_id=`) — omit to
/// list every repository the caller may read, same as before this
/// parameter existed.
export async function listRepos(orgId?: string, language?: string): Promise<RepoSummary[]> {
  const params = new URLSearchParams();
  if (orgId) params.set("org_id", orgId);
  if (language) params.set("language", language);
  const query = params.toString();
  const path = query ? `/repos?${query}` : "/repos";
  const res = await expectOk(await apiFetch(path), "GET /repos");
  return (await res.json()) as RepoSummary[];
}

/// `GET /repos/{id}` -- one repository's own real metadata by id.
/// User-reported: pages that only have `repoId` (a direct link, a
/// refresh, or a chain of pages that quietly passed a truncated
/// id-prefix placeholder forward as if it were the real path) had no
/// authoritative way to learn the real `path`/`org_id`, most visibly
/// the clone-URL dialog showing a broken URL built from that
/// placeholder.
export async function getRepo(repoId: string): Promise<RepoSummary> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}`), "GET repo");
  return (await res.json()) as RepoSummary;
}

/// `DELETE /repos/{id}` (manual §4.8) -- requires `admin`, and the
/// backend itself refuses (409) a fork-network root with live forks.
/// Real, unrecoverable cascade on success: the Postgres row and every
/// real foreign key hanging off it, the on-disk repo directory, and any
/// LFS objects ever confirmed for it -- `expectOk` surfaces either
/// refusal as a real thrown error the caller renders, never a silent
/// no-op.
export async function deleteRepo(repoId: string): Promise<void> {
  await expectOk(await apiMutate(`/repos/${repoId}`, "DELETE"), "DELETE repo");
}

/// `POST /repos/{id}/fork` (P1-8, `ARCHITECTURE.md` §4.6). `orgId`
/// omitted means "fork into the org-less, unscoped space" -- the backend
/// itself rejects that (400) for an org-scoped source repo (forking it
/// unscoped would make its full history readable/writable by any
/// authenticated caller, wider than the source's own audience), and
/// `expectOk` surfaces that as a real thrown error rather than a
/// silently-swallowed one.
export async function forkRepo(sourceRepoId: string, path: string, orgId?: string): Promise<RepoSummary> {
  const res = await apiMutate(`/repos/${sourceRepoId}/fork`, "POST", { path, org_id: orgId || undefined });
  await expectOk(res, "POST fork");
  return (await res.json()) as RepoSummary;
}

/// UI-11 (`tasks/new_features_plan.md`): `POST /repos` -- real since
/// Phase 0, never called from this frontend until now, which is the
/// concrete reason the platform's org-less repository population
/// exists at all (`org_id` stays optional server-side today; strict
/// mode, a later task, is the real §1 fix -- this only stops the
/// *practical* source of new ones by making the UI itself require an
/// org, same reasoning `forkRepo`'s own doc already gives for forking).
export async function createRepo(path: string, orgId: string): Promise<RepoSummary> {
  const res = await apiMutate("/repos", "POST", { path, org_id: orgId });
  await expectOk(res, "POST /repos");
  return (await res.json()) as RepoSummary;
}

/// NF-33/UI-19: `POST /repos/import` -- "import via mirror-then-detach."
/// `org_id` is required, unlike plain `createRepo`'s own optional one: a
/// mirror can't be configured on an org-less repository, so an import
/// that could never get a working mirror is a contradiction in terms
/// (`repos::ImportRepoRequest`'s own doc). `mirror_id` in the response
/// is what `ImportWizard` needs to point the caller at the real
/// `RepoMirrorsPage` "detach" action afterward.
export interface ImportedRepo extends RepoSummary {
  mirror_id: string;
  updated_refs: number;
}

export async function importRepo(path: string, orgId: string, remoteUrl: string): Promise<ImportedRepo> {
  const res = await apiMutate("/repos/import", "POST", { path, org_id: orgId, remote_url: remoteUrl });
  await expectOk(res, "POST /repos/import");
  return (await res.json()) as ImportedRepo;
}

/// A 404 from `getTree`/`getBlob` -- carries the backend's own real
/// reason text (`browse.rs` returns different bodies for "this repo has
/// no commits yet" vs. "this specific path doesn't exist," and a UI
/// showing the same generic message for both is exactly what left a
/// genuinely-empty repo looking like a broken one instead of an empty
/// one -- a real bug found via a real user report, not a hypothetical).
export interface NotFound {
  reason: string;
}

/// Shared by every page checking a `T | NotFound` result (`RepoBrowsePage`,
/// `CommitHistoryPage`) -- was duplicated per-page at first; promoted
/// here once a second page needed the identical guard.
export function isNotFound<T>(result: T | NotFound): result is NotFound {
  return typeof result === "object" && result !== null && "reason" in result;
}

/// `path` is a tree-relative path with no leading slash (`""` for the
/// repo root) -- matches `browse.rs::RefPathQuery`'s own convention.
/// `ref` empty/omitted means the repository's own default branch, same
/// contract as the backend route itself. Returns a `NotFound` (with the
/// backend's own real reason text) on a 404 -- same "absence is a normal
/// case" contract the backend route itself documents, not an error a
/// caller should have to catch.
export async function getTree(repoId: string, path: string, ref?: string): Promise<TreeEntry[] | NotFound> {
  const qs = new URLSearchParams();
  if (path) qs.set("path", path);
  if (ref) qs.set("ref", ref);
  const res = await apiFetch(`/repos/${repoId}/tree?${qs.toString()}`);
  if (res.status === 404) return { reason: (await res.text().catch(() => "")) || "path not found" };
  await expectOk(res, "GET tree");
  return (await res.json()) as TreeEntry[];
}

/// A `NotFound` (with the backend's own real reason text) on a 404, same
/// reasoning as `getTree`.
export async function getBlob(repoId: string, path: string, ref?: string): Promise<BlobContent | NotFound> {
  const qs = new URLSearchParams({ path });
  if (ref) qs.set("ref", ref);
  const res = await apiFetch(`/repos/${repoId}/blob?${qs.toString()}`);
  if (res.status === 404) return { reason: (await res.text().catch(() => "")) || "path not found" };
  await expectOk(res, "GET blob");
  return (await res.json()) as BlobContent;
}

/// UI-20's `GET /repos/{id}/blob/raw` -- the byte-exact counterpart to
/// `getBlob`, for the preview registry (`previewRegistry.tsx`) and the
/// plain "download this file" link. Returns a real `Blob` with the
/// backend's own extension-derived `type`, not JSON -- `<img>`/`<iframe>`
/// and `mammoth`/`exceljs` all want an `ArrayBuffer`/`Blob`, not text.
export async function getBlobRaw(repoId: string, path: string, ref?: string): Promise<Blob | NotFound> {
  const qs = new URLSearchParams({ path });
  if (ref) qs.set("ref", ref);
  const res = await apiFetch(`/repos/${repoId}/blob/raw?${qs.toString()}`);
  if (res.status === 404) return { reason: (await res.text().catch(() => "")) || "path not found" };
  await expectOk(res, "GET blob/raw");
  return await res.blob();
}

/// UI-2a's `GET /repos/{id}/commits` -- a page of history, newest-first.
/// `cursor`, when supplied, resumes from the previous page's own
/// `next_cursor`. `ref` empty/omitted means the default branch.
/// Returns a `NotFound` (with the backend's own real reason text) on a
/// 404 -- same "absence is a normal case, don't throw a scary error for
/// it" contract `getTree`/`getBlob` already use, and a real gap found
/// by a real user report against a genuinely empty repo: this function
/// used to throw unconditionally on any non-2xx status, so `CommitHistoryPage`
/// had no way to show anything but its generic "Something went wrong"
/// alert for "this repository has no commits yet" -- a real, calm,
/// expected state, not an error.
export async function getCommits(repoId: string, opts: { ref?: string; cursor?: string; limit?: number }): Promise<CommitLogPage | NotFound> {
  const qs = new URLSearchParams();
  if (opts.ref) qs.set("ref", opts.ref);
  if (opts.cursor) qs.set("cursor", opts.cursor);
  if (opts.limit) qs.set("limit", String(opts.limit));
  const res = await apiFetch(`/repos/${repoId}/commits?${qs.toString()}`);
  if (res.status === 404) return { reason: (await res.text().catch(() => "")) || "not found" };
  await expectOk(res, "GET commits");
  return (await res.json()) as CommitLogPage;
}

/// UI-2a's `GET /repos/{id}/refs` -- every branch and tag, for a ref
/// switcher.
export async function getRefs(repoId: string): Promise<RefInfo[]> {
  const res = await apiFetch(`/repos/${repoId}/refs`);
  await expectOk(res, "GET refs");
  return (await res.json()) as RefInfo[];
}

export interface RefLabel {
  name: string;
  is_default: boolean;
  is_tag: boolean;
}

export interface CommitGraphNode extends CommitInfo {
  refs: RefLabel[];
}

export interface CommitGraphPage {
  commits: CommitGraphNode[];
  truncated: boolean;
}

/// Backlog item 10 (tasks/impove_05_09.md)'s `GET /repos/{id}/commit-graph`
/// -- every branch/tag tip merged into one newest-first walk, each commit
/// carrying the refs that point directly at it. No cursor (see the
/// backend's own doc on `GitBackend::commit_graph_page`) -- a caller
/// wanting more history just passes a bigger `limit`.
export async function getCommitGraph(repoId: string, limit?: number): Promise<CommitGraphPage> {
  const qs = limit ? `?limit=${limit}` : "";
  const res = await apiFetch(`/repos/${repoId}/commit-graph${qs}`);
  await expectOk(res, "GET commit graph");
  return (await res.json()) as CommitGraphPage;
}

/// UI-15/NF-16: one branch, with real ahead/behind counts against the
/// repository's real current default (`0`/`0` for the default itself).
export interface BranchInfo {
  name: string;
  target: string;
  is_default: boolean;
  ahead: number;
  behind: number;
}

/// `GET /repos/{id}/branches` -- every branch (never tags, unlike the
/// more general `getRefs`), each with real ahead/behind.
export async function listBranches(repoId: string): Promise<BranchInfo[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/branches`), "GET branches");
  return (await res.json()) as BranchInfo[];
}

/// `POST /repos/{id}/branches` -- `from` is a ref name or a raw commit
/// sha to branch from. Routes through the same branch-protection
/// rejection matrix a real `git push` does (`NF-14`), so this can 403
/// on a fully-locked pattern.
export async function createBranch(repoId: string, name: string, from: string): Promise<BranchInfo> {
  const res = await apiMutate(`/repos/${repoId}/branches`, "POST", { name, from });
  await expectOk(res, "POST branch");
  return (await res.json()) as BranchInfo;
}

/// `DELETE /repos/{id}/branches/{name}` -- same branch-protection matrix
/// as `createBranch`; deleting a force-push-protected branch 403s the
/// same way a real `git push --delete` would.
export async function deleteBranch(repoId: string, name: string): Promise<void> {
  await expectOk(await apiMutate(`/repos/${repoId}/branches/${encodeURIComponent(name)}`, "DELETE"), "DELETE branch");
}

/// `PATCH /repos/{id}` with `default_branch` -- moves the repository's
/// real default branch (`GitBackend::set_head`). The target must already
/// exist; the route 400s otherwise rather than silently accepting an
/// unborn HEAD.
export async function setDefaultBranch(repoId: string, branch: string): Promise<void> {
  await expectOk(await apiMutate(`/repos/${repoId}`, "PATCH", { default_branch: branch }), "PATCH default_branch");
}

/// `POST /repos/{id}/tags` -- same `from` contract as `createBranch`,
/// just against `refs/tags/*`.
export interface TagInfo {
  name: string;
  target: string;
}

export async function createTag(repoId: string, name: string, from: string): Promise<TagInfo> {
  const res = await apiMutate(`/repos/${repoId}/tags`, "POST", { name, from });
  await expectOk(res, "POST tag");
  return (await res.json()) as TagInfo;
}

/// Backlog item 8: releases, tags, and artifact attachment.
export interface ReleaseInfo {
  id: string;
  repo_id: string;
  tag_name: string;
  target_commit: string;
  title: string;
  body: string;
  draft: boolean;
  prerelease: boolean;
  author_subject: string;
  created_at: string;
}

export interface ReleaseAssetInfo {
  id: string;
  name: string;
  content_type?: string;
  size_bytes: number;
  uploaded: boolean;
  author_subject: string;
  created_at: string;
}

/// `GET /repos/{id}/releases/{releaseId}`'s own real response shape --
/// the flat `ReleaseInfo` plus its assets (never included in the list
/// response, matching `apps/server::releases`'s own "no N+1 on the list
/// endpoint" discipline).
export interface ReleaseDetail extends ReleaseInfo {
  assets: ReleaseAssetInfo[];
}

/// `GET /repos/{id}/releases` -- newest first, no nested assets.
export async function listReleases(repoId: string): Promise<ReleaseInfo[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/releases`), "GET releases");
  return (await res.json()) as ReleaseInfo[];
}

export async function getRelease(repoId: string, releaseId: string): Promise<ReleaseDetail> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/releases/${releaseId}`), "GET release");
  return (await res.json()) as ReleaseDetail;
}

/// `target` is a ref name or raw commit sha to cut the tag from; ignored
/// if `tagName` already names a real tag (that tag's own current target
/// is reused instead, mirroring GitHub's own real behavior).
export async function createRelease(
  repoId: string,
  opts: { tagName: string; target?: string; title: string; body?: string; draft?: boolean; prerelease?: boolean },
): Promise<ReleaseInfo> {
  const res = await apiMutate(`/repos/${repoId}/releases`, "POST", {
    tag_name: opts.tagName,
    target: opts.target ?? "",
    title: opts.title,
    body: opts.body ?? "",
    draft: opts.draft ?? false,
    prerelease: opts.prerelease ?? false,
  });
  await expectOk(res, "POST release");
  return (await res.json()) as ReleaseInfo;
}

export async function updateRelease(
  repoId: string,
  releaseId: string,
  fields: { title?: string; body?: string; draft?: boolean; prerelease?: boolean },
): Promise<ReleaseInfo> {
  const res = await apiMutate(`/repos/${repoId}/releases/${releaseId}`, "PATCH", fields);
  await expectOk(res, "PATCH release");
  return (await res.json()) as ReleaseInfo;
}

export async function deleteRelease(repoId: string, releaseId: string): Promise<void> {
  await expectOk(await apiMutate(`/repos/${repoId}/releases/${releaseId}`, "DELETE"), "DELETE release");
}

/// `POST .../assets` hands back a presigned PUT URL alongside the new
/// (`uploaded: false`) asset row -- the caller (this function's own
/// caller) uploads the real bytes directly to it, then calls
/// `verifyReleaseAsset`. Works identically for a CI/CD job's PAT as for
/// a human session -- no separate mechanism for either.
export interface CreateAssetResult extends ReleaseAssetInfo {
  upload_url: string;
  expires_in: number;
}

export async function createReleaseAsset(
  repoId: string,
  releaseId: string,
  name: string,
  sizeBytes: number,
  contentType?: string,
): Promise<CreateAssetResult> {
  const res = await apiMutate(`/repos/${repoId}/releases/${releaseId}/assets`, "POST", { name, size_bytes: sizeBytes, content_type: contentType });
  await expectOk(res, "POST release asset");
  return (await res.json()) as CreateAssetResult;
}

/// Uploads real bytes directly to the object store via the presigned PUT
/// URL `createReleaseAsset` returned -- a plain PUT with no
/// platform-issued auth header, matching what a presigned URL's own
/// query-string signature already grants.
export async function uploadToPresignedUrl(url: string, file: File | Blob): Promise<void> {
  const res = await fetch(url, { method: "PUT", body: file });
  if (!res.ok) throw new Error(`upload to presigned URL -> HTTP ${res.status}`);
}

export type VerifyAssetResult =
  | ({ status: "verified" } & ReleaseAssetInfo)
  | { status: "size_mismatch"; expected: number; actual: number }
  | { status: "not_found" };

export async function verifyReleaseAsset(repoId: string, releaseId: string, assetId: string): Promise<VerifyAssetResult> {
  const res = await apiMutate(`/repos/${repoId}/releases/${releaseId}/assets/${assetId}/verify`, "POST", {});
  await expectOk(res, "POST verify release asset");
  return (await res.json()) as VerifyAssetResult;
}

export async function deleteReleaseAsset(repoId: string, releaseId: string, assetId: string): Promise<void> {
  await expectOk(await apiMutate(`/repos/${repoId}/releases/${releaseId}/assets/${assetId}`, "DELETE"), "DELETE release asset");
}

/// `GET .../download` -- a real redirect to a presigned GET; `apiFetch`'s
/// `fetch` follows it transparently, and (per the Fetch standard) drops
/// the platform's own `Authorization` header once the redirect target is
/// cross-origin, exactly what a presigned URL's own query-string
/// signature needs. Mirrors `getBlobRaw`'s own "byte-exact raw content as
/// a real Blob" shape.
export async function getReleaseAssetRaw(repoId: string, releaseId: string, assetId: string): Promise<Blob> {
  const res = await apiFetch(`/repos/${repoId}/releases/${releaseId}/assets/${assetId}/download`);
  await expectOk(res, "GET release asset download");
  return await res.blob();
}

/// Backlog item 9: a flat, repo-scoped agent task queue. The human/UI-facing
/// mirror of crates/agentgw's own list_open_tasks/claim_task/release_task/
/// complete_task/create_task MCP tools -- same backing store either way.
export interface AgentTaskInfo {
  id: string;
  /// Monotonic CAS token for human task-control commands (recovery, 3.1): the recovery request
  /// names it and a stale revision is refused instead of applied.
  revision: number;
  attempt_generation: number;
  repo_id: string;
  title: string;
  description: string;
  /// `blocked` (agent-task-orchestration task 1.1, REQ-AEP-004): at
  /// least one dependency's blocking task is not done yet. Claimability
  /// is decided server-side by the dependency check itself, not by this
  /// field -- it exists so the UI can show why a task waits.
  status: "open" | "in_progress" | "done" | "cancelled" | "blocked";
  priority: "low" | "normal" | "high" | "urgent";
  claimed_by?: string;
  claimed_at?: string;
  completed_at?: string;
  author_subject: string;
  created_at: string;
  updated_at: string;
  /// Backlog item 10: set when this task is a reviewer follow-up tied to
  /// one specific merge request, not just an ordinary queue entry.
  merge_request_id?: string;
  /// task-webhooks (REQ-TWH-004): present only when this task was
  /// adopted from an OpenSpec change -- the same identifying
  /// information `RepoSpecPage.tsx` already shows from the spec side,
  /// resolved server-side.
  openspec?: AgentTaskOpenSpecLinkage;
  /// agent-task-orchestration task 2.1: free-text labels a harness
  /// interprets on its own. Always present, `[]` when untagged.
  skill_tags: string[];
  /// Why a `blocked` task waits (REQ-ACI-017). `decomposition`: a coding
  /// chain stopped because the task is too large for one attempt; only a
  /// person returns it to the queue (`reopenTask`) or cancels it.
  blocked_reason?: "dependencies" | "clarification" | "decomposition";
  /// REQ-ACI-029: present only while the task's chain waits for its model provider's limit. Absent -- not zero --
  /// for a task that does not wait.
  model_limit_wait?: ModelLimitWait;
  /// scheduled-task-start REQ-STS-001: the task is not started before this instant.
  start_not_before?: string;
  /// REQ-STS-005: why an open task is not running yet -- `scheduled` (its start time is ahead) or `queued` (its time has come
  /// and the profile's queue, a limit or a pause holds it). Absent when it waits for nothing.
  dispatch_wait?: DispatchWait;
}

export interface DispatchWait {
  kind: "scheduled" | "queued";
  /// `no_profile_for_stack: <tag>` (REQ-ARI-004): the organization has no image of the task's stack.
  reason: "start_time" | "profile_slot" | "deployment_paused" | "execution_paused" | "token_budget" | `no_profile_for_stack: ${string}`;
  until?: string;
}

/// What a waiting task shows: where it waits, why the time is what it is, and how much of the allowed wait is spent.
export interface ModelLimitWait {
  /// Catalog slug of the deployment; absent when the catalog no longer has it.
  deployment: string | null;
  deployment_id: string | null;
  /// `provider_header`, `provider_body`, `deployment_budget` or `unknown` (the failure named no reset time).
  limit_source: string;
  /// When the next attempt starts.
  resumes_at: string;
  waited_seconds: number;
  limit_seconds: number;
}

export interface AgentTaskOpenSpecLinkage {
  change_slug: string;
  section?: string;
  number?: string;
}

export async function listTasks(repoId: string, status?: AgentTaskInfo["status"], mergeRequestId?: string): Promise<AgentTaskInfo[]> {
  const params = new URLSearchParams();
  if (status) params.set("status", status);
  if (mergeRequestId) params.set("merge_request_id", mergeRequestId);
  const qs = params.toString() ? `?${params.toString()}` : "";
  const res = await expectOk(await apiFetch(`/repos/${repoId}/tasks${qs}`), "GET tasks");
  return (await res.json()) as AgentTaskInfo[];
}

/// One bounded page of a repository's task queue, searched and filtered in the database. `total` and the
/// per-kind counts arrive as headers, so the browser never downloads a queue it will not show.
export interface AgentTaskPageInfo {
  tasks: AgentTaskInfo[];
  total: number;
  kindCounts: Record<"explore" | "propose" | "review" | "spec" | "other", number>;
}

export async function listTasksPage(
  repoId: string,
  options: { status?: AgentTaskInfo["status"]; q?: string; kind?: string; limit?: number; offset?: number } = {},
): Promise<AgentTaskPageInfo> {
  const params = new URLSearchParams();
  if (options.status) params.set("status", options.status);
  if (options.q) params.set("q", options.q);
  if (options.kind) params.set("kind", options.kind);
  params.set("limit", String(options.limit ?? 50));
  params.set("offset", String(options.offset ?? 0));
  const res = await expectOk(await apiFetch(`/repos/${repoId}/tasks?${params.toString()}`), "GET tasks page");
  const tasks = (await res.json()) as AgentTaskInfo[];
  const headerTotal = Number(res.headers.get("x-total-count") ?? Number.NaN);
  const kindCounts = { explore: 0, propose: 0, review: 0, spec: 0, other: 0 };
  try {
    const parsed = JSON.parse(res.headers.get("x-task-kind-counts") ?? "{}") as Record<string, unknown>;
    for (const kind of Object.keys(kindCounts) as Array<keyof typeof kindCounts>) {
      const value = parsed[kind];
      if (typeof value === "number" && Number.isFinite(value)) kindCounts[kind] = value;
    }
  } catch {
    // A missing or malformed header only costs the filter's counts; the page itself is intact.
  }
  return { tasks, total: Number.isFinite(headerTotal) ? headerTotal : tasks.length, kindCounts };
}

/// Backlog item 10: every task linked to one merge request, any status --
/// backs the MR detail page's own Tasks tab.
export const listTasksForMergeRequest = (repoId: string, mergeRequestId: string, status?: AgentTaskInfo["status"]) =>
  listTasks(repoId, status, mergeRequestId);

/// One task by id: what is happening to a request an agent was asked for.
export async function getTask(repoId: string, taskId: string): Promise<AgentTaskInfo> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/tasks/${taskId}`), "GET task");
  return (await res.json()) as AgentTaskInfo;
}

export async function createTask(
  repoId: string,
  title: string,
  description: string,
  priority: AgentTaskInfo["priority"],
  mergeRequestId?: string,
  // agent-task-orchestration task 2.1: omitted (not `[]`) leaves the
  // server's own `#[serde(default)]` empty array untouched -- no UI
  // surface authors tags yet (out of task 2.1's own DoD, which is
  // about the tag reaching a webhook receiver, not a creation form),
  // but the API accepts them for a caller that has them in hand.
  skillTags?: string[],
  // scheduled-task-start: an instant (ISO 8601); omitted means no start time.
  startNotBefore?: string,
): Promise<AgentTaskInfo> {
  const res = await apiMutate(`/repos/${repoId}/tasks`, "POST", { title, description, priority, merge_request_id: mergeRequestId, skill_tags: skillTags, start_not_before: startNotBefore });
  await expectOk(res, "POST task");
  return (await res.json()) as AgentTaskInfo;
}

export async function updateTask(
  repoId: string,
  taskId: string,
  // `startNotBefore`: an instant sets the time, `null` clears it ("start now"), absent leaves it alone.
  fields: { title?: string; description?: string; priority?: AgentTaskInfo["priority"]; skillTags?: string[]; startNotBefore?: string | null },
): Promise<AgentTaskInfo> {
  const res = await apiMutate(`/repos/${repoId}/tasks/${taskId}`, "PATCH", {
    title: fields.title,
    description: fields.description,
    priority: fields.priority,
    skill_tags: fields.skillTags,
    ...(fields.startNotBefore !== undefined ? { start_not_before: fields.startNotBefore } : {}),
  });
  await expectOk(res, "PATCH task");
  return (await res.json()) as AgentTaskInfo;
}

export async function deleteTask(repoId: string, taskId: string): Promise<void> {
  await expectOk(await apiMutate(`/repos/${repoId}/tasks/${taskId}`, "DELETE"), "DELETE task");
}

async function taskAction(repoId: string, taskId: string, action: "claim" | "release" | "complete" | "cancel" | "reopen"): Promise<AgentTaskInfo> {
  const res = await apiMutate(`/repos/${repoId}/tasks/${taskId}/${action}`, "POST", {});
  await expectOk(res, `POST task ${action}`);
  return (await res.json()) as AgentTaskInfo;
}

/// One attempt of a task's chain (agent-coding-iteration REQ-ACI-005): how it ran and
/// ended, and the platform's typed failure class with its evidence.
export interface TaskAttempt {
  id: string;
  parent_run_id: string | null;
  status: string;
  outcome: string | null;
  summary: string | null;
  profile_id: string | null;
  profile_version: number | null;
  model_id: string | null;
  created_at: string;
  finished_at: string | null;
  failure: { class: string; data: unknown } | null;
  /// REQ-ACI-029: this attempt continues one stopped by its provider's limit, not a retry after its own failure.
  after_model_limit_wait: boolean;
  /// What the next attempt was told about this one, in the worker's own wording.
  lesson: string | null;
  /// The milestones the worker recorded for this attempt, in order (task 5.1): stages, plan, skill variant, advisor.
  events: TaskAttemptEvent[];
}

export interface TaskAttemptEvent {
  seq: number;
  event: string;
  data: Record<string, unknown>;
  recorded_at: string;
}

/// The task's attempt chains in `parent_run_id` order; a chain started after a person
/// reopened the task is a separate chain.
export async function listTaskAttempts(repoId: string, taskId: string): Promise<TaskAttempt[][]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/tasks/${taskId}/attempts`), "GET task attempts");
  return ((await res.json()) as { chains: TaskAttempt[][] }).chains;
}

/// managed-agent-operability 2.2 (REQ-MAR-001): the task's whole current diagnostic picture in one
/// answer -- the same projection the REST route and the get_task_diagnostics MCP tool serve, so
/// what the browser shows cannot drift from what the API answers.
export interface TaskDiagnostics {
  task_id: string;
  task_status: string;
  chain: {
    state: string;
    last_error: string | null;
    attempt: number;
    profile_id: string | null;
    profile_version: number | null;
    escalation_level: number | null;
    retry_at: string | null;
  } | null;
  facts: Array<{
    seq: number;
    run_id: string | null;
    observed_at: string;
    operation_key: string;
    code: string;
    stage: string;
    retryable: boolean;
    next_action: string;
    last_progress_at: string | null;
    retry_at: string | null;
  }>;
  runs: Array<{
    id: string;
    status: string;
    harness: string;
    manual: boolean;
    created_at: string;
    finished_at: string | null;
  }>;
  /// managed-agent-operability 3.2 (REQ-MAR-002): the task's newest human recovery request,
  /// absent when none was ever made. Its state is the ledger's own word -- the UI shows it, it
  /// never invents one.
  recovery?: {
    id: string;
    run_id: string;
    status: "requested" | "stopping" | "unknown" | "confirmed" | string;
    reason: string;
    requester: string;
    requested_at: string;
  } | null;
}

/// managed-agent-operability 3.2 (REQ-MAR-002): a person asks to stop the chain and start a new
/// generation. The CAS revision names the task state the person saw; the idempotency key makes a
/// repeated click the same request. Only a person may: an agent token is refused by the server.
export interface RecoveryWork {
  id: string;
  repo_id: string;
  task_id: string;
  run_id: string;
  operation_key: string;
  expected_revision: number;
  attempt_generation: number;
  idempotency_key: string;
  requester: string;
  reason: string;
  status: string;
}

export async function requestRecovery(repoId: string, taskId: string, body: { expected_revision: number; run_id: string; idempotency_key: string; reason: string }): Promise<RecoveryWork> {
  return (await expectOk(await apiMutate(`/repos/${repoId}/tasks/${taskId}/recoveries`, "POST", body), "POST task recovery")).json() as Promise<RecoveryWork>;
}

export async function getTaskDiagnostics(repoId: string, taskId: string): Promise<TaskDiagnostics> {
  return (await expectOk(await apiFetch(`/repos/${repoId}/tasks/${taskId}/diagnostics`), "GET task diagnostics")).json() as Promise<TaskDiagnostics>;
}

export const claimTask = (repoId: string, taskId: string) => taskAction(repoId, taskId, "claim");
export const releaseTask = (repoId: string, taskId: string) => taskAction(repoId, taskId, "release");
export const completeTask = (repoId: string, taskId: string) => taskAction(repoId, taskId, "complete");
export const cancelTask = (repoId: string, taskId: string) => taskAction(repoId, taskId, "cancel");
/// REQ-ACI-017: a person returns a task stopped for decomposition or clarification to the queue; agent tokens are refused.
export const reopenTask = (repoId: string, taskId: string) => taskAction(repoId, taskId, "reopen");

/// SDEL L4 (REQ-SDEL-005): durable task-level execution release, separate from `releaseTask` (which frees a claim).
export async function releaseTaskExecution(repoId: string, taskId: string, reason?: string): Promise<AgentTaskInfo> {
  const res = await apiMutate(`/repos/${repoId}/tasks/${taskId}/execution-release`, "POST", { reason });
  await expectOk(res, "POST task execution release");
  return (await res.json()) as AgentTaskInfo;
}

/// SDEL L4 (REQ-SDEL-004): a task-specific execution hold that a change release does not clear.
export async function holdTaskExecution(repoId: string, taskId: string, reason?: string): Promise<AgentTaskInfo> {
  const res = await apiMutate(`/repos/${repoId}/tasks/${taskId}/execution-hold`, "POST", { reason });
  await expectOk(res, "POST task execution hold");
  return (await res.json()) as AgentTaskInfo;
}

/// SDEL L4 (REQ-SDEL-005): release every held task of a change; person-only.
export async function releaseChangeExecution(repoId: string, changeId: string, reason?: string): Promise<{ repository_change_id: string; released_tasks: number }> {
  const res = await apiMutate(`/repos/${repoId}/repository-changes/${changeId}/execution-release`, "POST", { reason });
  return (await expectOk(res, "POST change execution release")).json() as Promise<{ repository_change_id: string; released_tasks: number }>;
}

/// SDEL L4 (REQ-SDEL-004): re-hold a whole change; person-only.
export async function holdChangeExecution(repoId: string, changeId: string, reason?: string): Promise<{ repository_change_id: string; held_tasks: number }> {
  const res = await apiMutate(`/repos/${repoId}/repository-changes/${changeId}/execution-hold`, "POST", { reason });
  return (await expectOk(res, "POST change execution hold")).json() as Promise<{ repository_change_id: string; held_tasks: number }>;
}

/// REQ-ACI-029: "continue now" for a task whose chain waits for a model limit -- its waiting retries become due at once and
/// the pause of their deployment is lifted. A person only: an agent token gets 403. No attempt is spent.
///
/// `409` is not a failure here: it says the task does not wait (any more) -- the wait ended by itself between the page's last
/// read and the click -- so the result is "nothing resumed" and the caller refreshes.
export async function resumeWait(repoId: string, taskId: string): Promise<{ retries_resumed: number; pauses_lifted: number }> {
  const res = await apiMutate(`/repos/${repoId}/tasks/${taskId}/resume-wait`, "POST", {});
  if (res.status === 409) return { retries_resumed: 0, pauses_lifted: 0 };
  await expectOk(res, "POST task resume-wait");
  return (await res.json()) as { retries_resumed: number; pauses_lifted: number };
}

/// agent-task-orchestration task 1.3 (REQ-AEP-004): a blocker or
/// dependent task -- deliberately narrower than `AgentTaskInfo`, just
/// enough to identify and show why a task waits. A blocker in a
/// repository this caller cannot read is simply absent from the list
/// the server returns (never a redacted placeholder), so an empty
/// `blockers` array for a `blocked` task is a real, visible gap worth
/// saying so in the UI rather than treating as "no blockers".
export interface DependencyTaskInfo {
  id: string;
  repo_id: string;
  title: string;
  status: AgentTaskInfo["status"];
}

/// `GET /repos/{id}/tasks/{task_id}/dependencies` -- what must finish
/// before this task can start.
export async function listTaskBlockers(repoId: string, taskId: string): Promise<DependencyTaskInfo[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/tasks/${taskId}/dependencies`), "GET task blockers");
  return (await res.json()) as DependencyTaskInfo[];
}

/// `GET /repos/{id}/tasks/{task_id}/blocked` -- the reverse direction:
/// what this task is holding up.
export async function listTaskBlocked(repoId: string, taskId: string): Promise<DependencyTaskInfo[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/tasks/${taskId}/blocked`), "GET tasks blocked by this one");
  return (await res.json()) as DependencyTaskInfo[];
}

/// `POST /repos/{id}/tasks/{task_id}/dependencies` -- `blockingTaskId`
/// may live in a different repository (REQ-AEP-004 is cross-repository
/// by design); the server checks write access on its repo independently.
export async function addTaskDependency(repoId: string, taskId: string, blockingTaskId: string): Promise<AgentTaskInfo> {
  const res = await apiMutate(`/repos/${repoId}/tasks/${taskId}/dependencies`, "POST", { blocking_task_id: blockingTaskId });
  await expectOk(res, "POST task dependency");
  return (await res.json()) as AgentTaskInfo;
}

/// `DELETE /repos/{id}/tasks/{task_id}/dependencies/{blocking_task_id}`
/// -- if this was the last unfinished blocker, the task unblocks in the
/// same call (design.md's own named escape hatch for a `cancelled`
/// blocker, which never unblocks its dependents on its own).
export async function removeTaskDependency(repoId: string, taskId: string, blockingTaskId: string): Promise<AgentTaskInfo> {
  const res = await apiMutate(`/repos/${repoId}/tasks/${taskId}/dependencies/${blockingTaskId}`, "DELETE");
  await expectOk(res, "DELETE task dependency");
  return (await res.json()) as AgentTaskInfo;
}

/// UI-2a's `GET /repos/{id}/blame` -- one entry per line of `path` as it
/// exists at `ref`. `null` on a 404, same "absence is a normal case"
/// contract as `getTree`/`getBlob`.
export async function getBlame(repoId: string, path: string, ref?: string): Promise<BlameLine[] | null> {
  const qs = new URLSearchParams({ path });
  if (ref) qs.set("ref", ref);
  const res = await apiFetch(`/repos/${repoId}/blame?${qs.toString()}`);
  if (res.status === 404) return null;
  await expectOk(res, "GET blame");
  return (await res.json()) as BlameLine[];
}

/// UI-3a's `GET /orgs` -- every root org the caller may read by default.
/// NF-8 (`tasks/new_features_plan.md`): `opts.action` filters by a
/// different `Action` than the default `read` (e.g. `"admin"` for a
/// repo-creation org picker, since `POST /repos` requires `admin` on
/// the chosen org), and `opts.flat` returns every org at any depth, not
/// only roots -- a caller who is `admin` on a sub-org, never a root,
/// would otherwise never see it. The org tree's own entry point either
/// way; a UI expands one root via `getOrgDescendants` when not using
/// `flat`.
export async function listOrgs(opts?: { action?: "read" | "write" | "admin" | "grant"; flat?: boolean }): Promise<OrgSummary[]> {
  const qs = new URLSearchParams();
  if (opts?.action) qs.set("action", opts.action);
  if (opts?.flat) qs.set("flat", "true");
  const suffix = qs.toString();
  const res = await expectOk(await apiFetch(`/orgs${suffix ? `?${suffix}` : ""}`), "GET /orgs");
  return (await res.json()) as OrgSummary[];
}

/// `GET /orgs/{id}/descendants` -- every node strictly below `orgId`, at
/// any depth, root-first -- a full subtree in one call, not one call per
/// tree level.
export async function getOrgDescendants(orgId: string): Promise<OrgSummary[]> {
  const res = await expectOk(await apiFetch(`/orgs/${orgId}/descendants`), "GET org descendants");
  return (await res.json()) as OrgSummary[];
}

export async function getOrgAncestors(orgId: string): Promise<OrgSummary[]> {
  const res = await expectOk(await apiFetch(`/orgs/${orgId}/ancestors`), "GET org ancestors");
  return (await res.json()) as OrgSummary[];
}

/// `POST /orgs` -- `parentId` omitted creates a root org (open to any
/// authenticated caller, auto-granted Owner); otherwise requires `admin`
/// on `parentId`, enforced server-side.
export async function createOrg(name: string, slug: string, parentId?: string): Promise<OrgSummary> {
  const res = await apiMutate("/orgs", "POST", { name, slug, parent_id: parentId });
  await expectOk(res, "POST /orgs");
  return (await res.json()) as OrgSummary;
}

/// `PATCH /orgs/{id}` -- backlog item 5: `name` and `slug` are two real,
/// independent fields (`name` is the org's display name; `slug` is its
/// path segment) -- this used to accept only `slug` and call that a
/// "rename," which meant the UI's rename dialog could never actually
/// change what the user means by "rename." Either field may be sent
/// alone or together; `undefined` leaves that field untouched.
export async function renameOrg(orgId: string, updates: { name?: string; slug?: string }): Promise<OrgSummary> {
  const body: Record<string, unknown> = {};
  if (updates.name !== undefined) body.name = updates.name;
  if (updates.slug !== undefined) body.slug = updates.slug;
  const res = await apiMutate(`/orgs/${orgId}`, "PATCH", body);
  await expectOk(res, "PATCH org");
  return (await res.json()) as OrgSummary;
}

/// `DELETE /orgs/{id}` -- backlog item 3. Refused (409) server-side with
/// a child org, a repository still pointing at it, or if the node is a
/// synthetic per-repo node -- see `orgs.rs`'s own doc for exactly which
/// condition maps to which message. `expectOk` surfaces that message
/// (via its own `HTTP {status}: {text}` shape) to the caller unchanged.
export async function deleteOrg(orgId: string): Promise<void> {
  const res = await apiMutate(`/orgs/${orgId}`, "DELETE");
  await expectOk(res, "DELETE org");
}

/// `PATCH /orgs/{id}` -- the "Project" fields half ("Наброски" idea #1,
/// typed per Phase 9 D1), same route `renameOrg` above uses for its own
/// field, applied independently server-side. `architectureDoc: ""`
/// clears it back to null; `undefined` leaves whatever is already
/// stored untouched.
export async function updateOrgProjectFields(orgId: string, kind: OrgKind, architectureDoc?: string): Promise<OrgSummary> {
  const body: Record<string, unknown> = { kind };
  if (architectureDoc !== undefined) body.architecture_doc = architectureDoc;
  const res = await apiMutate(`/orgs/${orgId}`, "PATCH", body);
  await expectOk(res, "PATCH org");
  return (await res.json()) as OrgSummary;
}

/// `POST /orgs/{id}/move` -- re-parents an org. Moving to the root is not
/// supported by the backend (see `orgs.rs`'s own doc) -- `newParentId` is
/// required here, not optional.
export async function moveOrg(orgId: string, newParentId: string): Promise<OrgSummary> {
  const res = await apiMutate(`/orgs/${orgId}/move`, "POST", { parent_id: newParentId });
  await expectOk(res, "POST org move");
  return (await res.json()) as OrgSummary;
}

/// `GET /orgs/{id}` -- a single org's own detail, for `OrgDetailPage`'s
/// header (name/slug/path) -- the tree view only ever has a summary in
/// hand, never the org this specific page was navigated to standalone
/// (e.g. a bookmark/direct link).
export async function getOrg(orgId: string): Promise<OrgSummary> {
  const res = await expectOk(await apiFetch(`/orgs/${orgId}`), "GET org");
  return (await res.json()) as OrgSummary;
}

/// `GET /orgs/{id}/role-bindings` -- requires `admin` on the org,
/// enforced server-side; a 403 here is real, not a bug.
export async function listRoleBindings(orgId: string): Promise<RoleBindingInfo[]> {
  const res = await expectOk(await apiFetch(`/orgs/${orgId}/role-bindings`), "GET role bindings");
  return (await res.json()) as RoleBindingInfo[];
}

/// `POST /orgs/{id}/role-bindings` -- requires `grant` (only `Owner`
/// carries it), enforced server-side. `subject` is a Keycloak `sub` (or
/// PAT-resolved identity), not a display name -- see `role_bindings.rs`'s
/// own doc for why.
export async function createRoleBinding(orgId: string, subject: string, role: string, effect: "allow" | "deny" = "allow"): Promise<RoleBindingInfo> {
  const res = await apiMutate(`/orgs/${orgId}/role-bindings`, "POST", { subject, role, effect });
  await expectOk(res, "POST role binding");
  return (await res.json()) as RoleBindingInfo;
}

/// `DELETE /orgs/{id}/role-bindings/{bindingId}` -- requires `grant`, same
/// as create.
export async function deleteRoleBinding(orgId: string, bindingId: string): Promise<void> {
  const res = await apiMutate(`/orgs/${orgId}/role-bindings/${bindingId}`, "DELETE");
  await expectOk(res, "DELETE role binding");
}

/// `GET /orgs/{id}/system-repositories` (task 9a-1) -- a System's
/// explicit engineering composition, ACL-filtered per row server-side
/// (`system_repositories.rs`'s own D18 doc: a member repo the caller
/// can't `Read` is silently absent, not a 403 for the whole call).
/// `id` must name a `kind = 'SYSTEM'` org node or the server 400s.
export async function listSystemRepositories(orgId: string): Promise<SystemRepositoryInfo[]> {
  const res = await expectOk(await apiFetch(`/orgs/${orgId}/system-repositories`), "GET system repositories");
  return (await res.json()) as SystemRepositoryInfo[];
}

/// `POST /orgs/{id}/system-repositories` -- requires `admin` on the
/// System **and** `admin` on `repoId` itself (D18: membership must not
/// be mintable by someone with no standing on the repository). A `403`
/// here is the caller lacking that repo-level admin, by design, not a
/// bug -- surface it verbatim via `expectOk`'s thrown error. A second
/// `SPEC` repository (D14: at most one) or a repo already a member both
/// come back as a real `409`, same treatment.
export async function addSystemRepository(orgId: string, repoId: string, role: SystemRepositoryRole): Promise<SystemRepositoryInfo> {
  const res = await apiMutate(`/orgs/${orgId}/system-repositories`, "POST", { repo_id: repoId, role });
  await expectOk(res, "POST system repository");
  return (await res.json()) as SystemRepositoryInfo;
}

/// `DELETE /orgs/{id}/system-repositories/{repoId}` -- `admin` on the
/// System alone (removing a repo from a System's composition takes
/// nothing away from whoever actually owns/administers it).
export async function removeSystemRepository(orgId: string, repoId: string): Promise<void> {
  const res = await apiMutate(`/orgs/${orgId}/system-repositories/${repoId}`, "DELETE");
  await expectOk(res, "DELETE system repository");
}

/// `GET /repos/{id}/permissions` (UI-18) -- requires `admin` on the
/// repository, enforced server-side. The resolved "who can reach this
/// repo and why" view -- different from a raw `role-bindings` listing,
/// this walks the whole ancestor chain plus the repo's own node.
export async function listRepoPermissions(repoId: string): Promise<RepoPermissionInfo[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/permissions`), "GET repo permissions");
  return (await res.json()) as RepoPermissionInfo[];
}

/// `GET /me` (backlog item 7) -- the caller's own identity, read from
/// the server-verified token, not decoded client-side (`auth.ts` never
/// decodes the JWT -- the server already verified signature/issuer/
/// expiry, so it's the honest source, and this also makes the check
/// reusable by an agent acting through a grant). `client_id` is what
/// lets the header visibly distinguish a token issued to an agent grant
/// from a human login.
export interface CurrentUser {
  subject: string;
  username?: string;
  display_name: string;
  client_id?: string;
  realm_roles: string[];
}

export async function getCurrentUser(): Promise<CurrentUser> {
  const res = await expectOk(await apiFetch("/me"), "GET /me");
  return (await res.json()) as CurrentUser;
}

/// UI-17: one real Keycloak user (`GET /users`, NF-26). `sub` is the
/// stable join key `createRoleBinding`'s own `subject` param needs --
/// `username`/`email`/`display_name` exist only to make the picker
/// legible to a human, never sent anywhere.
export interface UserInfo {
  sub: string;
  username: string;
  email?: string;
  display_name?: string;
  /** Client-side only: Keycloak does not know this subject, its name is the one its access token was given. */
  known_from_token?: boolean;
}

/// Backlog item 8: `GET /users` grew real server-side paging -- the
/// response is now one page, not a bare array.
export interface UserPage {
  items: UserInfo[];
  has_more: boolean;
}

/// `GET /users` -- any authenticated caller (identity lookup, not a
/// capability grant, `users.rs`'s own doc). `search` is Keycloak's own
/// fuzzy match; omitted lists every user. `limit` defaults to 20
/// server-side, capped at 100 (a request above the cap is a 400); `offset`
/// pages past the first `limit` rows. `has_more` says whether a further
/// page exists.
export async function listUsers(opts?: { search?: string; offset?: number; limit?: number }): Promise<UserPage> {
  const qs = new URLSearchParams();
  if (opts?.search) qs.set("search", opts.search);
  if (opts?.offset !== undefined) qs.set("offset", String(opts.offset));
  if (opts?.limit !== undefined) qs.set("limit", String(opts.limit));
  const suffix = qs.toString();
  const res = await expectOk(await apiFetch(`/users${suffix ? `?${suffix}` : ""}`), "GET users");
  return (await res.json()) as UserPage;
}

/// Backlog item 1 (tasks/impove_05_09.md) follow-up: a subject `GET
/// /users` can never resolve because its own Keycloak account was
/// deleted (found live -- an orphaned PAT's subject 404s against
/// Keycloak's own Admin API directly) still has one real fallback
/// source of a human-readable label: the newest PAT it ever minted own
/// self-chosen name. See `@/lib/userDirectory`'s own `UserDirectoryProvider`
/// for where this actually gets merged in.
export interface PatIdentityInfo {
  subject: string;
  name: string;
}

export async function listPatIdentities(): Promise<PatIdentityInfo[]> {
  const res = await expectOk(await apiFetch("/pat-identities"), "GET pat-identities");
  return (await res.json()) as PatIdentityInfo[];
}

/// `GET /orgs/{id}/task-reference-patterns` (UI-8c) -- requires `admin`
/// on the org, same as role bindings.
export async function listTaskReferencePatterns(orgId: string): Promise<TaskReferencePatternInfo[]> {
  const res = await expectOk(await apiFetch(`/orgs/${orgId}/task-reference-patterns`), "GET task reference patterns");
  return (await res.json()) as TaskReferencePatternInfo[];
}

/// `POST /orgs/{id}/task-reference-patterns` -- requires `admin`.
/// `urlTemplate` omitted (not just empty) when blank, matching the
/// backend's own "empty string normalizes to no template" handling.
export async function createTaskReferencePattern(orgId: string, trackerName: string, pattern: string, urlTemplate: string): Promise<TaskReferencePatternInfo> {
  const res = await apiMutate(`/orgs/${orgId}/task-reference-patterns`, "POST", {
    tracker_name: trackerName,
    pattern,
    ...(urlTemplate.trim() ? { url_template: urlTemplate.trim() } : {}),
  });
  await expectOk(res, "POST task reference pattern");
  return (await res.json()) as TaskReferencePatternInfo;
}

/// `DELETE /orgs/{id}/task-reference-patterns/{patternId}` -- requires
/// `admin`. Patterns aren't editable in place (`task_references.rs`'s
/// own doc) -- change one by deleting and re-creating it.
export async function deleteTaskReferencePattern(orgId: string, patternId: string): Promise<void> {
  const res = await apiMutate(`/orgs/${orgId}/task-reference-patterns/${patternId}`, "DELETE");
  await expectOk(res, "DELETE task reference pattern");
}

/// `GET /repos/{id}/branch-protection` -- requires `admin` on the repo.
/// Returns this repo's own rules *and* any org-level default it inherits
/// (backlog item 6).
export async function listBranchProtectionRules(repoId: string): Promise<BranchProtectionListing> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/branch-protection`), "GET branch protection");
  return (await res.json()) as BranchProtectionListing;
}

/// `POST /repos/{id}/branch-protection` -- requires `admin` on the repo.
export async function createBranchProtectionRule(
  repoId: string,
  opts: {
    pattern: string;
    blockDirectPush?: boolean;
    blockForcePush?: boolean;
    requiredApprovals?: number;
    requiredHumanApprovals?: number;
    allowedPushers?: string[];
    requiredCheckContexts?: string[];
  },
): Promise<BranchProtectionRule> {
  const res = await apiMutate(`/repos/${repoId}/branch-protection`, "POST", {
    pattern: opts.pattern,
    block_direct_push: opts.blockDirectPush ?? false,
    block_force_push: opts.blockForcePush ?? true,
    required_approvals: opts.requiredApprovals ?? 0,
    required_human_approvals: opts.requiredHumanApprovals ?? 0,
    allowed_pushers: opts.allowedPushers ?? [],
    required_check_contexts: opts.requiredCheckContexts ?? [],
  });
  await expectOk(res, "POST branch protection");
  return (await res.json()) as BranchProtectionRule;
}

/// `DELETE /repos/{id}/branch-protection/{ruleId}` -- requires `admin` on
/// the repo.
export async function deleteBranchProtectionRule(repoId: string, ruleId: string): Promise<void> {
  const res = await apiMutate(`/repos/${repoId}/branch-protection/${ruleId}`, "DELETE");
  await expectOk(res, "DELETE branch protection");
}

/// Backlog item 3 (tasks/impove_05_09.md): the repo-scoped
/// default-reviewer list -- subjects auto-suggested as reviewers on
/// every new merge request against this repo.
export interface DefaultReviewersResponse {
  subjects: string[];
}

/// `GET /repos/{id}/default-reviewers` -- requires `read` on the repo.
export async function listDefaultReviewers(repoId: string): Promise<string[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/default-reviewers`), "GET default reviewers");
  return ((await res.json()) as DefaultReviewersResponse).subjects;
}

/// `POST /repos/{id}/default-reviewers` -- requires `admin` on the repo.
/// Idempotent: adding an already-listed subject is a no-op, not a
/// conflict. Returns the full, updated list.
export async function addDefaultReviewer(repoId: string, subject: string): Promise<string[]> {
  const res = await apiMutate(`/repos/${repoId}/default-reviewers`, "POST", { subject });
  await expectOk(res, "POST default reviewer");
  return ((await res.json()) as DefaultReviewersResponse).subjects;
}

/// `DELETE /repos/{id}/default-reviewers/{subject}` -- requires `admin`
/// on the repo. Idempotent: removing a never-listed subject is still a
/// 204.
export async function removeDefaultReviewer(repoId: string, subject: string): Promise<void> {
  const res = await apiMutate(`/repos/${repoId}/default-reviewers/${encodeURIComponent(subject)}`, "DELETE");
  await expectOk(res, "DELETE default reviewer");
}

/// managed-mr-ai-review 2.2: the repo-level AI review rule. `read`
/// on the repo to see it, `admin` to change it.
export interface AiReviewRuleReviewer {
  position: number;
  model: string;
  focus: string;
  skills: string[];
}

export interface AiReviewRule {
  enabled: boolean;
  trigger_mode: "title" | "tags";
  sequence_mode: "sequential" | "parallel";
  synthesizer_model: string | null;
  token_budget: number | null;
  follow_up_tasks: boolean;
  reviewers: AiReviewRuleReviewer[];
}

/// Read-only export for historical repository-level review configuration.
export async function getAiReviewRule(repoId: string): Promise<AiReviewRule> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/ai-review-rule`), "GET AI review rule");
  return (await res.json()) as AiReviewRule;
}

export interface AiReviewProcessStage {
  profiles: string[];
  mode: "sequential" | "parallel";
}

export type AiReviewCondition =
  | { type: "task_type"; value: string }
  | { type: "changed_path"; prefix: string }
  | { type: "requirement"; id: string }
  | { type: "tag"; value: string }
  | { type: "stage_outcome"; stage_id: string; is: string }
  | { type: "finding_count"; stage_id: string; minimum: number }
  | { type: "all" | "any"; conditions: AiReviewCondition[] }
  | { type: "not"; condition: AiReviewCondition };

export type AiReviewBlock =
  | { type: "stage"; id: string; reviewers: AiReviewProcessStage; supervisor_profile_id: string }
  | { type: "sequence"; blocks: AiReviewBlock[] }
  | { type: "parallel"; blocks: AiReviewBlock[] }
  | { type: "branch"; cases: { condition: AiReviewCondition; block: AiReviewBlock }[]; default: AiReviewBlock };

export type AiReviewCategory = "correctness" | "security" | "tests" | "performance" | "style" | "other";

export interface AiReviewProcessPolicy {
  follow_up_tasks: boolean;
  auto_fix_categories: AiReviewCategory[];
}

export interface AiReviewProcess {
  policy: AiReviewProcessPolicy;
  preflight?: { image: string; tasks: string[] } | null;
  id: string;
  tag: string;
  org_id: string | null;
  repo_id: string | null;
  stages: AiReviewProcessStage[];
  tree: AiReviewBlock;
  supervisor_profile_id: string;
  version: number;
  updated_by: string;
  updated_at: string;
  inherited: boolean;
}

export interface AiReviewProcessInput {
  policy: AiReviewProcessPolicy;
  preflight?: { image: string; tasks: string[] } | null;
  tag: string;
  stages: AiReviewProcessStage[];
  supervisor_profile_id: string;
  tree?: AiReviewBlock;
}

export async function listOrgAiReviewProcesses(orgId: string): Promise<AiReviewProcess[]> {
  const res = await expectOk(await apiFetch(`/orgs/${orgId}/ai-review-processes`), "GET organization AI review processes");
  return (await res.json()) as AiReviewProcess[];
}

export async function saveOrgAiReviewProcess(orgId: string, process: AiReviewProcessInput): Promise<AiReviewProcess> {
  const res = await apiMutate(`/orgs/${orgId}/ai-review-processes`, "PUT", process);
  await expectOk(res, "PUT organization AI review process");
  return (await res.json()) as AiReviewProcess;
}

export type AiReviewLanguage = "en" | "ru";

export async function getOrgAiReviewLanguage(orgId: string): Promise<AiReviewLanguage> {
  const res = await expectOk(await apiFetch(`/orgs/${orgId}/ai-review-language`), "GET organization AI review language");
  return ((await res.json()) as { language: AiReviewLanguage }).language;
}

export async function saveOrgAiReviewLanguage(orgId: string, language: AiReviewLanguage): Promise<AiReviewLanguage> {
  const res = await expectOk(await apiMutate(`/orgs/${orgId}/ai-review-language`, "PUT", { language }), "PUT organization AI review language");
  return ((await res.json()) as { language: AiReviewLanguage }).language;
}

export interface AiReviewDataPolicy {
  configured: boolean;
  provider_ids: string[];
  allowed_regions: string[];
  updated_by?: string | null;
  updated_at?: string | null;
}

export async function getOrgAiReviewDataPolicy(orgId: string): Promise<AiReviewDataPolicy> {
  const res = await expectOk(await apiFetch(`/orgs/${orgId}/ai-review-data-policy`), "GET organization AI review data policy");
  return (await res.json()) as AiReviewDataPolicy;
}

export async function saveOrgAiReviewDataPolicy(orgId: string, policy: Pick<AiReviewDataPolicy, "provider_ids" | "allowed_regions">): Promise<AiReviewDataPolicy> {
  const res = await apiMutate(`/orgs/${orgId}/ai-review-data-policy`, "PUT", policy);
  await expectOk(res, "PUT organization AI review data policy");
  return (await res.json()) as AiReviewDataPolicy;
}

export async function listRepoAiReviewProcesses(repoId: string): Promise<AiReviewProcess[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/ai-review-processes`), "GET repository AI review processes");
  return (await res.json()) as AiReviewProcess[];
}

export async function saveRepoAiReviewProcess(repoId: string, process: AiReviewProcessInput): Promise<AiReviewProcess> {
  const res = await apiMutate(`/repos/${repoId}/ai-review-processes`, "PUT", process);
  await expectOk(res, "PUT repository AI review process");
  return (await res.json()) as AiReviewProcess;
}

export interface MrAiReviewProcess {
  run_id: string;
  state: string;
  tag: string;
  process_version: number;
  tree: AiReviewBlock;
  blocks: { path: number[]; status: string; selected_case: number | null }[];
  attempts: {
    stage: number;
    stage_id: string | null;
    kind: "reviewer" | "supervisor";
    profile_id: string;
    profile: string;
    task_status: string;
    run_id: string | null;
    run_status: string | null;
    started_at: string | null;
    finished_at: string | null;
    cost_micros: number | null;
  }[];
}

export async function getMrAiReviewProcess(repoId: string, mrId: string): Promise<MrAiReviewProcess | null> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/merge-requests/${mrId}/ai-review-runs`), "GET MR AI review process");
  return (await res.json()) as MrAiReviewProcess | null;
}

export async function retryMrAiReviewStage(repoId: string, mrId: string, runId: string, stageId: string, idempotencyKey: string): Promise<void> {
  await expectOk(await apiMutate(
    `/repos/${repoId}/merge-requests/${mrId}/ai-review-stage-retries`,
    "POST", { run_id: runId, stage_id: stageId }, { "Idempotency-Key": idempotencyKey },
  ), "POST retry AI review stage");
}

export interface AiReviewDryRun {
  run_id: string;
  state: string;
  head_sha: string;
  base_sha: string;
  process_id: string;
  process_version: number;
  audit: { source_run_id: string; requested_by: string } | null;
  usage: {
    agent_runs: number;
    runs_with_cost: number;
    input_tokens: number | null;
    output_tokens: number | null;
    cost_micros: number | null;
  };
  selected_blocks: { block_path: number[]; status: string; selected_case: number | null }[];
  findings: unknown[];
}

export async function startAiReviewDryRun(repoId: string, mrId: string, idempotencyKey: string, sourceRunId?: string): Promise<{ run_id: string; state: string }> {
  const res = await apiMutate(
    `/repos/${repoId}/merge-requests/${mrId}/ai-review-dry-runs`,
    "POST", { source_run_id: sourceRunId }, { "Idempotency-Key": idempotencyKey },
  );
  await expectOk(res, "POST AI review dry-run");
  return (await res.json()) as { run_id: string; state: string };
}

export async function getAiReviewDryRun(repoId: string, runId: string): Promise<AiReviewDryRun> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/ai-review-dry-runs/${runId}`), "GET AI review dry-run");
  return (await res.json()) as AiReviewDryRun;
}

/// `GET /orgs/{id}/branch-protection-defaults` -- requires `admin` on the org.
export async function listOrgBranchProtectionDefaults(orgId: string): Promise<OrgBranchProtectionDefault[]> {
  const res = await expectOk(await apiFetch(`/orgs/${orgId}/branch-protection-defaults`), "GET org branch protection defaults");
  return (await res.json()) as OrgBranchProtectionDefault[];
}

/// `POST /orgs/{id}/branch-protection-defaults` -- requires `admin` on
/// the org. A repository under this org's own subtree inherits this
/// default for `pattern` unless it declares its own rule for the
/// identical pattern (backlog item 6).
export async function createOrgBranchProtectionDefault(
  orgId: string,
  opts: {
    pattern: string;
    blockDirectPush?: boolean;
    blockForcePush?: boolean;
    requiredApprovals?: number;
    requiredHumanApprovals?: number;
    allowedPushers?: string[];
    requiredCheckContexts?: string[];
  },
): Promise<OrgBranchProtectionDefault> {
  const res = await apiMutate(`/orgs/${orgId}/branch-protection-defaults`, "POST", {
    pattern: opts.pattern,
    block_direct_push: opts.blockDirectPush ?? false,
    block_force_push: opts.blockForcePush ?? true,
    required_approvals: opts.requiredApprovals ?? 0,
    required_human_approvals: opts.requiredHumanApprovals ?? 0,
    allowed_pushers: opts.allowedPushers ?? [],
    required_check_contexts: opts.requiredCheckContexts ?? [],
  });
  await expectOk(res, "POST org branch protection default");
  return (await res.json()) as OrgBranchProtectionDefault;
}

/// `DELETE /orgs/{id}/branch-protection-defaults/{ruleId}` -- requires
/// `admin` on the org.
export async function deleteOrgBranchProtectionDefault(orgId: string, ruleId: string): Promise<void> {
  const res = await apiMutate(`/orgs/${orgId}/branch-protection-defaults/${ruleId}`, "DELETE");
  await expectOk(res, "DELETE org branch protection default");
}

/// `GET /repos/{id}/merge-requests` -- every MR against this repo (as
/// target), newest first per the backend's own default ordering.
export async function listMergeRequests(repoId: string, status?: "open" | "merged" | "closed"): Promise<MergeRequestInfo[]> {
  const qs = status ? `?status=${status}` : "";
  const res = await expectOk(await apiFetch(`/repos/${repoId}/merge-requests${qs}`), "GET merge requests");
  return (await res.json()) as MergeRequestInfo[];
}

/// `GET /repos/{id}/merge-requests/{mrId}`.
export async function getMergeRequest(repoId: string, mrId: string): Promise<MergeRequestDetail> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/merge-requests/${mrId}`), "GET merge request");
  return (await res.json()) as MergeRequestDetail;
}

/// `POST /repos/{id}/merge-requests` -- `sourceRepoId` defaults to
/// `repoId` (the overwhelmingly common same-repo case); pass a different
/// id for a cross-fork MR. `stackedOnMrId`: stacked pull requests --
/// when set, `targetBranch` is ignored server-side and computed instead
/// from that (must be open, must live in this same repo) merge request's
/// own source branch.
export async function createMergeRequest(
  repoId: string,
  opts: { sourceRepoId?: string; sourceBranch: string; targetBranch: string; title: string; description?: string; draft?: boolean; stackedOnMrId?: string; changeIntent?: string },
): Promise<MergeRequestInfo> {
  const res = await apiMutate(`/repos/${repoId}/merge-requests`, "POST", {
    source_repo_id: opts.sourceRepoId ?? repoId,
    source_branch: opts.sourceBranch,
    target_branch: opts.targetBranch,
    title: opts.title,
    description: opts.description ?? "",
    draft: opts.draft ?? false,
    stacked_on_mr_id: opts.stackedOnMrId,
    change_intent: opts.changeIntent,
  });
  await expectOk(res, "POST merge request");
  return (await res.json()) as MergeRequestInfo;
}

/// `POST /repos/{id}/merge-requests/{mrId}/close`.
export async function closeMergeRequest(repoId: string, mrId: string): Promise<MergeRequestInfo> {
  const res = await apiMutate(`/repos/${repoId}/merge-requests/${mrId}/close`, "POST");
  await expectOk(res, "POST close merge request");
  return (await res.json()) as MergeRequestInfo;
}

/// `POST /repos/{id}/merge-requests/{mr_id}/reopen` -- `close`'s own
/// inverse. Refused (409) for anything but a `closed` merge request; a
/// `merged` one never goes back this way (see the route's own doc).
export async function reopenMergeRequest(repoId: string, mrId: string): Promise<MergeRequestInfo> {
  const res = await apiMutate(`/repos/${repoId}/merge-requests/${mrId}/reopen`, "POST");
  await expectOk(res, "POST reopen merge request");
  return (await res.json()) as MergeRequestInfo;
}

/// `POST /repos/{id}/merge-requests/{mrId}/mark-ready`.
export async function markMergeRequestReady(repoId: string, mrId: string): Promise<MergeRequestInfo> {
  const res = await apiMutate(`/repos/${repoId}/merge-requests/${mrId}/mark-ready`, "POST");
  await expectOk(res, "POST mark ready");
  return (await res.json()) as MergeRequestInfo;
}

/// `POST /repos/{id}/merge-requests/{mrId}/rerun-verification` -- requests
/// the same repository-controlled `agent/validate` pipeline used on MR open.
export async function rerunMergeRequestVerification(repoId: string, mrId: string): Promise<{ sha: string; context: string; status: string }> {
  const res = await apiMutate(`/repos/${repoId}/merge-requests/${mrId}/rerun-verification`, "POST");
  await expectOk(res, "POST rerun verification");
  return (await res.json()) as { sha: string; context: string; status: string };
}

/// `POST /repos/{id}/merge-requests/{mrId}/merge`. A 409 with a
/// `conflicting_paths`/`blocked_by_base_mr_id` body (REQ-CR-004/006)
/// throws `MergeFailureError` instead of the generic HTTP-status message
/// `expectOk` would otherwise produce, so a caller can show the real
/// files or the blocking merge request rather than just "request failed".
export async function mergeMergeRequest(repoId: string, mrId: string, deleteSourceBranch = false): Promise<MergeRequestInfo> {
  const qs = deleteSourceBranch ? "?delete_source_branch=true" : "";
  const res = await apiMutate(`/repos/${repoId}/merge-requests/${mrId}/merge${qs}`, "POST");
  if (res.status === 409) {
    const text = await res.text().catch(() => "");
    const body = text ? ((): MergeFailureBody | null => { try { return JSON.parse(text) as MergeFailureBody; } catch { return null; } })() : null;
    if (body && Array.isArray(body.conflicting_paths)) {
      throw new MergeFailureError(body);
    }
    throw new Error(`POST merge -> HTTP 409${text ? `: ${text}` : ""}`);
  }
  await expectOk(res, "POST merge");
  return (await res.json()) as MergeRequestInfo;
}

/// `GET /repos/{id}/merge-requests/{mrId}/reviews`.
export async function listReviews(repoId: string, mrId: string): Promise<MrReviewInfo[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/merge-requests/${mrId}/reviews`), "GET reviews");
  return (await res.json()) as MrReviewInfo[];
}

/// `POST /repos/{id}/merge-requests/{mrId}/reviews` -- `state` is
/// `"approved"` or `"changes_requested"`. Upserts on `(mr_id,
/// reviewer_subject)`: a caller's later review supersedes their own
/// earlier one, the backend's own real GitHub-matching semantics.
export async function submitReview(repoId: string, mrId: string, mrState: "approved" | "changes_requested"): Promise<MrReviewInfo> {
  const res = await apiMutate(`/repos/${repoId}/merge-requests/${mrId}/reviews`, "POST", { state: mrState });
  await expectOk(res, "POST review");
  return (await res.json()) as MrReviewInfo;
}

/// Backlog item 4 (tasks/impove_05_09.md): who is *expected* to review
/// this merge request -- distinct from `MrReviewInfo` above (who
/// *has*). Seeded from the target repo's own default-reviewer list
/// (backlog item 3) when the MR is opened, and separately addable.

/// `GET /repos/{id}/merge-requests/{mrId}/requested-reviewers`.
export async function listRequestedReviewers(repoId: string, mrId: string): Promise<string[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/merge-requests/${mrId}/requested-reviewers`), "GET requested reviewers");
  return ((await res.json()) as { subjects: string[] }).subjects;
}

/// `POST /repos/{id}/merge-requests/{mrId}/requested-reviewers` --
/// idempotent, returns the full updated list.
export async function addRequestedReviewer(repoId: string, mrId: string, subject: string): Promise<string[]> {
  const res = await apiMutate(`/repos/${repoId}/merge-requests/${mrId}/requested-reviewers`, "POST", { subject });
  await expectOk(res, "POST requested reviewer");
  return ((await res.json()) as { subjects: string[] }).subjects;
}

/// `DELETE /repos/{id}/merge-requests/{mrId}/requested-reviewers/{subject}`
/// -- idempotent.
export async function removeRequestedReviewer(repoId: string, mrId: string, subject: string): Promise<void> {
  const res = await apiMutate(`/repos/${repoId}/merge-requests/${mrId}/requested-reviewers/${encodeURIComponent(subject)}`, "DELETE");
  await expectOk(res, "DELETE requested reviewer");
}

/// `GET /repos/{id}/merge-requests/{mrId}/diff` (UI-4a) -- the real diff
/// content between this MR's target and source tips.
export async function getMrDiff(repoId: string, mrId: string, offset = 0, limit = 50): Promise<MrDiff> {
  const qs = new URLSearchParams({ offset: String(offset), limit: String(limit) });
  const res = await expectOk(await apiFetch(`/repos/${repoId}/merge-requests/${mrId}/diff?${qs}`), "GET diff");
  return (await res.json()) as MrDiff;
}

export async function getMrDiffFilePage(repoId: string, mrId: string, path: string, targetOid: string, sourceOid: string, offset = 0): Promise<{ content: string; next_offset?: number | null }> {
  const qs = new URLSearchParams({ path, target_oid: targetOid, source_oid: sourceOid, offset: String(offset) });
  const res = await expectOk(await apiFetch(`/repos/${repoId}/merge-requests/${mrId}/diff-file?${qs}`), "GET diff file page");
  return (await res.json()) as { content: string; next_offset?: number | null };
}

/// `GET /repos/{id}/merge-requests/{mrId}/commits` (UI-4d) -- the real
/// `target..source` commit range this MR would add, newest first.
export async function getMrCommits(repoId: string, mrId: string): Promise<CommitInfo[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/merge-requests/${mrId}/commits`), "GET MR commits");
  return (await res.json()) as CommitInfo[];
}

/// `GET /repos/{id}/commits/{sha}/check-runs` -- every check run
/// reported against a commit, most recently updated first. Called with
/// an MR's own `source_oid` (from `getMrDiff`) for that MR's own
/// check-run status.
export async function listCheckRuns(repoId: string, sha: string): Promise<CheckRunInfo[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/commits/${sha}/check-runs`), "GET check runs");
  return (await res.json()) as CheckRunInfo[];
}

/// `GET /repos/{id}/commits/{sha}/comments` -- every comment (general
/// and inline) on this commit.
export async function listComments(repoId: string, sha: string): Promise<CommitComment[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/commits/${sha}/comments`), "GET comments");
  return (await res.json()) as CommitComment[];
}

/// `GET /repos/{id}/commits/{sha}/diff` (UI-2d).
export async function getCommitDiff(repoId: string, sha: string): Promise<CommitDiff> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/commits/${sha}/diff`), "GET commit diff");
  return (await res.json()) as CommitDiff;
}

/// `GET /repos/{id}/commits/{sha}/task-references` (UI-8b).
export async function listTaskReferences(repoId: string, sha: string): Promise<TaskReference[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/commits/${sha}/task-references`), "GET task references");
  return (await res.json()) as TaskReference[];
}

/// `GET /repos/{id}/task-references?reference_text=` -- "Наброски" idea
/// #4: every commit in this repo whose extracted task reference exactly
/// matches `referenceText`, oldest first. The reverse of
/// `listTaskReferences` above.
export async function searchTaskReferences(repoId: string, referenceText: string): Promise<TaskReference[]> {
  const res = await expectOk(
    await apiFetch(`/repos/${repoId}/task-references?reference_text=${encodeURIComponent(referenceText)}`),
    "GET task reference search",
  );
  return (await res.json()) as TaskReference[];
}

/// `GET /repos/{id}/commits/{sha}/rationale` -- the full rationale bundle
/// for one commit ("Наброски" idea #3).
export async function getRationale(repoId: string, sha: string): Promise<Rationale> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/commits/${sha}/rationale`), "GET commit rationale");
  return (await res.json()) as Rationale;
}

/// `GET /repos/{id}/merge-requests/{mrId}/comments` -- every comment
/// across this MR's own commit range, not just the current source tip.
/// Found live: a comment left while an earlier push was the tip went
/// silently invisible the moment a later push moved it -- `listComments`
/// (keyed to one exact sha) can't find it, this can.
export async function getMrComments(repoId: string, mrId: string): Promise<CommitComment[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/merge-requests/${mrId}/comments`), "GET MR comments");
  return (await res.json()) as CommitComment[];
}

/// `POST /repos/{id}/commits/{sha}/comments` -- `filePath`/`line` must
/// both be set (an inline comment) or both omitted (a general one),
/// enforced server-side.
export async function createComment(repoId: string, sha: string, body: string, filePath?: string, line?: number, parentId?: string): Promise<CommitComment> {
  const res = await apiMutate(`/repos/${repoId}/commits/${sha}/comments`, "POST", { body, file_path: filePath, line, parent_id: parentId });
  await expectOk(res, "POST comment");
  return (await res.json()) as CommitComment;
}

/// A real diff anchor for [`createMrComment`] -- the exact `(base, head)`
/// diff this comment was composed against, which side of it, and an
/// optional range end. Verified server-side against the real computed
/// diff between `diffBaseSha`/`diffHeadSha` (`anchor_range_in_diff`),
/// not merely stored as given.
export interface MrCommentAnchor {
  diffBaseSha: string;
  diffHeadSha: string;
  side: "old" | "new";
  /// Omitted for a single-line comment -- `line` alone is the whole range.
  lineEnd?: number;
}

/// `POST /repos/{id}/merge-requests/{mr_id}/comments` (`review-work-items`
/// task 2.1) -- a real MR-anchored comment, distinct from
/// [`createComment`]'s bare commit anchor: `mr_id` is set, `sha` is not,
/// and (when `anchor` is given) the comment carries a verified diff
/// position instead of just a file/line pair. This is the fix for a real
/// trap -- a comment created from an MR's diff view used to go through
/// `createComment` keyed only by the source tip's sha, which is not
/// actually scoped to *this* merge request at all (any other MR whose own
/// commit range happens to include that same sha would show it too).
export async function createMrComment(
  repoId: string,
  mrId: string,
  body: string,
  filePath?: string,
  line?: number,
  anchor?: MrCommentAnchor,
  parentId?: string,
  category?: "comment" | "improvement" | "issue",
  severity?: "minor" | "major" | "blocking",
): Promise<CommitComment> {
  const res = await apiMutate(`/repos/${repoId}/merge-requests/${mrId}/comments`, "POST", {
    body,
    file_path: filePath,
    line,
    line_end: anchor?.lineEnd,
    diff_base_sha: anchor?.diffBaseSha,
    diff_head_sha: anchor?.diffHeadSha,
    side: anchor?.side,
    parent_id: parentId,
    category,
    severity,
  });
  await expectOk(res, "POST MR comment");
  return (await res.json()) as CommitComment;
}

/// `GET /repos/{id}/comments/{comment_id}/replies?after=&limit=`
/// (`review-work-items` task 2.2) -- one discussion's own next page of
/// replies, oldest first. `after` is the last reply's own `created_at`
/// from the previous page; omitted for the first page.

export type ReviewTaskTransitionState = "addressed" | "resolved" | "dismissed" | "open";

/// Human confirmation that one current AI Review finding may be auto-fixed.
export async function confirmAiReviewFinding(repoId: string, mrId: string, commentId: string): Promise<void> {
  await expectOk(await apiMutate(
    `/repos/${repoId}/merge-requests/${mrId}/ai-review-findings/${commentId}/confirm`,
    "POST",
    {},
  ), "POST AI review finding confirmation");
}

/// Server-authorized lifecycle transition for an issue-backed review task.
export async function transitionReviewTask(repoId: string, commentId: string, state: ReviewTaskTransitionState, reason?: string): Promise<CommitComment> {
  const res = await apiMutate(`/repos/${repoId}/comments/${commentId}/review-task/transition`, "POST", { state, reason });
  await expectOk(res, "POST review task transition");
  return (await res.json()) as CommitComment;
}

export async function listReplies(repoId: string, commentId: string, opts?: { after?: string; limit?: number }): Promise<CommentReplyPage> {
  const qs = new URLSearchParams();
  if (opts?.after) qs.set("after", opts.after);
  if (opts?.limit) qs.set("limit", String(opts.limit));
  const suffix = qs.toString() ? `?${qs.toString()}` : "";
  const res = await expectOk(await apiFetch(`/repos/${repoId}/comments/${commentId}/replies${suffix}`), "GET comment replies");
  return (await res.json()) as CommentReplyPage;
}

/// One page of search results plus whether a real next page exists --
/// `results.length === limit` alone can't tell (the true last page can
/// legitimately be exactly `limit` items long too).
export interface SearchResultPage<T> {
  results: T[];
  has_more: boolean;
}

/// `GET /search/commits?q=&repo_id=&limit=&offset=` (UI-6) -- `repo_id`
/// scopes to one repository, `q must not be empty` server-side (empty is
/// treated as "no query yet" client-side instead, see `SearchPage`).
/// `offset` pages through already-ACL-filtered results ("Load more").
export async function searchCommits(q: string, opts?: { repoId?: string; limit?: number; offset?: number }): Promise<SearchResultPage<CommitHit>> {
  const qs = new URLSearchParams({ q });
  if (opts?.repoId) qs.set("repo_id", opts.repoId);
  if (opts?.limit) qs.set("limit", String(opts.limit));
  if (opts?.offset) qs.set("offset", String(opts.offset));
  const res = await expectOk(await apiFetch(`/search/commits?${qs.toString()}`), "GET search commits");
  return (await res.json()) as SearchResultPage<CommitHit>;
}

/// `GET /search/code?q=&repo_id=&limit=&offset=` (NF-35) -- same shape as
/// `searchCommits`.
export async function searchCode(q: string, opts?: { repoId?: string; limit?: number; offset?: number }): Promise<SearchResultPage<FileHit>> {
  const qs = new URLSearchParams({ q });
  if (opts?.repoId) qs.set("repo_id", opts.repoId);
  if (opts?.limit) qs.set("limit", String(opts.limit));
  if (opts?.offset) qs.set("offset", String(opts.offset));
  const res = await expectOk(await apiFetch(`/search/code?${qs.toString()}`), "GET search code");
  return (await res.json()) as SearchResultPage<FileHit>;
}

/// `GET /cluster/nodes` (P3-4) -- every node whose heartbeat is still
/// fresh, any authenticated caller.
export async function listClusterNodes(): Promise<ClusterNode[]> {
  const res = await expectOk(await apiFetch("/cluster/nodes"), "GET cluster nodes");
  return (await res.json()) as ClusterNode[];
}

/// `GET /repos/{id}/mirrors` (UI-6) -- this repository's own mirror
/// configs, with real sync status. Requires `admin` on the repo, same
/// gate `createMirror` already needs.
export async function listMirrors(repoId: string): Promise<MirrorInfo[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/mirrors`), "GET mirrors");
  return (await res.json()) as MirrorInfo[];
}

/// `POST /repos/{id}/mirrors` -- pull-direction only, `mirror_scheduler.rs`'s
/// own doc; `credentials_secret_id` isn't taken here since minting a
/// secret is a separate, deliberately unexposed call (`mirrors.rs`'s own
/// "resolve, don't mint" doc) -- this UI only ever creates anonymous-remote
/// mirrors.
export async function createMirror(repoId: string, remoteUrl: string, direction: "pull" | "push" | "both", credentialsSecretId?: string): Promise<MirrorInfo> {
  const res = await apiMutate(`/repos/${repoId}/mirrors`, "POST", { remote_url: remoteUrl, direction, credentials_secret_id: credentialsSecretId });
  await expectOk(res, "POST mirror");
  return (await res.json()) as MirrorInfo;
}

export async function listMirrorSyncs(repoId: string, mirrorId: string): Promise<MirrorSyncAttempt[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/mirrors/${mirrorId}/syncs`), "GET mirror sync history");
  return (await res.json()) as MirrorSyncAttempt[];
}

/// REQ-RMR-011: queue one direction for an existing mirror. The server only
/// records the durable work; the scheduler's worker performs it, so a double
/// click is one queue row, not two parallel syncs.
export async function manualMirrorSync(repoId: string, mirrorId: string, direction: "pull" | "push"): Promise<void> {
  const res = await apiMutate(`/repos/${repoId}/mirrors/${mirrorId}/sync`, "POST", { direction });
  await expectOk(res, "POST manual mirror sync");
}

export async function listMirrorCredentials(orgId: string): Promise<MirrorCredentialInfo[]> {
  const res = await expectOk(await apiFetch(`/orgs/${orgId}/mirror-credentials`), "GET mirror credentials");
  return (await res.json()) as MirrorCredentialInfo[];
}

export async function createMirrorCredential(orgId: string, input: Record<string, string>): Promise<MirrorCredentialInfo> {
  const res = await apiMutate(`/orgs/${orgId}/mirror-credentials`, "POST", input);
  await expectOk(res, "POST mirror credential");
  return (await res.json()) as MirrorCredentialInfo;
}

export async function updateMirrorCredential(orgId: string, credentialId: string, input: Record<string, string>): Promise<MirrorCredentialInfo> {
  const res = await apiMutate(`/orgs/${orgId}/mirror-credentials/${credentialId}`, "PUT", input);
  await expectOk(res, "PUT mirror credential");
  return (await res.json()) as MirrorCredentialInfo;
}

export async function revokeMirrorCredential(orgId: string, credentialId: string): Promise<void> {
  const res = await apiMutate(`/orgs/${orgId}/mirror-credentials/${credentialId}`, "DELETE");
  await expectOk(res, "DELETE mirror credential");
}

/// NF-33's "detach" -- `DELETE /repos/{id}/mirrors/{mirror_id}`. Turns a
/// mirror-imported repository into an ordinary, independently-owned one
/// (`mirrors::delete_mirror`'s own doc); also the general "stop syncing
/// this mirror" action for one created through the plain `createMirror`
/// dialog above.
export async function deleteMirror(repoId: string, mirrorId: string): Promise<void> {
  const res = await apiMutate(`/repos/${repoId}/mirrors/${mirrorId}`, "DELETE");
  await expectOk(res, "DELETE mirror");
}

/// `GET /repos/{id}/agent-activity` (Phase 7, 7E) -- every recorded
/// Agent Gateway action against this repository, newest first. The same
/// `agent_provenance` rows the MCP tool `list_agent_activity` reads,
/// over REST -- this is the only web-UI-visible surface for anything
/// the whole Agent Gateway (7A-7F) does, so this call is what makes an
/// agent's real actions observable to a human without needing an MCP
/// client at all.
export async function listAgentActivity(repoId: string, limit?: number): Promise<AgentActivityEntry[]> {
  const query = limit !== undefined ? `?limit=${limit}` : "";
  const res = await expectOk(await apiFetch(`/repos/${repoId}/agent-activity${query}`), "GET agent activity");
  return (await res.json()) as AgentActivityEntry[];
}

/// `GET /repos/{id}/agent-runs` -- durable lifecycle objects for the pilot
/// control plane, newest first. This deliberately lives beside activity: a
/// run is the parent narrative, while activity rows are its observed actions.
export async function listAgentRuns(repoId: string, limit?: number): Promise<AgentRunInfo[]> {
  const query = limit !== undefined ? `?limit=${limit}` : "";
  const res = await expectOk(await apiFetch(`/repos/${repoId}/agent-runs${query}`), "GET agent runs");
  return (await res.json()) as AgentRunInfo[];
}

export async function getAgentRun(repoId: string, runId: string): Promise<AgentRunInfo> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/agent-runs/${runId}`), "GET agent run");
  return (await res.json()) as AgentRunInfo;
}

export interface AgentRunEvent {
  seq: number;
  event: "check_started" | "command_waiting" | "check_finished" | string;
  data: Record<string, unknown>;
  recorded_at: string;
}

export async function listAgentRunEvents(repoId: string, runId: string): Promise<AgentRunEvent[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/agent-runs/${runId}/events`), "GET agent run events");
  return (await res.json()) as AgentRunEvent[];
}

export interface ChangeViewInfo {
  id: string;
  repo_id: string;
  spec_change_id: string | null;
  kind: string;
  status: string;
  /// SDEL L4 (REQ-SDEL-004/005): durable change-level execution state and who/when/why.
  execution_release: string;
  execution_release_at: string | null;
  execution_release_by: string | null;
  execution_release_reason: string | null;
  tasks: Array<{ id: string; title: string; status: string; claimed_by: string | null; merge_request_id: string | null; description: string; blocked_reason: string | null; product_process_execution_id: string | null; execution_release: string; effective_execution_release: string }>;
  task_dependencies: Array<{ blocked_task_id: string; blocking_task_id: string; blocking_status: string }>;
  runs: Array<{ id: string; agent_task_id: string | null; parent_run_id: string | null; status: string; harness: string; model_id: string | null; input_tokens: number | null; output_tokens: number | null; reported_cost_micros: number | null; usage_source: string | null }>;
  artifacts: Array<{ id: string; agent_task_id: string | null; commit_sha: string | null; merge_request_id: string | null; action: string }>;
  merge_requests: Array<{ id: string; title: string; status: string; target_branch: string; source_branch: string; merge_commit_oid: string | null }>;
  checkpoints: Array<{ id: string; run_id: string; task_id: string; state: string; manifest_hash: string; created_at: string }>;
  conversations: Array<{ id: string; title: string | null; status: string; updated_at: string }>;
  /// `run_id`: for a task stopped for decomposition, the run whose summary is the `reason`.
  blockers: Array<{ kind: string; id: string; reason: string; run_id: string | null; waiting_on: "agent" | "person" | "system"; next_action: string }>;
  usage: { attempts: number; input_tokens: number | null; output_tokens: number | null; reported_cost_micros: number | null; input_tokens_reported: boolean; output_tokens_reported: boolean; cost_reported: boolean };
  checks: Array<{ id: string; sha: string; context: string; status: string; conclusion: string | null; target_url: string | null }>;
  required_scenario_checks: Array<{ requirement_id: string; requirement_name: string; scenario_name: string; context: string; scenario_key: string; status: "missing" | "pending" | "failed" | "stale" | "passed"; sha: string | null; check_status: string | null; conclusion: string | null; target_url: string | null }>;
  dev_evidence: Array<{ id: string; execution_plan_id: string; environment: string; status: string; desired_versions: unknown; actual_versions: unknown; desired_parameters: unknown; evidence: { status_url?: string | null; logs_url?: string | null; message?: string | null; verification?: string } }>;
}

/// AIP-008: one stable-ID keyed read that joins the lifecycle without
/// guessing from display names. Null usage means the linked attempts did not
/// all report that metric; callers must not render it as zero.
export interface HumanAcceptanceResponse {
  accepted: boolean;
  missing: string[];
  event_id: string | null;
}

export async function acceptChange(
  repoId: string,
  changeId: string,
  request: { conversation_session_id?: string; intent_sha?: string; spec_sha?: string; commit_sha: string; client_event_id: string },
): Promise<HumanAcceptanceResponse> {
  const res = await apiMutate(`/repos/${repoId}/changes/${changeId}/acceptance`, "POST", request);
  if (res.status !== 409) await expectOk(res, "POST change acceptance");
  return (await res.json()) as HumanAcceptanceResponse;
}

export async function getChangeView(repoId: string, changeId: string): Promise<ChangeViewInfo> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/changes/${changeId}/view`), "GET change view");
  return (await res.json()) as ChangeViewInfo;
}

/// Evidence endpoints used to render one human-readable Agent Run timeline.
/// They are read-only and repository-scoped by the server, just like the run
/// list itself.
/// `GET /repos/{id}/agent-runs/{run}/journal` (REQ-ARJ-005): one page of the detailed journal of a managed run, with the rights to read the run.
export interface AgentRunJournalEntry {
  seq: number;
  kind: "model_request" | "model_response" | "tool_call" | "note";
  round: number | null;
  recorded_at: string;
  truncated: boolean;
  original_size_bytes: number;
  body: unknown;
  error: string | null;
}

export interface AgentRunJournalPage {
  run: { enabled: boolean; incomplete: boolean; first_missing_seq: number | null };
  entries: AgentRunJournalEntry[];
  next_after_seq: number | null;
}

export async function getAgentRunJournal(repoId: string, runId: string, afterSeq = 0, limit = 50): Promise<AgentRunJournalPage> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/agent-runs/${runId}/journal?after_seq=${afterSeq}&limit=${limit}`), "GET agent run journal");
  return (await res.json()) as AgentRunJournalPage;
}

/// `GET /repos/{id}/tasks/{task}/history` (REQ-ATH-002): the history of a task over all its runs. A run event says whether a detailed journal
/// was written; the journal itself is read with `getAgentRunJournal`.
export interface TaskHistoryEvent {
  seq: number;
  kind: string;
  run_id: string | null;
  actor: string | null;
  data: Record<string, unknown>;
  recorded_at: string;
  diagnostic?: ManagedStartDiagnostic | null;
  journal: { enabled: boolean; incomplete: boolean; entries: number; state: "written" | "not_written" } | null;
}

export interface TaskHistoryPage {
  task_id: string;
  events: TaskHistoryEvent[];
  diagnostics: DiagnosticProjection;
  dispatch_evaluation: { state: string; reason: string; excluded_candidates: Array<{ reason: string; count: number }>; updated_at: string } | null;
  next_after_seq: number | null;
}

export async function getTaskHistory(repoId: string, taskId: string, afterSeq = 0, limit = 100): Promise<TaskHistoryPage> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/tasks/${taskId}/history?after_seq=${afterSeq}&limit=${limit}`), "GET task history");
  return (await res.json()) as TaskHistoryPage;
}

/// REQ-ARJ-001 / REQ-ARJ-004: the organization's detailed run journal -- on or off, how many days it is kept, and "delete journals".
export interface RunJournalSettings {
  enabled: boolean;
  retention_days: number;
}

export async function getRunJournalSettings(orgId: string): Promise<RunJournalSettings> {
  const res = await expectOk(await apiFetch(`/orgs/${orgId}/agent-run-journal`), "GET run journal settings");
  return (await res.json()) as RunJournalSettings;
}

export async function putRunJournalSettings(orgId: string, settings: RunJournalSettings): Promise<RunJournalSettings> {
  const res = await expectOk(await apiMutate(`/orgs/${orgId}/agent-run-journal`, "PUT", settings), "PUT run journal settings");
  return (await res.json()) as RunJournalSettings;
}

/// Removes every journal entry of every run of the organization, bodies and index; the runs stay. Returns how many entries went.
export async function deleteRunJournals(orgId: string): Promise<number> {
  const res = await expectOk(await apiMutate(`/orgs/${orgId}/agent-run-journal/entries`, "DELETE"), "DELETE run journals");
  return ((await res.json()) as { deleted: number }).deleted;
}

/// A runtime parameter as the generic editor sees it: key, human name, description, type, bounds and value.
export interface DynamicParameter {
  key: string;
  display_name: string;
  description: string;
  kind: "integer" | "boolean" | "text";
  value: unknown;
  default_value: unknown;
  minimum: number | null;
  maximum: number | null;
}

export async function getDynamicParameters(orgId: string): Promise<DynamicParameter[]> {
  const res = await expectOk(await apiFetch(`/orgs/${orgId}/dynamic-parameters`), "GET dynamic parameters");
  return (await res.json()) as DynamicParameter[];
}

export async function putDynamicParameter(orgId: string, key: string, value: unknown): Promise<DynamicParameter> {
  const res = await expectOk(await apiMutate(`/orgs/${orgId}/dynamic-parameters/${encodeURIComponent(key)}`, "PUT", { value }), "PUT dynamic parameter");
  return (await res.json()) as DynamicParameter;
}

export async function listAgentRunFeedback(repoId: string, runId: string): Promise<AgentRunFeedbackEvent[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/agent-runs/${runId}/feedback`), "GET agent run feedback");
  return (await res.json()) as AgentRunFeedbackEvent[];
}

export async function listAgentRunPolicyEvaluations(repoId: string, runId: string): Promise<AgentRunPolicyEvaluation[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/agent-runs/${runId}/policy-evaluations`), "GET agent run policy evaluations");
  return (await res.json()) as AgentRunPolicyEvaluation[];
}

/// `POST /repos/{id}/agent-runs/{run_id}/policy-approvals` -- a human-only
/// credential approves one `human_gate`/`escalate` policy evaluation on
/// that run, unblocking its retried action. `repo-scoped-agent-path-
/// policy` task 1.5 (REQ-AEP-003): the typed client for what used to be a
/// hand-typed DevTools `fetch()`.
export async function approveAgentRunPolicy(repoId: string, runId: string, policyEvaluationId: string, reason?: string): Promise<void> {
  await expectOk(
    await apiMutate(`/repos/${repoId}/agent-runs/${runId}/policy-approvals`, "POST", { policy_evaluation_id: policyEvaluationId, reason }),
    "POST agent run policy approval",
  );
}

/// `GET /repos/{id}/agent-runs/policy-evaluations/pending` -- every
/// `human_gate`/`escalate` evaluation across this repository's Agent Runs
/// with no matching approval yet, oldest first.
export async function listPendingAgentRunPolicyEvaluations(repoId: string): Promise<PendingAgentRunPolicyEvaluation[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/agent-runs/policy-evaluations/pending`), "GET pending agent run policy evaluations");
  return (await res.json()) as PendingAgentRunPolicyEvaluation[];
}

/// `GET /repos/{id}/agent-run-path-policy` -- requires `read` on the repo.
export async function getAgentRunPathPolicy(repoId: string): Promise<AgentRunPathPolicy> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/agent-run-path-policy`), "GET agent run path policy");
  return (await res.json()) as AgentRunPathPolicy;
}

/// `PUT /repos/{id}/agent-run-path-policy` -- requires `admin` on the repo.
/// `allowedPathGlobs` must be non-empty (the server rejects an empty list).
/// S4 `agent-autonomy-policy`: effective inherited mode and its source.
export async function getAgentAutonomyPolicy(repoId: string): Promise<AgentAutonomyPolicy> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/agent-autonomy-policy`), "GET agent autonomy policy");
  return (await res.json()) as AgentAutonomyPolicy;
}

/// `PUT /repos/{id}/agent-autonomy-policy` -- requires `admin` on the repo; agent tokens are refused.
export async function setAgentAutonomyPolicy(repoId: string, mode: AgentAutonomyMode, mandatory = false): Promise<AgentAutonomyPolicy> {
  const res = await expectOk(await apiMutate(`/repos/${repoId}/agent-autonomy-policy`, "PUT", { mode, mandatory }), "PUT agent autonomy policy");
  return (await res.json()) as AgentAutonomyPolicy;
}

export async function clearAgentAutonomyPolicy(repoId: string): Promise<AgentAutonomyPolicy> {
  const res = await expectOk(await apiMutate(`/repos/${repoId}/agent-autonomy-policy`, "DELETE"), "DELETE agent autonomy policy");
  return (await res.json()) as AgentAutonomyPolicy;
}

export async function setAgentRunPathPolicy(repoId: string, allowedPathGlobs: string[]): Promise<AgentRunPathPolicy> {
  const res = await apiMutate(`/repos/${repoId}/agent-run-path-policy`, "PUT", { allowed_path_globs: allowedPathGlobs });
  await expectOk(res, "PUT agent run path policy");
  return (await res.json()) as AgentRunPathPolicy;
}

/// `DELETE /repos/{id}/agent-run-path-policy` -- requires `admin` on the
/// repo. Reverts this repository to the nearest organization/deployment
/// default.
export async function clearAgentRunPathPolicy(repoId: string): Promise<void> {
  await expectOk(await apiMutate(`/repos/${repoId}/agent-run-path-policy`, "DELETE"), "DELETE agent run path policy");
}

/// Repo action-budget settings. Reads require repository read access; mutations
/// require repository admin access. Null values inherit deployment defaults.
export async function getAgentRunActionBudget(repoId: string): Promise<AgentRunActionBudget> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/agent-run-action-budget`), "GET agent run action budget");
  return (await res.json()) as AgentRunActionBudget;
}

export async function setAgentRunActionBudget(
  repoId: string,
  overrides: Pick<AgentRunActionBudget, "low_actions" | "medium_actions" | "high_actions">,
): Promise<AgentRunActionBudget> {
  const res = await apiMutate(`/repos/${repoId}/agent-run-action-budget`, "PUT", overrides);
  await expectOk(res, "PUT agent run action budget");
  return (await res.json()) as AgentRunActionBudget;
}

export async function clearAgentRunActionBudget(repoId: string): Promise<void> {
  await expectOk(await apiMutate(`/repos/${repoId}/agent-run-action-budget`, "DELETE"), "DELETE agent run action budget");
}

export interface ValidationAutostart {
  repo_id: string;
  enabled: boolean;
  image: string | null;
}

export async function getValidationAutostart(repoId: string): Promise<ValidationAutostart> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/validation-autostart`), "GET validation autostart");
  return (await res.json()) as ValidationAutostart;
}

export async function setValidationAutostart(repoId: string, setting: { enabled: boolean; image: string | null }): Promise<ValidationAutostart> {
  const res = await expectOk(await apiMutate(`/repos/${repoId}/validation-autostart`, "PUT", setting), "PUT validation autostart");
  return (await res.json()) as ValidationAutostart;
}

export async function getAgentRunContextPack(repoId: string, runId: string): Promise<ContextPackInfo> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/agent-runs/${runId}/context-pack`), "GET agent context pack");
  return (await res.json()) as ContextPackInfo;
}

/// `GET /ssh-keys` (P3-6) -- the caller's own keys, including revoked
/// ones (`ssh_keys.rs`'s own doc), scoped by the Bearer token's subject
/// server-side.
export async function listSshKeys(): Promise<SshKeyInfo[]> {
  const res = await expectOk(await apiFetch("/ssh-keys"), "GET ssh keys");
  return (await res.json()) as SshKeyInfo[];
}

/// `POST /ssh-keys` -- `publicKeyOpenssh` is a full `"ssh-ed25519 AAAA... comment"`
/// line; the fingerprint is always derived server-side, never taken from
/// the client.
export async function registerSshKey(name: string, publicKeyOpenssh: string): Promise<SshKeyInfo> {
  const res = await apiMutate("/ssh-keys", "POST", { name, public_key_openssh: publicKeyOpenssh });
  await expectOk(res, "POST ssh key");
  return (await res.json()) as SshKeyInfo;
}

/// `DELETE /ssh-keys/{id}` -- immediate, no cache/TTL delay (`ssh_keys.rs`'s
/// own doc): a revoked key stops authenticating on its very next attempt.
export async function revokeSshKey(id: string): Promise<void> {
  await expectOk(await apiMutate(`/ssh-keys/${id}`, "DELETE"), "DELETE ssh key");
}

/// `GET /repos/{id}/webhooks` (UI-12) -- requires `admin` on the repo,
/// same gate every other webhook route below needs (`webhooks.rs`'s own
/// `authorize`).
export async function listWebhooks(repoId: string): Promise<WebhookConfigInfo[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/webhooks`), "GET webhooks");
  return (await res.json()) as WebhookConfigInfo[];
}

/// `POST /repos/{id}/webhooks` -- `secret` is the raw HMAC signing key,
/// accepted exactly once and never returned (`webhooks.rs`'s own doc).
/// `transformWasmBase64` is UI-12's own out-of-scope input (no upload UI
/// yet) -- always omitted from here. `events` omitted (the default,
/// `["push"]`) when not given -- task-webhooks (REQ-TWH-001).
export async function createWebhook(repoId: string, url: string, secret: string, events?: WebhookEventType[]): Promise<WebhookConfigInfo> {
  const res = await apiMutate(`/repos/${repoId}/webhooks`, "POST", { url, secret, ...(events ? { events } : {}) });
  await expectOk(res, "POST webhook");
  return (await res.json()) as WebhookConfigInfo;
}

/// `DELETE /repos/{id}/webhooks/{webhook_id}` -- `RoleBindingsPanel`'s
/// own precedent (`deleteRoleBinding`), not `RepoMirrorsPage` (which has
/// no delete route at all).
export async function deleteWebhook(repoId: string, webhookId: string): Promise<void> {
  await expectOk(await apiMutate(`/repos/${repoId}/webhooks/${webhookId}`, "DELETE"), "DELETE webhook");
}

/// `GET /repos/{id}/webhooks/{webhook_id}/deliveries` -- newest first,
/// same keyset-pagination shape as `GET /audit-events`; UI-12 only ever
/// requests the first page (no "load more" yet).
export async function listWebhookDeliveries(repoId: string, webhookId: string): Promise<WebhookDeliveryInfo[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/webhooks/${webhookId}/deliveries`), "GET webhook deliveries");
  return (await res.json()) as WebhookDeliveryInfo[];
}

/// `PATCH /repos/{id}/webhooks/{webhook_id}` (UI-13, `NF-13`) -- URL and
/// (task-webhooks, REQ-TWH-001) event subscription; the signing secret
/// has its own dedicated rotation call below. `events` omitted leaves
/// the existing subscription untouched (`webhooks.rs`'s own `COALESCE`).
export async function patchWebhook(repoId: string, webhookId: string, url: string, events?: WebhookEventType[]): Promise<WebhookConfigInfo> {
  const res = await apiMutate(`/repos/${repoId}/webhooks/${webhookId}`, "PATCH", { url, ...(events ? { events } : {}) });
  await expectOk(res, "PATCH webhook");
  return (await res.json()) as WebhookConfigInfo;
}

/// `POST /repos/{id}/webhooks/{webhook_id}/rotate-secret` (UI-13,
/// `NF-13`) -- rotates the signing secret **in place**: the old
/// delete-and-recreate workaround this replaces would `CASCADE`-destroy
/// the entire delivery log (`webhooks.rs`'s own doc), which is exactly
/// why the plan sequences this action first among the three.
export async function rotateWebhookSecret(repoId: string, webhookId: string, secret: string): Promise<WebhookConfigInfo> {
  const res = await apiMutate(`/repos/${repoId}/webhooks/${webhookId}/rotate-secret`, "POST", { secret });
  await expectOk(res, "POST rotate webhook secret");
  return (await res.json()) as WebhookConfigInfo;
}

/// `POST /repos/{id}/webhooks/{webhook_id}/deliveries/{delivery_id}/redeliver`
/// (UI-13, `NF-13`) -- re-sends a past delivery on demand over the same
/// signing/transform path the automatic pipeline uses, updating the same
/// delivery row in place (never a new one).
export async function redeliverWebhookDelivery(repoId: string, webhookId: string, deliveryId: string): Promise<WebhookDeliveryInfo> {
  const res = await apiMutate(`/repos/${repoId}/webhooks/${webhookId}/deliveries/${deliveryId}/redeliver`, "POST");
  await expectOk(res, "POST redeliver webhook delivery");
  return (await res.json()) as WebhookDeliveryInfo;
}

/// UI-16: one listed personal access token (`pats.rs`). `repo_ids`/
/// `path_globs`/`tool_allowlist` are only ever non-null for a scoped
/// agent grant -- `null`/absent on each means no restriction on that
/// axis, the same convention `POST /pats`'s own request body uses.
export interface PatInfo {
  id: string;
  name: string;
  kind: "human" | "agent";
  created_at: string;
  expires_at?: string;
  /// Absent/undefined for an active token -- `listPats` intentionally
  /// still returns revoked ones (an audit trail, not just "my active
  /// grants"), so this is the only way to tell them apart.
  revoked_at?: string;
  repo_ids?: string[];
  path_globs?: string[];
  tool_allowlist?: string[];
  agent_run_id?: string;
}

export interface PatPage {
  items: PatInfo[];
  next_cursor?: string;
}

/// `GET /pats` -- bounded, owner-scoped server-side source/search/cursor query.
export async function listPats(options: { source?: "all" | "human" | "agent_run"; search?: string; limit?: number; cursor?: string } = {}): Promise<PatPage> {
  const params = new URLSearchParams();
  if (options.source) params.set("source", options.source);
  if (options.search) params.set("search", options.search);
  if (options.limit !== undefined) params.set("limit", String(options.limit));
  if (options.cursor) params.set("cursor", options.cursor);
  const query = params.toString();
  const suffix = query ? `?${query}` : "";
  const res = await expectOk(await apiFetch(`/pats${suffix}`), "GET /pats");
  return (await res.json()) as PatPage;
}

/// `POST /pats` (NF-10, scope fields NF-20) -- `repoIds`/`pathGlobs`/
/// `toolAllowlist` are only ever sent for `kind: "agent"`; the backend
/// itself 400s if any is present alongside `kind: "human"`. Returns the
/// full `pat_<id>_<secret>` token, shown to the caller exactly once --
/// nothing that could reconstruct it is ever returned again.
export async function createPat(
  name: string,
  kind: "human" | "agent",
  expiresAt?: string,
  repoIds?: string[],
  pathGlobs?: string[],
  toolAllowlist?: string[],
): Promise<{ id: string; token: string }> {
  const res = await apiMutate("/pats", "POST", {
    name,
    kind,
    expires_at: expiresAt,
    repo_ids: repoIds,
    path_globs: pathGlobs,
    tool_allowlist: toolAllowlist,
  });
  await expectOk(res, "POST /pats");
  return (await res.json()) as { id: string; token: string };
}

/// `DELETE /pats/{id}` -- immediate, no cache/TTL delay, the same
/// "a revoked credential stops authenticating on its very next attempt"
/// contract `revokeSshKey` already has.
export async function revokePat(id: string): Promise<void> {
  await expectOk(await apiMutate(`/pats/${id}`, "DELETE"), "DELETE pat");
}

/// Owner-scoped retention for revoked Agent Run grants. The server persists
/// this setting independently from the audit archive retention policy.
export async function getAgentRunGrantRetention(): Promise<{ retention_days: number }> {
  const res = await expectOk(await apiFetch("/pats/agent-run-retention"), "GET Agent Run grant retention");
  return (await res.json()) as { retention_days: number };
}

export async function setAgentRunGrantRetention(days: number): Promise<{ retention_days: number }> {
  const res = await apiMutate("/pats/agent-run-retention", "PUT", { retention_days: days });
  await expectOk(res, "PUT Agent Run grant retention");
  return (await res.json()) as { retention_days: number };
}

/// UI-16: one registered MCP tool (`agent_tools.rs`, NF-20) -- a real,
/// macro-maintained enumeration, never a hand-maintained frontend array
/// (that module's own doc: a missing tool here would be a silent
/// allowlist gap, not a cosmetic one).
export interface AgentToolInfo {
  name: string;
  description?: string;
  /// The tool's argument JSON Schema (MCP `tools/list`'s `inputSchema`).
  /// The agent guide renders each tool's parameters from this.
  input_schema: JsonSchemaObject;
}

/// The subset of JSON Schema the agent guide reads to render a tool's
/// parameters -- an object schema with named properties.
export interface JsonSchemaObject {
  type?: string;
  properties?: Record<string, JsonSchemaProperty>;
  required?: string[];
}

export interface JsonSchemaProperty {
  type?: string | string[];
  description?: string;
  enum?: unknown[];
  default?: unknown;
  format?: string;
  items?: JsonSchemaProperty;
  anyOf?: JsonSchemaProperty[];
}

/// `GET /agent-tools` (NF-20).
export async function listAgentTools(): Promise<AgentToolInfo[]> {
  const res = await expectOk(await apiFetch("/agent-tools"), "GET /agent-tools");
  return (await res.json()) as AgentToolInfo[];
}

/// Task 8b (phase 8a-7's own read route, `GET /repos/{id}/architecture`).
/// `visible: false` means `repo`/`path_glob` were redacted server-side
/// (plan §8.10) — the element itself, and the fact that it has *a*
/// binding, still shows; only the specific repo it points at is hidden.
export interface ArchitectureBindingInfo {
  visible: boolean;
  repo: string | null;
  path_glob: string | null;
}

export interface ArchitectureElementInfo {
  stable_id: string | null;
  name: string;
  kind: "system" | "container" | "component" | "external_system";
  parent: string | null;
  bindings: ArchitectureBindingInfo[];
}

export interface ArchitectureRelationInfo {
  from: string;
  to: string;
  kind: string | null;
  protocol: string | null;
  port: string | null;
  data: string | null;
}

/// Task 8g: a real, declared `environment_source` row for one stand.
/// `visible: false` means this source names a repo the caller can't
/// read (the same redaction posture `ArchitectureBindingInfo` already
/// uses) -- `repo`/`path`/`dialect` still show, `last_import_error`
/// does not (it can leak content shape). `editable` is only ever true
/// for a same-repo source (v1 scope) -- see `proposeSourceEdit`.
export interface ArchitectureSourceInfo {
  path: string;
  dialect: string;
  layer_index: number;
  git_ref: string | null;
  source_sha?: string | null;
  repo: string | null;
  visible: boolean;
  editable: boolean;
  last_import_error: string | null;
}

export interface ArchitectureEnvironmentInfo {
  name: string;
  sources: ArchitectureSourceInfo[];
  deployment: ArchitectureDeploymentBindingInfo | null;
}

export interface ArchitectureDeploymentParameterInfo {
  name: string;
  type: string;
  required: boolean;
}

export interface ArchitectureDeploymentBindingInfo {
  source_ref: string;
  adapter: string;
  integration_ref: string | null;
  job: string | null;
  secret_refs: string[];
  parameters: ArchitectureDeploymentParameterInfo[];
  status_endpoint: string | null;
  logs_endpoint: string | null;
  result_policy: { required_checks: string[] } | null;
}

/// Matches `ArchitectureDiagramNode` (`components/ArchitectureDiagram.tsx`)
/// plus `element_name`, the join key back to `ArchitectureElementInfo`
/// a clicked node scrolls to.
export interface ArchitectureDiagramNodeInfo {
  id: string;
  href: string;
  element_name: string;
}

export interface ArchitectureInfo {
  source_sha: string;
  line_ref?: string;
  parse_error: string | null;
  elements: ArchitectureElementInfo[];
  relations: ArchitectureRelationInfo[];
  diagram: { mermaid_source: string; nodes: ArchitectureDiagramNodeInfo[] };
  environments: ArchitectureEnvironmentInfo[];
}

/// A `NotFound` (with the backend's own real reason text) on a 404 --
/// same "a repo that never declared `architecture.yaml` is a normal
/// state, not an error" contract `getTree`/`getBlob` already follow.
export async function getArchitecture(repoId: string, lineRef?: string | null): Promise<ArchitectureInfo | NotFound> {
  const query = lineRef ? `?ref=${encodeURIComponent(lineRef)}` : "";
  const res = await apiFetch(`/repos/${repoId}/architecture${query}`);
  if (res.status === 404) return { reason: (await res.text().catch(() => "")) || "this repository has never declared an architecture.yaml" };
  await expectOk(res, "GET architecture");
  return (await res.json()) as ArchitectureInfo;
}

export interface ProposeArchitectureEditResult {
  mr_id: string;
  branch: string;
  commit: string;
}

/// `POST /repos/{id}/architecture/edits` (task 8b). `sourceSha` is a CAS
/// anchor — pass `ArchitectureInfo.source_sha` exactly as it was when
/// the edit was loaded; the backend 409s (a real, readable message, not
/// a generic one) if the default branch moved since. `expectOk` surfaces
/// that message as-is through `Error`, so a caller only needs
/// `catch (e) { setError(String(e)); }`, the same pattern every other
/// mutating call in this file already uses.
export async function proposeArchitectureEdit(
  repoId: string,
  args: { sourceSha: string; targetRef?: string | null; content: string; branch: string; title: string; description?: string },
): Promise<ProposeArchitectureEditResult> {
  const res = await apiMutate(`/repos/${repoId}/architecture/edits`, "POST", {
    source_sha: args.sourceSha,
    target_ref: args.targetRef ?? null,
    content: args.content,
    branch: args.branch,
    title: args.title,
    description: args.description ?? "",
  });
  await expectOk(res, "POST architecture edit");
  return (await res.json()) as ProposeArchitectureEditResult;
}

/// `POST /repos/{id}/architecture/sources/edit` (task 8g) -- same shape
/// and CAS contract as `proposeArchitectureEdit`, generalized to any
/// same-repo declared `environment_source` path (the backend refuses a
/// `path` that isn't one of this repo's own declared sources).
export async function proposeSourceEdit(
  repoId: string,
  args: { sourceSha: string; targetRef?: string | null; path: string; content: string; branch: string; title: string; description?: string },
): Promise<ProposeArchitectureEditResult> {
  const res = await apiMutate(`/repos/${repoId}/architecture/sources/edit`, "POST", {
    source_sha: args.sourceSha,
    target_ref: args.targetRef ?? null,
    path: args.path,
    content: args.content,
    branch: args.branch,
    title: args.title,
    description: args.description ?? "",
  });
  await expectOk(res, "POST source edit");
  return (await res.json()) as ProposeArchitectureEditResult;
}

/// Task 9a-5/9a-7 (`apps/server/src/spec_api.rs`) -- the OpenSpec
/// projection of a repository's `openspec/specs/` tree.
///
/// `FindingKind` values mirror `crates/spec::parser::FindingKind`'s own
/// `#[serde(rename_all = "snake_case")]` wire form exactly (never
/// retyped/duplicated beyond this literal union, per the "test/type
/// exercises the artifact, not a copy" spirit -- there is nothing to
/// desync here since this *is* the wire contract).
export type SpecFindingKind = "missing_id" | "misplaced_id" | "malformed_id";

export interface SpecFindingInfo {
  kind: SpecFindingKind;
  requirement: string | null;
  detail: string;
}

export interface SpecCapabilitySummaryInfo {
  key: string;
  title: string | null;
  purpose: string | null;
  requirement_count: number;
}

/// `last_good_sha: null` means this repository has never had a
/// successful import -- `capabilities`/`findings` are then necessarily
/// empty (nothing ever parsed). `parse_error` set alongside a non-null
/// `last_good_sha` is the "degrade but stay visible" case (`spec_api.rs`'s
/// own module doc): the projection below is `last_good_sha`'s content,
/// not `source_sha`'s -- the UI must show both shas, not just one, or a
/// broken push looks like it did nothing.
export interface SpecInfo {
  source_sha: string;
  line_ref?: string;
  last_good_sha: string | null;
  parse_error: string | null;
  scope: "SYSTEM" | "REPOSITORY";
  system_id: string | null;
  /// Which repository's `openspec/specs/` this projection was read from.
  /// For an implementation repository inside a System this is the System's
  /// SPEC repository, not the requested one (REQ-AGENT-SDD-021). Optional
  /// so the page still works against a server from before this field
  /// existed (a rolling deployment): absent means "own tree".
  source_repo_id?: string;
  /// `"own"`, `"system"`, or `"own_system_has_no_spec"` -- see
  /// `spec::SpecResolution`. The last one means the repository's own tree is
  /// a temporary fallback because the System has no imported projection yet.
  resolution?: "own" | "system" | "own_system_has_no_spec";
  /// The System involved in the choice: whose projection is shown, or whose
  /// specification is still missing. Absent when `resolution` is `"own"`.
  resolution_system_id?: string | null;
  /// True when this repository still has its own `openspec/specs/` but the
  /// answer came from the System's SPEC repository. Only then may the page
  /// say the local tree is not used. Absent on an older server.
  requested_repo_has_own_projection?: boolean;
  /// system_id/scope are a snapshot from the last successful push, not a
  /// live join -- true means this repository's System registration has
  /// changed since then and a fresh push would report a different
  /// system_id/change history than what is shown here (2026-09-10).
  system_registration_out_of_date: boolean;
  capabilities: SpecCapabilitySummaryInfo[];
  findings: SpecFindingInfo[];
}

export interface SpecStatusInfo {
  status: "empty" | "pending" | "ready" | "error";
  current_sha: string | null;
  source_sha: string | null;
  last_good_sha: string | null;
  parse_error: string | null;
}

export interface SpecScenarioInfo {
  name: string;
  text: string;
}

/// `is_stable: false` means `id` is a provisional `PROV-<CAPABILITY>-<NAME>`
/// key synthesized because nobody has allocated a real `REQ-...` id for
/// this requirement yet (`POST /systems/{id}/spec/requirement-ids`) --
/// never render it as though it were a stable id.
export interface SpecRequirementInfo {
  id: string;
  is_stable: boolean;
  name: string;
  text: string;
  scenarios: SpecScenarioInfo[];
}

export interface SpecCapabilityInfo {
  key: string;
  title: string | null;
  purpose: string | null;
  requirements: SpecRequirementInfo[];
}

/// System-level OpenSpec change projection (`GET /systems/{id}/spec/changes`).
/// The repository specification page uses the `system_id` carried by its
/// current projection to load this history without making the repository
/// page pretend that a multi-repository change belongs to one repo only.
export interface SpecChangeSummaryInfo {
  source_repo_id: string;
  slug: string;
  title: string | null;
  created_from_sha: string;
  archived_at: string | null;
  delta_count: number;
  task_count: number;
  /// Optional for rolling deployments: an older server still returns the
  /// original summary shape, in which case the UI must not guess progress.
  completed_task_count?: number;
  catalog_origin?: "inherited" | "line";
}

export interface SpecChangeDeltaInfo {
  capability_key: string;
  requirement_key: string;
  operation: "ADDED" | "MODIFIED" | "REMOVED" | string;
  name: string;
  text: string;
}

/// Fields read from a `tasks.md` line by the server (REQ-SVW-001). All optional:
/// an older server does not send them, and the page falls back to `text`.
export interface SpecTaskFields {
  description?: string;
  /// The model the line declares -- a claim in text, not the model that ran.
  model?: string;
  model_note?: string;
  requirements?: string[];
  depends_on?: string[];
  evidence?: string[];
  proof?: string;
  trap?: string;
}

export interface SpecChangeTaskInfo extends SpecTaskFields {
  section: string | null;
  number: string | null;
  text: string;
  done: boolean;
  /// The real `spec_change_task` row id once this line has been read back
  /// from the store (absent only for output the pure markdown parser
  /// produces on its own, which this REST response never is) -- joins
  /// against `SpecChangeAdoptedTask.spec_change_task_id` below to fold the
  /// real per-repository agent-task status into this same checklist line.
  id?: string;
}

export interface SpecRepositoryChangeInfo {
  id: string;
  spec_change_id: string;
  repo_id: string;
  status: string;
}

export interface SpecChangeSnapshotInfo {
  spec_change_id: string;
  repo_id: string;
  base_sha: string;
  taken_at: string;
}

/// One coordinated agent workspace opened against a change (task 1.5,
/// `openspec/changes/cross-repo-change-set`). There may be several for one
/// change -- a retry, a different agent, reopened work.
export interface SpecChangeWorkspaceInfo {
  id: string;
  workspace_key: string;
  branch_prefix: string;
  /// Branch-creation status only ("CREATING"/"READY"/"PARTIAL"/"FAILED").
  status: string;
  /// Whether this set can be merged, computed on every read from the merge
  /// requests and the real Merge Gate — never stored:
  /// "MERGED" | "PARTIALLY_MERGED" | "BLOCKED" | "READY". Optional for the
  /// same rolling-deployment reason as `workspaces` itself: a server built
  /// before task 1.3 returns a workspace with no readiness at all.
  readiness?: string;
  /// The repositories keeping the set from being merged, named rather than
  /// counted.
  outstanding?: SpecChangeOutstandingRepositoryInfo[];
  repositories: SpecChangeWorkspaceRepositoryInfo[];
}

export interface SpecChangeOutstandingRepositoryInfo {
  repo_id: string;
  /// "NO_MERGE_REQUEST" | "CLOSED" | "BLOCKED".
  state: string;
  /// The Merge Gate's own reasons, verbatim, including a failing check's
  /// context.
  reasons: string[];
}

export interface SpecChangeWorkspaceRepositoryInfo {
  repo_id: string;
  repository_change_id: string;
  branch_name: string;
  branch_status: string;
  branch_error: string | null;
  merge_request_id: string | null;
  mr_status: string | null;
  mr_error: string | null;
  /// Read live from the merge request itself, never cached -- present only
  /// once `merge_request_id` is set.
  merge_request_target_repo_id: string | null;
  merge_request_target_branch: string | null;
  merge_request_status: string | null;
  stacked_on_mr_id: string | null;
}

export interface SpecChangeInfo extends SpecChangeSummaryInfo {
  proposal: string | null;
  deltas: SpecChangeDeltaInfo[];
  tasks: SpecChangeTaskInfo[];
  scope: string[];
  repository_changes: SpecRepositoryChangeInfo[];
  snapshots: SpecChangeSnapshotInfo[];
  /// Optional for rolling deployments: an older server predates task 1.5
  /// and returns the original shape without this field at all (the exact
  /// scenario a stale-but-still-running backend hits) -- the UI must
  /// degrade to "no workspaces known" rather than crash.
  workspaces?: SpecChangeWorkspaceInfo[];
  source_sha?: string;
  line_ref?: string;
}

/// A `NotFound` (with the backend's own real reason text) on a 404 --
/// same "a repo that never declared this tree is a normal state, not an
/// error" contract `getArchitecture`/`getTree`/`getBlob` already follow.
export async function getSpec(repoId: string, lineRef?: string | null): Promise<SpecInfo | NotFound> {
  const query = lineRef ? `?ref=${encodeURIComponent(lineRef)}` : "";
  const res = await apiFetch(`/repos/${repoId}/spec${query}`);
  if (res.status === 404) return { reason: (await res.text().catch(() => "")) || "this repository has never declared an openspec/specs/ tree" };
  await expectOk(res, "GET spec");
  return (await res.json()) as SpecInfo;
}

export type ProductProcessTrack = "discovery" | "delivery";
export type ProductProcessAdapter = "discussion_intent" | "approved_specification" | "task_plan" | "managed_coding_chain" | "checks" | "dev_verification" | "review" | "human_acceptance_archive";
export type ProductProcessExecutionMode = "observation" | "controller_driven";
export type ProductProcessExecutionBackend = "kubernetes_job" | "jenkins" | "external";
export interface ProductProcessSkillsetBinding {
  skillset: string;
  version: number;
}
export interface ProductProcessAgentBinding {
  profile_id: string;
  profile_version?: number;
  backend: ProductProcessExecutionBackend;
  skillsets?: ProductProcessSkillsetBinding[];
}
export type ProductProcessJoin = "all" | "any";
export type ProductProcessGate = "none" | "specification_approved" | "checks_passed" | "dev_verified" | "review_resolved" | "human_acceptance" | "archived";
export type ProductProcessCondition = "always" | "specification_approved" | "checks_passed" | "dev_verified" | "review_resolved" | "human_acceptance" | "archived" | "rework_requested";

export interface ProductProcessStage {
  id: string;
  track: ProductProcessTrack;
  adapter: ProductProcessAdapter;
  role: string;
  before_skills?: ProductProcessSkillsetBinding[];
  after_skills?: ProductProcessSkillsetBinding[];
  agent?: ProductProcessAgentBinding;
  inputs: string[];
  outputs: string[];
  join: ProductProcessJoin;
  gate: ProductProcessGate;
}

export interface ProductProcessTransition {
  id: string;
  from: string;
  to: string;
  kind: "forward" | "rework";
  condition: ProductProcessCondition;
  human_decision?: "specification_rework" | "review_rework";
}

export interface ProductProcessDefinition {
  schema_version: number;
  slug: string;
  source_sha: string;
  content_sha: string;
  document: {
    schema_version: number;
    execution_mode?: ProductProcessExecutionMode;
    slug: string;
    name: string;
    description?: string;
    entry_stage: string;
    stages: ProductProcessStage[];
    transitions: ProductProcessTransition[];
  };
}

export async function getProductProcesses(repoId: string): Promise<ProductProcessDefinition[]> {
  const res = await apiFetch(`/repos/${repoId}/product-processes`);
  await expectOk(res, "GET product processes");
  return (await res.json()) as ProductProcessDefinition[];
}

export interface ProductProcessExecution {
  id: string;
  repo_id: string;
  repository_change_id: string;
  process_slug: string;
  definition_sha: string;
  content_sha: string;
  schema_version: number;
  execution_mode: ProductProcessExecutionMode;
  definition: ProductProcessDefinition["document"];
  current_stage_id: string;
  status: string;
  revision: number;
  started_by: string;
  created_at: string;
  git_source_sha: string | null;
  git_change_slug: string | null;
  conversation_session_id: string | null;
  source_conversation_session_id: string | null;
  explore_task_id: string | null;
  resolved_profile_id: string | null;
  resolved_profile_version: number | null;
  resolved_skillsets: ProductProcessPinnedSkillset[];
  phase_invocations: ProductProcessPhaseInvocation[];
  discovery_results: ProductProcessDiscoveryResult[];
  delivery_stages: ProductProcessDeliveryStage[];
  history: { event_type: string; from_status: string; to_status: string; reason: string; actor_subject: string; created_at: string }[];
}

export interface ProductProcessPinnedSkillset {
  entity_id: string;
  skillset: string;
  version: number;
  content_hash: string;
  content: Record<string, unknown>;
}

export interface ProductProcessPhaseInvocation {
  id: string;
  stage_id: string;
  visit_number: number;
  phase: "before" | "main" | "after";
  phase_order: number;
  attempt_number: number;
  status: string;
  resolved_profile_id: string | null;
  resolved_profile_version: number | null;
  resolved_skillsets: ProductProcessPinnedSkillset[];
  input: Record<string, unknown>;
  result: Record<string, unknown> | null;
  agent_task_id: string | null;
  agent_run_id: string | null;
  reason: string;
  started_at: string | null;
  finished_at: string | null;
  created_at: string;
  updated_at: string;
}

export interface ProductProcessStageVisit {
  visit_number: number;
  event_number: number;
  event_type: string;
  from_state: string | null;
  state: string;
  reason: string;
  source_kind: string;
  source_ref: string | null;
  occurred_at: string;
}

export interface ProductProcessDeliveryStage {
  stage_id: string;
  adapter: string;
  state: string;
  reason: string;
  visits: ProductProcessStageVisit[];
  tasks: { id: string; title: string; status: string }[];
  attempts: {
    id: string;
    task_id: string;
    parent_run_id: string | null;
    status: string;
    outcome: string | null;
    summary: string | null;
    failure_class: string | null;
    created_at: string;
  }[];
  checkpoints: { id: string; run_id: string; task_id: string; state: string; manifest_hash: string; created_at: string }[];
  artifacts: { id: string; task_id: string | null; commit_sha: string | null; merge_request_id: string | null; action: string }[];
  checks: { id: string; sha: string; context: string; status: string; conclusion: string | null; target_url: string | null }[];
  dev_verifications: {
    id: string;
    environment: string;
    status: string;
    desired_versions: unknown;
    actual_versions: unknown;
    evidence: unknown;
  }[];
}

export type ProductProcessDiscoverySource =
  | { kind: "git_document"; sha: string; path: string }
  | { kind: "conversation_event"; session_id: string; event_id: string }
  | { kind: "dev_verification"; session_id: string };

export interface ProductProcessDiscoveryResult {
  id: string;
  execution_id: string;
  stage_id: string;
  output: string;
  outcome: "positive" | "negative" | "unknown";
  summary: string;
  reason: string | null;
  intent_sha: string | null;
  spec_sha: string;
  sources: ProductProcessDiscoverySource[];
  recorded_by: string;
  source_run_id: string | null;
  visit_number: number | null;
  created_at: string;
}

export async function listProductProcessExecutions(repoId: string, changeId: string): Promise<ProductProcessExecution[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/changes/${changeId}/product-process-executions`), "GET product-process executions");
  return (await res.json()) as ProductProcessExecution[];
}

export type { ChangeReleaseExplanation } from "@/components/change/releaseSummary";

/** Why a change is merged and allowed, in one answer (release-why-allowed). */
export async function getChangeReleaseExplanation(repoId: string, changeId: string): Promise<import("@/components/change/releaseSummary").ChangeReleaseExplanation> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/changes/${changeId}/release-explanation`), "GET change release explanation");
  return (await res.json()) as import("@/components/change/releaseSummary").ChangeReleaseExplanation;
}

export async function startProductProcessExecution(
  repoId: string,
  changeId: string,
  processSlug: string,
  idempotencyKey: string,
  gitDiscovery?: { session_id?: string; source_conversation_session_id?: string; source_sha: string; instruction: string },
): Promise<ProductProcessExecution> {
  const res = await apiMutate(`/repos/${repoId}/changes/${changeId}/product-process-executions`, "POST", {
    process_slug: processSlug,
    idempotency_key: idempotencyKey,
    ...gitDiscovery,
  });
  await expectOk(res, "POST product-process execution");
  return (await res.json()) as ProductProcessExecution;
}

export async function commandProductProcessExecution(
  repoId: string,
  changeId: string,
  executionId: string,
  request: { action: "pause" | "resume" | "cancel"; idempotency_key: string; expected_revision: number; reason: string },
): Promise<ProductProcessExecution> {
  const res = await apiMutate(`/repos/${repoId}/changes/${changeId}/product-process-executions/${executionId}/commands`, "POST", request);
  if (res.status !== 202) await expectOk(res, "POST product-process command");
  return (await res.json()) as ProductProcessExecution;
}

export async function attachTaskToProductProcessExecution(repoId: string, taskId: string, executionId: string): Promise<void> {
  const res = await apiMutate(`/repos/${repoId}/tasks/${taskId}/product-process-execution`, "POST", { execution_id: executionId });
  await expectOk(res, "POST task execution association");
}

export async function getSpecStatus(repoId: string): Promise<SpecStatusInfo> {
  const res = await apiFetch(`/repos/${repoId}/spec/status`);
  await expectOk(res, "GET spec status");
  return (await res.json()) as SpecStatusInfo;
}

/// `GET /repos/{id}/working-agreement` -- the same source and wording the
/// `get_working_agreement` MCP tool answers with, so the MCP setup page and
/// an agent see one agreement, not two copies (REQ-AGENT-SDD-032).
export interface WorkingAgreementProvenance {
  level: "repository" | "organization" | "deployment";
  channel: "file" | "platform";
  org_path: string | null;
}
export interface WorkingAgreementRule {
  artifact_type: string;
  text: string;
  source: WorkingAgreementProvenance;
}
export interface WorkingAgreementArtifactType {
  artifact_type: string;
  source: WorkingAgreementProvenance;
}
export interface WorkingAgreementInfo {
  context: string | null;
  context_source: WorkingAgreementProvenance | null;
  rule: WorkingAgreementRule | null;
  available_artifact_types: WorkingAgreementArtifactType[];
  has_agreement: boolean;
  incomplete_reason: string | null;
}

/// Human-readable "where this came from" label for a resolved slot.
export function workingAgreementProvenanceLabel(p: WorkingAgreementProvenance): string {
  const level = p.level === "organization" && p.org_path ? `organization (${p.org_path})` : p.level;
  return p.channel === "file" ? `${level}, openspec/config.yaml` : `${level}, platform setting`;
}

export async function getWorkingAgreement(repoId: string): Promise<WorkingAgreementInfo> {
  const res = await apiFetch(`/repos/${repoId}/working-agreement`);
  await expectOk(res, "GET working agreement");
  return (await res.json()) as WorkingAgreementInfo;
}

/// `GET /repos/{id}/spec/capabilities/{key}` -- the full requirement list
/// (with scenarios) for one capability, loaded lazily as each capability
/// is expanded rather than all at once with `getSpec`.
export async function getSpecCapability(repoId: string, key: string, lineRef?: string | null, sourceSha?: string | null): Promise<SpecCapabilityInfo | NotFound> {
  const params = new URLSearchParams();
  if (lineRef) params.set("ref", lineRef);
  if (sourceSha) params.set("source_sha", sourceSha);
  const query = params.size ? `?${params}` : "";
  const res = await apiFetch(`/repos/${repoId}/spec/capabilities/${encodeURIComponent(key)}${query}`);
  if (res.status === 404) return { reason: (await res.text().catch(() => "")) || "no such capability" };
  await expectOk(res, "GET spec capability");
  return (await res.json()) as SpecCapabilityInfo;
}

/// `GET /systems/{id}/spec/changes` -- the history projection is owned by a
/// System because one change can coordinate several implementation repos.
export async function getSpecChanges(systemId: string, lineRef?: string | null, sourceSha?: string | null): Promise<SpecChangeSummaryInfo[]> {
  const params = new URLSearchParams();
  if (lineRef) params.set("ref", lineRef);
  if (sourceSha) params.set("source_sha", sourceSha);
  const query = params.size ? `?${params}` : "";
  const res = await apiFetch(`/systems/${systemId}/spec/changes${query}`);
  await expectOk(res, "GET spec changes");
  return (await res.json()) as SpecChangeSummaryInfo[];
}

/// `GET /systems/{id}/spec/changes/{slug}` -- load one change lazily so the
/// history list stays small while expanded rows show the actual traceability.
export async function getSpecChange(systemId: string, slug: string, lineRef?: string | null, sourceSha?: string | null): Promise<SpecChangeInfo> {
  const params = new URLSearchParams();
  if (lineRef) params.set("ref", lineRef);
  if (sourceSha) params.set("source_sha", sourceSha);
  const query = params.size ? `?${params}` : "";
  const res = await apiFetch(`/systems/${systemId}/spec/changes/${encodeURIComponent(slug)}${query}`);
  await expectOk(res, "GET spec change");
  return (await res.json()) as SpecChangeInfo;
}

/// User-reported: "restore the history from a spec task -- agent actions,
/// the list of merge requests" had no answer anywhere in the app. This is
/// the adopted task queue (real `agent_task` rows, not the tasks.md
/// checklist `SpecChangeInfo.detail.tasks` already carries), grouped by
/// readable repository, each carrying its own `id` -- the same id
/// `AgentActivityPage`'s `?task=` filter (below) reads.
export interface SpecChangeAdoptedTask {
  id: string;
  title: string;
  status: string;
  claimed_by?: string;
  completed_at?: string;
  spec_change_task_id?: string;
  /// Number and fields of the `tasks.md` line (absent on an older server).
  number?: string;
  fields?: SpecTaskFields;
}

export interface SpecChangeRepositoryTasks {
  repo_id: string;
  repository_change_id: string;
  repository_change_status: string;
  tasks: SpecChangeAdoptedTask[];
}

export interface SpecChangeTasks {
  slug: string;
  repositories: SpecChangeRepositoryTasks[];
}

/// One verdict per `tasks.md` line (design D6): green = every check of the head commit of the task's newest
/// open Merge Request succeeded, red = at least one failed, none = no checks (or no Merge Request).
export interface SpecTaskVerdictInfo {
  number: string | null;
  verdict: "green" | "red" | "none";
}

export interface SpecChangeVerdicts {
  kind: "change";
  change: { slug: string; title: string | null; archived: boolean };
  tasks: SpecTaskVerdictInfo[];
}

/// `GET /systems/{id}/spec/trace?change=<slug>`: the red/green verdict of every task in one answer. An
/// older server answers 400 (it knows only `&task=`); the caller treats a throw as "verdicts unavailable".
export async function getSpecChangeVerdicts(systemId: string, slug: string): Promise<SpecChangeVerdicts> {
  const res = await apiFetch(`/systems/${systemId}/spec/trace?change=${encodeURIComponent(slug)}`);
  await expectOk(res, "GET spec change verdicts");
  return (await res.json()) as SpecChangeVerdicts;
}

/// `GET /systems/{id}/spec/trace` (spec-reading-view 2.3): what the platform holds about one task line or one
/// requirement. Every block is a record of the platform, never read out of a task's text.
export interface TraceCheckInfo {
  context: string;
  status: string;
  conclusion: string | null;
  target_url: string | null;
}

export interface TraceMergeRequestInfo {
  id: string;
  title: string;
  status: string;
  source_branch: string;
  head_sha: string | null;
  /// `branch_tip` or `recorded` (the branch is gone; the last commit the platform saw an agent push).
  head_sha_source: string | null;
  checks: TraceCheckInfo[];
  verdict: "green" | "red" | "none";
}

export interface TraceRunInfo {
  id: string;
  status: string;
  harness: string;
  /// The model that actually ran, from the run record -- not the model the task line declares.
  model_id: string | null;
  outcome: string | null;
  started_at: string | null;
  finished_at: string | null;
}

export interface TraceRepositoryInfo {
  repo_id: string;
  repository_change_id: string;
  status: string;
  accepted_task: { id: string; status: string; claimed_by: string | null; completed_at: string | null } | null;
  runs: TraceRunInfo[];
  merge_requests: TraceMergeRequestInfo[];
  verdict: "green" | "red" | "none";
}

export interface TraceSourceInfo {
  repo_id: string;
  path: string;
  commit: string;
}

export interface TaskTraceInfo {
  kind: "task";
  change: { slug: string; title: string | null; archived: boolean };
  task: SpecChangeTaskInfo;
  source: TraceSourceInfo;
  repositories: TraceRepositoryInfo[];
  verdict: "green" | "red" | "none";
}

export interface RequirementTraceInfo {
  kind: "requirement";
  requirement: { id: string; name: string; capability_key: string; is_stable: boolean };
  source: TraceSourceInfo;
  changes: { slug: string; title: string | null; archived: boolean; operations: string[]; tasks: { number: string | null; done: boolean; description: string }[] }[];
}

export async function getTaskTrace(systemId: string, slug: string, number: string): Promise<TaskTraceInfo> {
  const res = await apiFetch(`/systems/${systemId}/spec/trace?change=${encodeURIComponent(slug)}&task=${encodeURIComponent(number)}`);
  await expectOk(res, "GET spec task trace");
  return (await res.json()) as TaskTraceInfo;
}

export async function getRequirementTrace(systemId: string, id: string): Promise<RequirementTraceInfo> {
  const res = await apiFetch(`/systems/${systemId}/spec/trace?requirement=${encodeURIComponent(id)}`);
  await expectOk(res, "GET spec requirement trace");
  return (await res.json()) as RequirementTraceInfo;
}

/// `GET /systems/{id}/spec/changes/{slug}/tasks`.
export async function getSpecChangeTasks(systemId: string, slug: string): Promise<SpecChangeTasks> {
  const res = await apiFetch(`/systems/${systemId}/spec/changes/${encodeURIComponent(slug)}/tasks`);
  await expectOk(res, "GET spec change tasks");
  return (await res.json()) as SpecChangeTasks;
}

// ------------------------------------------------------------------
// Adoption preview (managed-agent-operability 4.2): what adopting the
// change into a repository would do before it does it. The answer is the
// server's `crates/agentgw/src/adoption.rs` `AdoptionPreview` -- the same
// reading the MCP tool `preview_spec_change_adoption` runs, so the panel
// renders the platform's record, not a second checklist projection.
// ------------------------------------------------------------------

export interface AdoptionPreviewIdentity {
  source_repo_id: string;
  branch: string | null;
  source_commit?: string | null;
  source_merge_request_id?: string | null;
  approved_commit: string | null;
  navigation: string;
  intent_sha: string | null;
  spec_sha: string | null;
  proposal_merge_request_id: string | null;
  proposal_state: string;
  execution_plan_id: string | null;
}

export interface AdoptionPreviewBlocker {
  code: string;
  detail: string;
}

export interface AdoptionPreviewPlannedTask {
  spec_change_task_id: string | null;
  number: string | null;
  text: string;
  done: boolean;
  depends_on: string[];
}

export interface AdoptionPreviewExistingTask {
  task_id: string;
  spec_change_task_id: string | null;
  number: string | null;
  status: string;
}

export interface AdoptionPreviewEdge {
  from: string;
  to: string;
  cross_repository: boolean;
}

export interface AdoptionPreviewPlan {
  added: AdoptionPreviewPlannedTask[];
  existing: AdoptionPreviewExistingTask[];
  orphaned: AdoptionPreviewExistingTask[];
  edges: AdoptionPreviewEdge[];
}

export interface SpecChangeAdoptionPreview {
  slug: string;
  repo_id: string;
  repository_change_id: string;
  repository_change_status: string;
  identity: AdoptionPreviewIdentity | null;
  blockers: AdoptionPreviewBlocker[];
  plan: AdoptionPreviewPlan;
}

/// `GET /systems/{id}/spec/changes/{slug}/repositories/{repoId}/adoption-preview`.
export async function getSpecChangeAdoptionPreview(systemId: string, slug: string, repoId: string): Promise<SpecChangeAdoptionPreview> {
  const res = await apiFetch(`/systems/${systemId}/spec/changes/${encodeURIComponent(slug)}/repositories/${repoId}/adoption-preview`);
  await expectOk(res, "GET spec change adoption preview");
  return (await res.json()) as SpecChangeAdoptionPreview;
}

/// `POST /systems/{id}/spec/changes/{slug}/repositories/{repoId}/adopt`: the
/// CAS-pinned apply. The server verifies the pin itself and refuses a stale
/// one; the panel only forwards the system actor's command.
export async function adoptSpecChange(systemId: string, slug: string, repoId: string): Promise<void> {
  const res = await apiMutate(`/systems/${systemId}/spec/changes/${encodeURIComponent(slug)}/repositories/${repoId}/adopt`, "POST");
  await expectOk(res, "POST spec change adopt");
}

/// D-02: the owner names the line further work on an uncertain change continues
/// on. The server records the decision without rewriting the historical snapshot.
export async function confirmSpecChangeTarget(systemId: string, slug: string, lineKey: string, reason: string, decision: "restore" | "new_generation" = "new_generation"): Promise<void> {
  const res = await apiMutate(`/systems/${systemId}/spec/changes/${encodeURIComponent(slug)}/target`, "POST", { line_key: lineKey, reason, decision });
  await expectOk(res, "POST spec change target");
}

// ------------------------------------------------------------------
// Backlog item 2: the "about this repository" sidebar.
// ------------------------------------------------------------------

export interface LanguageStat {
  name: string;
  bytes: number;
  /// Of the classified bytes only, not of `size_bytes` as a whole.
  percent: number;
}

export interface CommunityStandards {
  readme: boolean;
  license: boolean;
  security_policy: boolean;
  code_of_conduct: boolean;
  contributing: boolean;
}

export interface RepoStats {
  description?: string;
  size_bytes: number;
  fork_count: number;
  star_count: number;
  starred_by_me: boolean;
  languages: LanguageStat[];
  community_standards: CommunityStandards;
}

/// `GET /repos/{id}/stats` -- everything except the star count/state is
/// computed live from git on every call, nothing cached.
export async function getRepoStats(repoId: string): Promise<RepoStats> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/stats`), "GET repo stats");
  return (await res.json()) as RepoStats;
}

/// `POST /repos/{id}/star` -- idempotent, requires only `read`.
export async function starRepo(repoId: string): Promise<void> {
  const res = await apiMutate(`/repos/${repoId}/star`, "POST");
  await expectOk(res, "POST star");
}

/// `DELETE /repos/{id}/star` -- idempotent.
export async function unstarRepo(repoId: string): Promise<void> {
  const res = await apiMutate(`/repos/${repoId}/star`, "DELETE");
  await expectOk(res, "DELETE star");
}

/// `PATCH /repos/{id}` -- requires `admin` on the repo (org-scoped only,
/// same "no admin distinct from any caller" restriction every other
/// repo-structural PATCH field already has). An empty string clears the
/// description back to unset.
export async function updateRepoDescription(repoId: string, description: string): Promise<{ description?: string }> {
  const res = await apiMutate(`/repos/${repoId}`, "PATCH", { description });
  await expectOk(res, "PATCH repo description");
  return (await res.json()) as { description?: string };
}

/// `mvp-ai-programming-path` task 3.1: the durable conversation store's
/// own UI-facing shape -- `crates/metadata::ConversationSession`/
/// `ConversationEvent` through `apps/server/src/conversations.rs`'s
/// `SessionResponse`/`EventResponse`.
export interface ConversationSessionInfo {
  id: string;
  repo_id: string;
  subject: string;
  title?: string;
  /// What the conversation is for, chosen when it is created: "explore" asks an explorer about the
  /// repository, "intent" is a dialogue an agent writes a proposal from.
  mode: "explore" | "intent";
  intent_sha?: string;
  spec_sha?: string;
  status: string;
  next_sequence: number;
  created_at: string;
  updated_at: string;
  /// REQ-AAP-009: the durable approval of the current version pair, whatever its kind. Only
  /// approved_kind "human" counts -- an approval an agent recorded for itself must not hide the
  /// approval action from the person it belongs to.
  version_approval?: {
    approved_by: string;
    approved_kind?: string | null;
    created_at: string;
  } | null;
}

export interface ConversationEventInfo {
  id: string;
  session_id: string;
  sequence: number;
  client_event_id: string;
  kind: "message" | "tool" | "provenance" | "request";
  actor_subject: string;
  payload: unknown;
  created_at: string;
}

/// `GET /repos/{id}/conversations` -- the caller's own sessions in this
/// repository, newest first.
export async function listConversationSessions(repoId: string): Promise<ConversationSessionInfo[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/conversations`), "GET conversations");
  return (await res.json()) as ConversationSessionInfo[];
}

export async function createConversationSession(repoId: string, options: { title?: string; mode?: "explore" | "intent"; client_key?: string; spec_sha?: string; linked_source_session_id?: string; inherited_source?: { target_ref: string; source_ref: string; source_sha: string; source_path: string; source_change_id?: string } } = {}): Promise<ConversationSessionInfo> {
  const res = await apiMutate(`/repos/${repoId}/conversations`, "POST", { title: options.title?.trim() || undefined, mode: options.mode, client_key: options.client_key, spec_sha: options.spec_sha, linked_source_session_id: options.linked_source_session_id, inherited_source: options.inherited_source });
  await expectOk(res, "POST conversation session");
  return (await res.json()) as ConversationSessionInfo;
}

/// ITD-R01 (intent-to-delivery-short-path): the owner publishes the first
/// intent/spec version of an intent session straight from the Conversation
/// UI. The server computes the real content hashes (client SHAs are not
/// accepted anywhere), stores the published texts in the provenance event so
/// a page reload recovers them exactly, and does NOT approve anything — the
/// person approves the exact pair through the usual conversation action.
export interface PublishSpecFileInput { capability: string; content: string }
export interface PublishVersionResult { intent_sha: string; spec_sha: string; inserted: boolean }
export async function publishConversationVersion(repoId: string, sessionId: string, clientEventId: string, intentText: string, specs: PublishSpecFileInput[]): Promise<PublishVersionResult> {
  const res = await apiMutate(`/repos/${repoId}/conversations/${sessionId}/publish-version`, "POST", { client_event_id: clientEventId, intent_text: intentText, specs });
  await expectOk(res, "POST conversation version");
  return (await res.json()) as PublishVersionResult;
}
/// ITD-R01 (review round 4): the authoritative published content of the
/// session's current pair, read by the server from the whole event history.
/// The UI must never present locally kept text as the current version's
/// content, and the publication may live far beyond the first events page.
export async function getConversationVersionContent(repoId: string, sessionId: string, intentSha: string, specSha: string): Promise<{ intent_text: string; specs: { capability: string; content: string }[] } | null> {
  const res = await apiFetch(`/repos/${repoId}/conversations/${sessionId}/version-content?intent_sha=${encodeURIComponent(intentSha)}&spec_sha=${encodeURIComponent(specSha)}`);
  if (res.status === 404) return null;
  await expectOk(res, "GET conversation version content");
  return (await res.json()) as { intent_text: string; specs: { capability: string; content: string }[] };
}

/// `afterSequence`: the last sequence the caller already has -- omit (or
/// 0) to read from the start. Used both for the initial load and for
/// polling only what's new.
export async function listConversationEvents(repoId: string, sessionId: string, afterSequence = 0): Promise<ConversationEventInfo[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/conversations/${sessionId}/events?after_sequence=${afterSequence}`), "GET conversation events");
  return (await res.json()) as ConversationEventInfo[];
}

/// `clientEventId`: the idempotency key (`crypto.randomUUID()` at the
/// call site) -- a retried call with the same id is safe, never a
/// duplicate message (task 3.1's own "duplicate client id не дублирует
/// сообщение").
export async function appendConversationMessage(repoId: string, sessionId: string, clientEventId: string, text: string): Promise<ConversationEventInfo> {
  const res = await apiMutate(`/repos/${repoId}/conversations/${sessionId}/events`, "POST", { client_event_id: clientEventId, kind: "message", payload: { text } });
  await expectOk(res, "POST conversation event");
  return (await res.json()) as ConversationEventInfo;
}


/// Gives a conversation a name (a blank name clears it). Only its owner may.
export async function renameConversationSession(repoId: string, sessionId: string, title: string): Promise<ConversationSessionInfo> {
  const res = await apiMutate(`/repos/${repoId}/conversations/${sessionId}`, "PATCH", { title });
  await expectOk(res, "PATCH conversation session");
  return (await res.json()) as ConversationSessionInfo;
}

/// Deletes a conversation. Refused (409, with the reason) while an agent works on it and while a
/// person's approval of a version of it exists.
export async function deleteConversationSession(repoId: string, sessionId: string): Promise<void> {
  await expectOk(await apiMutate(`/repos/${repoId}/conversations/${sessionId}`, "DELETE"), "DELETE conversation session");
}

export async function getConversationSession(repoId: string, sessionId: string): Promise<ConversationSessionInfo> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/conversations/${sessionId}`), "GET conversation session");
  return (await res.json()) as ConversationSessionInfo;
}

export type ConversationActionKind = "clarification" | "approval" | "risk_approval" | "acceptance";

/// `POST .../actions` -- a typed action for the *exact* `intent_sha`/
/// `spec_sha` the session was opened on, from the session's own owner.
/// The server refuses (409/403) anything else; this call never decides
/// that itself, so a stale page or a hand-built request gets the same
/// answer the button does.
export async function submitConversationAction(
  repoId: string,
  sessionId: string,
  clientEventId: string,
  action: ConversationActionKind,
  intentSha: string,
  specSha: string,
  payload?: unknown,
): Promise<ConversationEventInfo> {
  const res = await apiMutate(`/repos/${repoId}/conversations/${sessionId}/actions`, "POST", {
    client_event_id: clientEventId,
    action,
    intent_sha: intentSha,
    spec_sha: specSha,
    payload: payload ?? {},
  });
  await expectOk(res, "POST conversation action");
  return (await res.json()) as ConversationEventInfo;
}

/// A stream failure retrying cannot fix (no access, no such session) --
/// distinct from a dropped connection, which `streamConversationEvents`
/// reconnects through on its own.
export class ConversationStreamFatalError extends Error {}

export type ConversationStreamState = "connected" | "reconnecting";

/// `GET .../stream` (SSE), consumed with `fetch` rather than
/// `EventSource`: `EventSource` cannot send the `Authorization` header
/// this API requires. Resumes exactly like `EventSource` would -- after
/// a dropped connection it reconnects with `Last-Event-ID` set to the
/// last sequence it delivered, so history is neither replayed nor
/// skipped, and a sequence it already delivered is never delivered twice.
/// Runs until `signal` aborts; only a `ConversationStreamFatalError`
/// (401/403/404) ends it early.
export async function streamConversationEvents(
  repoId: string,
  sessionId: string,
  afterSequence: number,
  onEvent: (event: ConversationEventInfo) => void,
  signal: AbortSignal,
  onState?: (state: ConversationStreamState) => void,
): Promise<void> {
  let cursor = afterSequence;
  let delayMs = 1000;
  while (!signal.aborted) {
    try {
      const res = await fetch(`${config.apiBaseUrl}/api/repos/${repoId}/conversations/${sessionId}/stream`, {
        signal,
        headers: {
          "X-Requested-With": "fetch",
          Accept: "text/event-stream",
          ...(cursor > 0 ? { "Last-Event-ID": String(cursor) } : {}),
        },
      });
      if (res.status === 401 || res.status === 403 || res.status === 404) {
        throw new ConversationStreamFatalError(`conversation stream -> HTTP ${res.status}`);
      }
      if (!res.ok || !res.body) throw new Error(`conversation stream -> HTTP ${res.status}`);
      onState?.("connected");
      const reader = res.body.pipeThrough(new TextDecoderStream()).getReader();
      let buffer = "";
      for (;;) {
        const { value, done } = await reader.read();
        if (done) break;
        buffer += value;
        let boundary: number;
        while ((boundary = buffer.indexOf("\n\n")) !== -1) {
          const frame = buffer.slice(0, boundary);
          buffer = buffer.slice(boundary + 2);
          let name = "message";
          const data: string[] = [];
          for (const line of frame.split("\n")) {
            if (line.startsWith("event:")) name = line.slice(6).trim();
            else if (line.startsWith("data:")) data.push(line.slice(5).trimStart());
          }
          if (name !== "conversation_event" || data.length === 0) continue;
          const event = JSON.parse(data.join("\n")) as ConversationEventInfo;
          if (event.sequence > cursor) {
            cursor = event.sequence;
            delayMs = 1000;
            onEvent(event);
          }
        }
      }
    } catch (e) {
      if (signal.aborted) return;
      if (e instanceof ConversationStreamFatalError) throw e;
    }
    if (signal.aborted) return;
    onState?.("reconnecting");
    await new Promise<void>((resolve) => {
      const timer = setTimeout(resolve, delayMs);
      signal.addEventListener("abort", () => { clearTimeout(timer); resolve(); }, { once: true });
    });
    delayMs = Math.min(delayMs * 2, 10000);
  }
}

export interface ExploreRequestResult {
  event: ConversationEventInfo;
  task_id: string;
}

export interface CreateProposalResult {
  event: ConversationEventInfo;
  branch: string;
  commit: string;
  merge_request_id: string;
  artifact_paths: string[];
}

/// Materialise an explicitly approved conversation into one OpenSpec commit
/// and a draft MR. The server enforces the exact approval/version fence.
export async function createConversationProposal(repoId: string, sessionId: string, clientEventId: string, slug: string, title: string): Promise<CreateProposalResult> {
  const res = await apiMutate(`/repos/${repoId}/conversations/${sessionId}/proposal`, "POST", { client_event_id: clientEventId, slug, title });
  await expectOk(res, "POST conversation proposal");
  return (await res.json()) as CreateProposalResult;
}

/// `POST .../explore` -- ask an explorer a question inside this conversation:
/// it lands as an ordinary message and puts one linked task on the queue.
/// `clientEventId` is the idempotency key: a retried question is neither a
/// second message nor a second task.
/// What is happening to a question asked of an explorer (`question-status`).
/// Derived by the platform from the question's task and run, never stored.
export type QuestionStatus = "queued" | "stuck" | "answering" | "answered" | "failed";

export interface QuestionInfo {
  client_event_id: string;
  task_id: string;
  status: QuestionStatus;
  asked_at: string;
  waiting_seconds: number;
}

/// `GET /repos/{id}/conversations/{session}/questions` -- owner only.
export async function listQuestions(repoId: string, sessionId: string): Promise<QuestionInfo[]> {
  const res = await apiFetch(`/repos/${repoId}/conversations/${sessionId}/questions`);
  await expectOk(res, "GET conversation questions");
  return (await res.json()) as QuestionInfo[];
}

export async function askExplorer(repoId: string, sessionId: string, clientEventId: string, question: string): Promise<ExploreRequestResult> {
  const res = await apiMutate(`/repos/${repoId}/conversations/${sessionId}/explore`, "POST", { client_event_id: clientEventId, question });
  await expectOk(res, "POST explore request");
  return (await res.json()) as ExploreRequestResult;
}

// ---- model-provider-admin: providers, model deployments, runtimes ----------

export type CatalogKind = "provider" | "deployment" | "runtime" | "profile" | "assignment" | "skillset" | "image" | "registry" | "mcp_connection";

export interface CatalogEntity {
  id: string;
  org_id: string;
  kind: CatalogKind;
  slug: string;
  version: number;
  body: Record<string, unknown>;
  created_by: string;
  changed_by: string;
  changed_at: string;
}

export interface CatalogSecretRef {
  name: string;
  version: number;
  updated_by: string;
  updated_at: string;
}

export interface McpAllowedTool { name: string; effect: "read" | "write" }
export interface McpConnection {
  id: string;
  org_id: string;
  kind: "mcp_connection";
  slug: string;
  version: number;
  body: {
    display_name: string;
    endpoint: string;
    secret_ref: { store: "platform"; name: string; version: number } | null;
    allowed_tools: McpAllowedTool[];
    discovered_tools: Array<Record<string, unknown>>;
    health: { status: "healthy" | "unhealthy"; diagnostic: string | null; checked_at: string } | null;
  };
}

export async function listMcpConnections(orgId: string): Promise<McpConnection[]> {
  const res = await expectOk(await apiFetch(`/orgs/${orgId}/mcp-connections`), "GET org MCP connections");
  return (await res.json()) as McpConnection[];
}

export async function createMcpConnection(orgId: string, input: { slug: string; endpoint: string; display_name?: string; secret_ref?: { store: "platform"; name: string; version: number }; allowed_tools: McpAllowedTool[] }): Promise<McpConnection> {
  const res = await expectOk(await apiMutate(`/orgs/${orgId}/mcp-connections`, "POST", input), "POST org MCP connection");
  return (await res.json()) as McpConnection;
}

export async function probeMcpConnection(id: string): Promise<McpConnection> {
  const res = await expectOk(await apiMutate(`/mcp-connections/${id}/probe`, "POST", {}), "POST MCP connection probe");
  return (await res.json()) as McpConnection;
}

export interface DeploymentTokenBudget {
  status: "disabled" | "available" | "exhausted" | "unknown" | "incompatible";
  deployment_catalog_entity_id: string;
  token_limit: number | null;
  token_window_seconds: number | null;
  used_tokens: number | null;
  remaining_tokens: number | null;
  reserved_tokens?: number;
  unknown_events: number;
  next_expiry_at: string | null;
  retry_at: string | null;
  history_started_at: string | null;
  history_complete: boolean;
  approximate_mode: boolean;
  usage_receipts?: Array<{
    id: string;
    agent_run_id: string;
    request_key: string;
    origin: string;
    request_state: string;
    server_recorded_at: string | null;
    input_tokens: number | null;
    output_tokens: number | null;
    provider_usage: {
      original?: Record<string, unknown> | null;
      normalized?: { input_tokens?: number | null; uncached_input_tokens?: number | null; cache_read_input_tokens?: number | null; cache_write_input_tokens?: number | null; output_tokens?: number | null; total_tokens?: number | null } | null;
      cost?: {
        amount_micros?: number | null;
        currency?: string | null;
        price_source?: string | null;
        price_version?: string | null;
        provider_reported?: { amount?: number | string | null; unit?: string | null; source?: string | null } | null;
      } | null;
    } | null;
  }>;
  approximation_warning?: string | null;
  /** Set with status "incompatible": the stored response limit that is larger than `token_limit`. */
  max_output_tokens?: number | null;
}

export async function getDeploymentTokenBudget(id: string): Promise<DeploymentTokenBudget> {
  const res = await expectOk(await apiFetch(`/model-catalog/${id}/budget`), "GET deployment token budget");
  return (await res.json()) as DeploymentTokenBudget;
}

/// Whether the Model Gateway admits the calls of a deployment, as far as its provider's key goes (model-gateway REQ-MGW-007). The server words
/// nothing and carries no secret: a status, where the key is kept, and its name.
export interface GatewayKeyStatus {
  status: "ready" | "outside_platform" | "missing" | "provider_unavailable";
  /** True when the gateway turns every call to this deployment away. */
  blocks_calls: boolean;
  /** `none`: the provider has no key; `platform`: held in the platform's store; `outside`: held elsewhere; null: no provider. */
  key: "none" | "platform" | "outside" | null;
  store: string | null;
  name: string | null;
  version: number | null;
}

export async function getGatewayKeyStatus(id: string): Promise<GatewayKeyStatus> {
  const res = await expectOk(await apiFetch(`/model-catalog/${id}/gateway-key`), "GET deployment gateway key status");
  return (await res.json()) as GatewayKeyStatus;
}

export type GatewayComparison = "match" | "mismatch" | "worker_not_reported" | "not_comparable" | "pending";
export interface GatewayObservation {
  id: string;
  deployment_catalog_entity_id: string;
  repo_id: string;
  agent_run_id: string;
  request_key: string | null;
  comparison: GatewayComparison;
  gateway_outcome: string;
  observed_input_tokens: number | null;
  observed_output_tokens: number | null;
  worker_input_tokens: number | null;
  worker_output_tokens: number | null;
  observed_at: string;
  compared_at: string | null;
}
export interface GatewayObservationReport {
  counts: Record<GatewayComparison, number>;
  recent_issues: GatewayObservation[];
}
export async function getDeploymentGatewayObservations(id: string): Promise<GatewayObservationReport> {
  const res = await expectOk(await apiFetch(`/model-catalog/${id}/gateway-observations`), "GET deployment gateway observations");
  return (await res.json()) as GatewayObservationReport;
}
export async function getRunGatewayObservations(repoId: string, runId: string): Promise<GatewayObservationReport> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/agent-runs/${runId}/gateway-observations`), "GET run gateway observations");
  return (await res.json()) as GatewayObservationReport;
}

export async function listCatalog(orgId: string, kind?: CatalogKind): Promise<CatalogEntity[]> {
  const query = kind ? `?kind=${kind}` : "";
  const res = await expectOk(await apiFetch(`/orgs/${orgId}/model-catalog${query}`), "GET model catalog");
  return (await res.json()) as CatalogEntity[];
}

export async function listProviderModels(orgId: string, providerSlug: string): Promise<string[]> {
  const path = `/orgs/${orgId}/model-catalog/providers/${encodeURIComponent(providerSlug)}/models`;
  const res = await expectOk(await apiFetch(path), "GET provider models");
  const result = await res.json() as { models?: unknown };
  if (!Array.isArray(result.models)) {
    throw new Error("GET provider models -> invalid response");
  }
  const models = result.models.filter((model): model is string => typeof model === "string");
  if (models.length !== result.models.length) throw new Error("GET provider models -> invalid response");
  return models;
}

/// A deployment is enabled only after it passed verification; `acceptUnverified`
/// is the administrator's own, recorded decision to enable it anyway.
export interface AcceptRisk {
  acceptUnverified: boolean;
  reason: string;
}

export async function createCatalogEntity(orgId: string, kind: CatalogKind, slug: string, body: Record<string, unknown>, risk?: AcceptRisk): Promise<CatalogEntity> {
  const res = await expectOk(
    await apiMutate(`/orgs/${orgId}/model-catalog`, "POST", { kind, slug, body, ...(risk ? { accept_unverified: risk.acceptUnverified, reason: risk.reason } : {}) }),
    "POST model catalog",
  );
  return (await res.json()) as CatalogEntity;
}

/// `expectedVersion` is the version the form was loaded from: a stale edit is
/// a conflict (HTTP 409), never a silent overwrite.
export async function updateCatalogEntity(id: string, expectedVersion: number, body: Record<string, unknown>, risk?: AcceptRisk): Promise<CatalogEntity> {
  const res = await expectOk(
    await apiMutate(`/model-catalog/${id}`, "PUT", { expected_version: expectedVersion, body, ...(risk ? { accept_unverified: risk.acceptUnverified, reason: risk.reason } : {}) }),
    "PUT model catalog",
  );
  return (await res.json()) as CatalogEntity;
}

/// `DELETE /model-catalog/{id}` -- model-catalog-cleanup REQ-MCC-002/003: the entity is marked deleted by a new version (the history
/// stays). HTTP 409 names what still refers to it, in the message.
export async function deleteCatalogEntity(id: string): Promise<CatalogEntity> {
  const res = await expectOk(await apiMutate(`/model-catalog/${id}`, "DELETE"), "DELETE model catalog");
  return (await res.json()) as CatalogEntity;
}

export async function listCatalogHistory(id: string): Promise<CatalogEntity[]> {
  const res = await expectOk(await apiFetch(`/model-catalog/${id}/history`), "GET model catalog history");
  return (await res.json()) as CatalogEntity[];
}

// ---- agent-runtime-images: registries, images, the stack dictionary -----------

/// `GET /orgs/{id}/agent-images`: the images of the organization, readable by any member (the picker a profile is made from).
export async function listAgentImages(orgId: string): Promise<CatalogEntity[]> {
  const res = await expectOk(await apiFetch(`/orgs/${orgId}/agent-images`), "GET agent images");
  return (await res.json()) as CatalogEntity[];
}

export interface DiscoveredRepository {
  name: string;
  tags: string[];
  tags_truncated: boolean;
  error?: string;
}

export interface DiscoverResult {
  registry: string;
  source: "catalog" | "names";
  repositories: DiscoveredRepository[];
  truncated: boolean;
  limits: { max_repositories: number; max_tags: number };
}

/// `GET /model-catalog/{id}/discover`: a live search of a registry with the filters it carries. Nothing is stored.
export async function discoverImages(registryId: string): Promise<DiscoverResult> {
  const res = await expectOk(await apiFetch(`/model-catalog/${registryId}/discover`), "GET registry discovery");
  return (await res.json()) as DiscoverResult;
}

export interface RegisterImageRequest {
  registry: string;
  repository: string;
  tag: string;
  slug: string;
  display_name: string;
  description?: string;
  stack_tags: string[];
  tags: string[];
  roles: string[];
}

/// `POST /orgs/{id}/agent-images/register`: the server resolves the chosen tag to a digest and registers THAT digest.
export async function registerImage(orgId: string, request: RegisterImageRequest): Promise<CatalogEntity> {
  const res = await expectOk(await apiMutate(`/orgs/${orgId}/agent-images/register`, "POST", request), "POST register agent image");
  return (await res.json()) as CatalogEntity;
}

/// `POST /model-catalog/{id}/verify-image`: asks the registry again whether it still has the image.
export async function verifyImage(id: string): Promise<CatalogEntity> {
  const res = await expectOk(await apiMutate(`/model-catalog/${id}/verify-image`, "POST", {}), "POST verify agent image");
  return (await res.json()) as CatalogEntity;
}

export async function getStackTags(orgId: string): Promise<string[]> {
  const res = await expectOk(await apiFetch(`/orgs/${orgId}/stack-tags`), "GET stack tags");
  return ((await res.json()) as { tags: string[] }).tags;
}

export async function putStackTags(orgId: string, tags: string[]): Promise<string[]> {
  const res = await expectOk(await apiMutate(`/orgs/${orgId}/stack-tags`, "PUT", { tags }), "PUT stack tags");
  return ((await res.json()) as { tags: string[] }).tags;
}

export async function listCatalogSecrets(orgId: string): Promise<CatalogSecretRef[]> {
  const res = await expectOk(await apiFetch(`/orgs/${orgId}/model-catalog-secrets`), "GET model catalog secrets");
  return (await res.json()) as CatalogSecretRef[];
}

/// Enters (or rotates) a provider key. The answer is a name and a version; the
/// value is never returned by any call, so there is nothing to read back.
export async function putCatalogSecret(orgId: string, name: string, value: string): Promise<CatalogSecretRef> {
  const res = await expectOk(await apiMutate(`/orgs/${orgId}/model-catalog-secrets/${encodeURIComponent(name)}`, "PUT", { value }), "PUT model catalog secret");
  return (await res.json()) as CatalogSecretRef;
}

export async function deleteCatalogSecret(orgId: string, name: string): Promise<void> {
  await expectOk(await apiMutate(`/orgs/${orgId}/model-catalog-secrets/${encodeURIComponent(name)}`, "DELETE"), "DELETE model catalog secret");
}

export interface VerificationCheck {
  name: string;
  ok: boolean;
  detail: string;
}

export interface Verification {
  ok: boolean;
  /// `false` when the budget refused the model request (REQ-PLW-021): nothing was stored, `ok` says nothing about the model.
  request_sent?: boolean;
  not_sent?: { code: "token_budget" | "request_too_large" | "admission_failed"; reason: string } | null;
  checks: VerificationCheck[];
  checked_at: string;
  checked_by: string;
  accepted_by: string | null;
  accepted_reason: string | null;
  note: string | null;
}

/// Asks the real endpoint to list its models, stream a reply and call a tool.
/// Can take minutes on a slow model.
export async function verifyDeployment(id: string): Promise<Verification> {
  const res = await expectOk(await apiMutate(`/model-catalog/${id}/verify`, "POST", {}), "POST verify deployment");
  return (await res.json()) as Verification;
}

/// The verification standing for the deployment's current configuration, or
/// `null` when none does (never checked, or edited since).
export async function getDeploymentVerification(id: string): Promise<Verification | null> {
  const res = await expectOk(await apiFetch(`/model-catalog/${id}/verification`), "GET deployment verification");
  return (await res.json()) as Verification | null;
}

export interface ProposeProblem {
  code: string;
  subject: string;
  detail: string;
}

export interface ProposeModelDiagnostic {
  rounds: number;
  finish_reason: string | null;
  response_text: string;
  tool_calls: Array<{ name: string; argument_keys: string[]; argument_bytes: number }>;
  provider_rounds?: Array<{
    round: number;
    http_status: number;
    generation_id?: string | null;
    finish_reason?: string | null;
    usage?: unknown;
    stream?: { frames: number; choices: number; delta_fields: string[]; reasoning_chars: number; tool_call_fragments: number };
    stream_error?: string;
    provider_error?: string;
  }>;
}

/// Whether a deployment may write proposals (`agent-authored-proposal`, REQ-AAP-008).
export interface ProposeAdmission {
  role: string;
  status: "admitted" | "refused" | "temporarily_unavailable" | "not_sent";
  /// `false` when the latest attempt was refused by the budget before any model request (`status` is `not_sent`).
  request_sent?: boolean;
  admitted: boolean;
  problems: ProposeProblem[];
  /// Valid proposals in a row the deployment had to write, and how many it wrote.
  required: number;
  passed: number;
  checked_at: string;
  checked_by: string;
  note: string | null;
  /// Ephemeral transcript fragment returned only by POST verify-propose.
  diagnostic?: ProposeModelDiagnostic;
}

/// Asks the model to write a proposal for a fixture conversation and runs it through the
/// platform's own check. Can take minutes on a slow model.
export async function admitToPropose(id: string): Promise<ProposeAdmission> {
  const res = await expectOk(await apiMutate(`/model-catalog/${id}/verify-propose`, "POST", {}), "POST admit deployment to propose");
  return (await res.json()) as ProposeAdmission;
}

/// A deployment's admission to one role; `coding` has the same shape as `propose`.
export type AdmissionRole = "propose" | "coding";

/// agent-coding-iteration REQ-ACI-024: asks the model for one valid `workspace__edit_file` call on a
/// fixture file, repeatedly; only an admitted deployment is offered to the `coding` role.
export async function admitToCoding(id: string): Promise<ProposeAdmission> {
  const res = await expectOk(await apiMutate(`/model-catalog/${id}/verify-coding`, "POST", {}), "POST admit deployment to coding");
  return (await res.json()) as ProposeAdmission;
}

/// The `coding` admission standing for the deployment's current configuration, or `null`.
export async function getCodingAdmission(id: string): Promise<ProposeAdmission | null> {
  const res = await expectOk(await apiFetch(`/model-catalog/${id}/coding-admission`), "GET coding admission");
  return (await res.json()) as ProposeAdmission | null;
}

/// The admission standing for the deployment's current configuration, or `null`.
export async function getProposeAdmission(id: string): Promise<ProposeAdmission | null> {
  const res = await expectOk(await apiFetch(`/model-catalog/${id}/propose-admission`), "GET propose admission");
  return (await res.json()) as ProposeAdmission | null;
}

export interface ProposalRequestResult {
  task_id: string;
  created: boolean;
  request_mode: "initial" | "revision" | "amendment";
}

export interface ProposalRevisionTarget {
  merge_request_id: string;
  expected_base_sha: string;
  request_mode: "revision" | "amendment";
}

/// `POST .../proposal-request`: ask an agent to write the OpenSpec proposal for this
/// conversation. Asking again with the same id returns the same task.
export async function requestProposal(repoId: string, sessionId: string, clientEventId: string, instruction: string, revisionTarget?: ProposalRevisionTarget): Promise<ProposalRequestResult> {
  const target = revisionTarget ? { merge_request_id: revisionTarget.merge_request_id, expected_base_sha: revisionTarget.expected_base_sha } : undefined;
  const res = await expectOk(await apiMutate(`/repos/${repoId}/conversations/${sessionId}/proposal-request`, "POST", {
    client_event_id: clientEventId,
    instruction,
    revision_target: revisionTarget?.request_mode === "revision" ? target : undefined,
    amendment_target: revisionTarget?.request_mode === "amendment" ? target : undefined,
  }), "POST proposal request");
  return (await res.json()) as ProposalRequestResult;
}

// `stats-dashboard` (REQ-SDB-001/007/008): the statistics of a period for a node of the organization tree or one repository, the
// children of a node side by side, and the entities one number is made of. The shapes mirror `apps/server/src/stats_api.rs`.

export interface StatsCounters {
  tasks_done: number;
  tasks_done_by_spec: number;
  tasks_done_outside_spec: number;
  specs_implemented: number;
  merge_requests_merged: number;
}

/// Median and p90 of a duration; both are `null` without a sample, which is not zero.
export interface StatsDuration {
  samples: number;
  median_seconds: number | null;
  p90_seconds: number | null;
}

export interface StatsCost {
  tasks: number;
  tasks_without_runs: number;
  tasks_with_incomplete_cost: number;
  runs: number;
  runs_without_tokens: number;
  runs_without_cost: number;
  input_tokens: number;
  output_tokens: number;
  cost_micros: number;
  cost_per_task_median_micros: number | null;
  cost_per_task_p90_micros: number | null;
}

export interface StatsRunRow {
  runs: number;
  completed_runs: number;
  median_seconds: number | null;
  p90_seconds: number | null;
  runs_without_tokens: number;
  runs_without_cost: number;
  input_tokens: number;
  output_tokens: number;
  cost_micros: number;
}

export interface StatsResponse {
  definitions_version: number;
  scope: { kind: "organization" | "repository"; id: string };
  from: string;
  to: string;
  repositories_counted: number;
  repositories_skipped: number;
  /// For a node: readable repositories that lie in no node. `null` for a repository.
  repositories_outside_tree: number | null;
  counters: StatsCounters;
  agents: number;
  cycle_time: StatsDuration;
  run_duration: StatsDuration;
  cost: StatsCost;
  throughput: { tasks_done_per_day: number; merge_requests_merged_per_day: number } | null;
  breakdown: {
    agents: Array<StatsRunRow & { subject: string }>;
    models: Array<StatsRunRow & { provider: string | null; model_id: string | null }>;
    human_token_runs: Array<{ harness: string; runs: number }>;
  };
}

export type StatsMetric = "tasks_done" | "merge_requests_merged" | "specs_implemented" | "cycle_time_median" | "run_duration_median" | "cost_per_task_median";

export interface StatsNode {
  org_id: string;
  name: string;
  repositories_counted: number;
  repositories_skipped: number;
  counters: StatsCounters;
  cycle_time: StatsDuration;
  run_duration: StatsDuration;
  cost: StatsCost;
  leadership: { may_lead: boolean; reason: string | null };
}

export interface StatsCompareResponse {
  definitions_version: number;
  parent: string;
  from: string;
  to: string;
  sample_threshold: number;
  nodes: StatsNode[];
  nodes_skipped: number;
  leaders: Array<{ metric: StatsMetric; lower_is_better: boolean; value: number | null; leaders: string[] }>;
}

export type StatsFigure =
  | "tasks_done"
  | "tasks_done_by_spec"
  | "tasks_done_outside_spec"
  | "specs_implemented"
  | "merge_requests_merged"
  | "runs"
  | "run_duration_samples"
  | "cost_runs";

export interface StatsEntity {
  kind: "task" | "spec_change" | "merge_request" | "run";
  id: string;
  repo_id: string | null;
  label: string;
  at: string;
}

export interface StatsEntitiesResponse {
  definitions_version: number;
  figure: StatsFigure;
  count: number;
  entities: StatsEntity[];
}

/// Exactly one of `org` and `repo`: the node (with its subtree) or the one repository the numbers are for.
export type StatsScope = { org: string } | { repo: string };

function statsQuery(scope: StatsScope, from: string, to: string): string {
  const q = new URLSearchParams("org" in scope ? { org_id: scope.org } : { repo_id: scope.repo });
  q.set("from", from);
  q.set("to", to);
  return q.toString();
}

export async function getStats(scope: StatsScope, from: string, to: string): Promise<StatsResponse> {
  const res = await expectOk(await apiFetch(`/stats?${statsQuery(scope, from, to)}`), "GET stats");
  return (await res.json()) as StatsResponse;
}

export async function compareStats(orgId: string, from: string, to: string): Promise<StatsCompareResponse> {
  const q = new URLSearchParams({ org_id: orgId, from, to });
  const res = await expectOk(await apiFetch(`/stats/compare?${q}`), "GET stats compare");
  return (await res.json()) as StatsCompareResponse;
}

export async function getStatsEntities(scope: StatsScope, from: string, to: string, figure: StatsFigure): Promise<StatsEntitiesResponse> {
  const res = await expectOk(await apiFetch(`/stats/entities?${statsQuery(scope, from, to)}&figure=${figure}`), "GET stats entities");
  return (await res.json()) as StatsEntitiesResponse;
}

/// durable-validation-runtime REQ-VAL-002: one validation Job of a repository, as the MCP tools `list_validation_executions` /
/// `get_validation_execution` answer it. `current_task_id` is null while the runtime does not report progress.
export interface ValidationExecutionInfo {
  execution_id: string;
  implementation_sha: string;
  agent_run_id: string | null;
  runner: string;
  status: string;
  stage: string;
  current_task_id: string | null;
  created_at: string;
  started_at: string | null;
  finished_at: string | null;
  deadline_at: string | null;
}

export interface ValidationExecutionDetail extends ValidationExecutionInfo {
  /// Credentials masked; cut to the requested size, task markers of a cut part kept.
  logs: string;
  logs_truncated: boolean;
}

export async function listValidationExecutions(repoId: string, limit?: number): Promise<ValidationExecutionInfo[]> {
  const query = limit !== undefined ? `?limit=${limit}` : "";
  const res = await expectOk(await apiFetch(`/repos/${repoId}/validation-executions${query}`), "GET validation executions");
  return (await res.json()) as ValidationExecutionInfo[];
}

export async function getValidationExecution(repoId: string, executionId: string): Promise<ValidationExecutionDetail> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/validation-executions/${executionId}`), "GET validation execution");
  return (await res.json()) as ValidationExecutionDetail;
}

/// Stop a validation execution. `cancelled`: it ended now; `cancelling`: its dispatcher is deleting the Job.
export async function cancelValidationExecution(repoId: string, executionId: string): Promise<{ execution_id: string; status: string }> {
  const res = await expectOk(await apiMutate(`/repos/${repoId}/validation-executions/${executionId}/cancel`, "POST", {}), "POST cancel validation execution");
  return (await res.json()) as { execution_id: string; status: string };
}

export interface OrgValidationExecutionInfo extends ValidationExecutionInfo {
  repo_id: string;
  repo_path: string;
}

/// REQ-VAL-008: every validation execution of every repository of the organization, for an administrator
/// watching all Jobs rather than one repository's. Assembled from the per-repository reads the platform
/// already authorizes, so the list never widens access beyond the repositories the caller can read.
export async function listOrgValidationExecutions(orgId: string, limit = 200): Promise<OrgValidationExecutionInfo[]> {
  const repos = await listRepos(orgId);
  const perRepo = await Promise.all(
    repos.map(async (repo) => {
      const executions = await listValidationExecutions(repo.id).catch(() => [] as ValidationExecutionInfo[]);
      return executions.map((execution) => ({ ...execution, repo_id: repo.id, repo_path: repo.path }));
    }),
  );
  return perRepo.flat().sort((a, b) => b.created_at.localeCompare(a.created_at) || b.execution_id.localeCompare(a.execution_id)).slice(0, limit);
}

/// The validation executions that check the commits of one merge request.
export async function listMrValidationExecutions(repoId: string, mrId: string): Promise<ValidationExecutionInfo[]> {
  const res = await expectOk(await apiFetch(`/repos/${repoId}/merge-requests/${mrId}/validation-executions`), "GET merge request validation executions");
  return (await res.json()) as ValidationExecutionInfo[];
}

export interface PslcWorkItemAttempt {
  id: string;
  step: string;
  status: string;
  request_id: string;
  execution_project_id: string;
}

export interface PslcWorkItem {
  id: string;
  organization_id: string;
  source_id: string;
  source_name: string;
  external_event_id: string;
  schema_version: string;
  event_class: string;
  occurred_at: string;
  environment: string;
  object_id: string;
  stand_id: string;
  show_id: string;
  build_id: string;
  mode: "live" | "replay";
  provenance: unknown;
  source_refs: unknown;
  origin_ref: string;
  status: string;
  exclusion_reason?: string | null;
  regulation_key?: string | null;
  regulation_version?: number | null;
  workflow_instance_id?: string | null;
  initial_attempt_id?: string | null;
  attempts: PslcWorkItemAttempt[];
}

export async function listPslcWorkItems(): Promise<PslcWorkItem[]> {
  const res = await expectOk(await apiFetch("/pslc/work-items"), "GET PSLC work items");
  return (await res.json()) as PslcWorkItem[];
}
