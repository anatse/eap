//! Dispatch policy for the optional managed-agent controller.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub mod evidence;
pub mod journal;
pub mod lesson;
pub mod openai_stream;
pub mod plan;
pub mod propose;
pub mod review_redaction;
pub mod stages;
pub mod start_diagnostics;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AiReviewLanguage {
    #[default]
    En,
    Ru,
}

impl AiReviewLanguage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Ru => "ru",
        }
    }

    pub fn instruction(self) -> &'static str {
        match self {
            Self::En => "Write finding titles and reasons in English. Keep paths, code and identifiers unchanged.",
            Self::Ru => "Write finding titles and reasons in Russian. Keep paths, code and identifiers unchanged. \
                         Include identity_title: the same concise English title you would use for this finding in an English review. \
                         When merging findings, copy identity_title from the source finding.",
        }
    }
}

/// The repository reads that may be offered to the model in a review.
pub const REVIEW_CONTEXT_TOOLS: &[&str] = &[
    "get_repo_tree", "get_file_content", "get_requirement", "search_commits", "explain_commit",
];

const KUBERNETES_LABEL_MAX_LENGTH: usize = 63;
const KUBERNETES_HASH_LENGTH: usize = 16;

/// Durable state for an action whose side effect is owned by an external
/// system. `Unknown` is deliberately not retryable: the response may have
/// been lost after the provider committed the side effect. `Unavailable` is
/// different: it means the read-only reconciliation request itself could not
/// reach the provider, so the bounded scheduler may try it again.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalOperationStatus {
    IntentRecorded,
    Submitted,
    Unknown,
    Succeeded,
    Failed,
    Blocked,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ExternalOperation {
    pub operation_id: String,
    pub dedup_key: String,
    pub scope: String,
    pub permission: String,
    pub params_digest: String,
    pub status: ExternalOperationStatus,
    pub external_job_id: Option<String>,
    pub provenance: Option<String>,
}

impl ExternalOperation {
    /// Records the intent before any network request is made.
    pub fn intent(
        operation_id: impl Into<String>,
        dedup_key: impl Into<String>,
        scope: impl Into<String>,
        permission: impl Into<String>,
        params_digest: impl Into<String>,
    ) -> Self {
        Self {
            operation_id: operation_id.into(),
            dedup_key: dedup_key.into(),
            scope: scope.into(),
            permission: permission.into(),
            params_digest: params_digest.into(),
            status: ExternalOperationStatus::IntentRecorded,
            external_job_id: None,
            provenance: None,
        }
    }
    pub fn submitted(&mut self, external_job_id: impl Into<String>, provenance: impl Into<String>) {
        self.external_job_id = Some(external_job_id.into());
        self.provenance = Some(provenance.into());
        self.status = ExternalOperationStatus::Submitted;
    }
    pub fn response_lost(&mut self) {
        self.status = ExternalOperationStatus::Unknown;
    }
    /// A blind retry is never a valid recovery from an unknown outcome.
    pub fn reconcile(&mut self, result: ReconcileResult) -> ReconcileDecision {
        match result {
            ReconcileResult::Confirmed {
                external_job_id,
                provenance,
            } => {
                if provenance != self.operation_id && provenance != self.dedup_key {
                    self.status = ExternalOperationStatus::Blocked;
                    ReconcileDecision::Block("external result provenance mismatch".into())
                } else {
                    self.external_job_id = Some(external_job_id);
                    self.provenance = Some(provenance);
                    self.status = ExternalOperationStatus::Succeeded;
                    ReconcileDecision::Complete
                }
            }
            ReconcileResult::NotFound if self.status == ExternalOperationStatus::Unknown => {
                ReconcileDecision::RetryWithSameDedupKey
            }
            ReconcileResult::NotFound => {
                ReconcileDecision::Block("operation is not in an unknown state".into())
            }
            ReconcileResult::Unavailable(_reason) => {
                self.status = ExternalOperationStatus::Unknown;
                ReconcileDecision::RetryWithSameDedupKey
            }
            ReconcileResult::Unknown(reason) => {
                self.status = ExternalOperationStatus::Unknown;
                ReconcileDecision::Block(reason)
            }
        }
    }
    /// Repeated callbacks are accepted only for this operation and its recorded deduplication key.
    pub fn accept_callback(&mut self, dedup_key: &str, provenance: &str) -> CallbackDecision {
        if dedup_key != self.dedup_key
            || (provenance != self.operation_id && provenance != self.dedup_key)
        {
            self.status = ExternalOperationStatus::Blocked;
            return CallbackDecision::Reject("callback provenance mismatch".into());
        }
        if matches!(
            self.status,
            ExternalOperationStatus::Succeeded | ExternalOperationStatus::Failed
        ) {
            return CallbackDecision::Duplicate;
        }
        self.provenance = Some(provenance.to_owned());
        self.status = ExternalOperationStatus::Succeeded;
        CallbackDecision::Apply
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReconcileResult {
    Confirmed {
        external_job_id: String,
        provenance: String,
    },
    NotFound,
    Unavailable(String),
    Unknown(String),
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReconcileDecision {
    Complete,
    RetryWithSameDedupKey,
    Block(String),
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CallbackDecision {
    Apply,
    Duplicate,
    Reject(String),
}

/// `agent-work-continuity` task 2.6 (REQ-AWC-006): the bounded-reconciliation
/// schedule for a run that released its own environment while waiting on
/// an external operation. Three independent bounds -- backoff, a hard
/// deadline, and an attempt limit -- and any one of them stopping the
/// loop is what makes "no infinite active waiting" true, not merely
/// intended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReconcilePolicy {
    pub initial_backoff_secs: i64,
    pub max_backoff_secs: i64,
    pub max_attempts: u32,
}

impl Default for ReconcilePolicy {
    fn default() -> Self {
        Self {
            initial_backoff_secs: 30,
            max_backoff_secs: 3600,
            max_attempts: 20,
        }
    }
}

/// What the caller should do right now, given the operation's own
/// reconciliation bookkeeping. `attempts`/`deadline` are checked before
/// `next_reconcile_at`'s own timing -- a deadline or attempt-limit
/// breach ends the wait even if, by coincidence, a check happens to land
/// exactly on schedule.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReconcileSchedule {
    /// The deadline has passed. REQ-AWC-006's own second scenario: "нет
    /// завершающего события" -- fixed as a real timeout, not silence.
    DeadlineExceeded,
    /// `max_attempts` reconciliation attempts have already run with no
    /// resolution -- distinct from a deadline breach so a caller can
    /// tell "we tried enough times" apart from "we ran out of time,"
    /// even though both end the wait the same way.
    AttemptsExhausted,
    /// `next_reconcile_at` is still in the future.
    NotYetDue,
    /// Due now -- call the adapter's own `reconcile`.
    Due,
}

/// Pure decision: never touches a clock or a database itself, so a test
/// can assert every boundary (exactly-at-deadline, exactly-at-the-limit)
/// without racing a real timer.
pub fn reconcile_schedule(
    policy: &ReconcilePolicy,
    attempts: u32,
    next_reconcile_at: Option<chrono::DateTime<chrono::Utc>>,
    deadline_at: Option<chrono::DateTime<chrono::Utc>>,
    now: chrono::DateTime<chrono::Utc>,
) -> ReconcileSchedule {
    if let Some(deadline_at) = deadline_at
        && now >= deadline_at
    {
        return ReconcileSchedule::DeadlineExceeded;
    }
    if attempts >= policy.max_attempts {
        return ReconcileSchedule::AttemptsExhausted;
    }
    match next_reconcile_at {
        Some(next_reconcile_at) if now >= next_reconcile_at => ReconcileSchedule::Due,
        Some(_) => ReconcileSchedule::NotYetDue,
        // No schedule recorded at all reads as due -- there is nothing
        // to wait on, and the caller (not this pure function) is the one
        // that decided this row needed reconciling in the first place.
        None => ReconcileSchedule::Due,
    }
}

/// Exponential backoff, doubling per attempt, capped at `max_backoff_secs`.
/// `attempts` is the count *before* this one (so the first call, at
/// `attempts = 0`, returns the initial backoff unchanged).
pub fn backoff_after_attempt(policy: &ReconcilePolicy, attempts: u32) -> chrono::Duration {
    let scale = 1u64.checked_shl(attempts).unwrap_or(u64::MAX);
    let backoff_secs = (policy.initial_backoff_secs as u64).saturating_mul(scale);
    let capped_secs = backoff_secs.min(policy.max_backoff_secs.max(0) as u64);
    chrono::Duration::seconds(capped_secs.min(i64::MAX as u64) as i64)
}

#[cfg(test)]
mod reconcile_schedule_tests {
    use super::*;
    use chrono::Duration;

    fn now() -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339("2026-09-16T00:00:00Z")
            .unwrap()
            .to_utc()
    }

    #[test]
    fn a_deadline_in_the_past_wins_even_with_attempts_and_schedule_left() {
        let policy = ReconcilePolicy::default();
        let now = now();
        let schedule = reconcile_schedule(
            &policy,
            0,
            Some(now - Duration::seconds(1)),
            Some(now - Duration::seconds(1)),
            now,
        );
        assert_eq!(schedule, ReconcileSchedule::DeadlineExceeded);
    }

    #[test]
    fn exactly_at_the_deadline_counts_as_exceeded_not_one_more_chance() {
        let policy = ReconcilePolicy::default();
        let now = now();
        let schedule = reconcile_schedule(&policy, 0, Some(now), Some(now), now);
        assert_eq!(schedule, ReconcileSchedule::DeadlineExceeded);
    }

    #[test]
    fn exhausting_the_attempt_limit_stops_the_wait_even_with_time_left() {
        let policy = ReconcilePolicy {
            max_attempts: 3,
            ..ReconcilePolicy::default()
        };
        let now = now();
        let schedule = reconcile_schedule(
            &policy,
            3,
            Some(now - Duration::seconds(1)),
            Some(now + Duration::hours(1)),
            now,
        );
        assert_eq!(schedule, ReconcileSchedule::AttemptsExhausted);
    }

    #[test]
    fn not_yet_due_when_the_schedule_is_still_in_the_future() {
        let policy = ReconcilePolicy::default();
        let now = now();
        let schedule = reconcile_schedule(
            &policy,
            0,
            Some(now + Duration::seconds(1)),
            Some(now + Duration::hours(1)),
            now,
        );
        assert_eq!(schedule, ReconcileSchedule::NotYetDue);
    }

    #[test]
    fn due_once_the_schedule_arrives_with_time_and_attempts_left() {
        let policy = ReconcilePolicy::default();
        let now = now();
        let schedule =
            reconcile_schedule(&policy, 1, Some(now), Some(now + Duration::hours(1)), now);
        assert_eq!(schedule, ReconcileSchedule::Due);
    }

    #[test]
    fn backoff_doubles_per_attempt_and_the_first_attempt_is_unchanged() {
        let policy = ReconcilePolicy {
            initial_backoff_secs: 30,
            max_backoff_secs: 3600,
            max_attempts: 20,
        };
        assert_eq!(backoff_after_attempt(&policy, 0), Duration::seconds(30));
        assert_eq!(backoff_after_attempt(&policy, 1), Duration::seconds(60));
        assert_eq!(backoff_after_attempt(&policy, 2), Duration::seconds(120));
        assert_eq!(backoff_after_attempt(&policy, 3), Duration::seconds(240));
    }

    #[test]
    fn backoff_caps_at_the_policys_own_maximum_rather_than_overflowing() {
        let policy = ReconcilePolicy {
            initial_backoff_secs: 30,
            max_backoff_secs: 3600,
            max_attempts: 20,
        };
        assert_eq!(backoff_after_attempt(&policy, 10), Duration::seconds(3600));
        // Large enough to overflow a naive `1 << attempts` in i64/u64 --
        // must still cap cleanly rather than panicking or wrapping.
        assert_eq!(backoff_after_attempt(&policy, 63), Duration::seconds(3600));
        assert_eq!(
            backoff_after_attempt(&policy, 1000),
            Duration::seconds(3600)
        );
    }
}

/// Minimum isolation that a task may require from a managed worker.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum IsolationClass {
    Standard,
    Kata,
}

fn profile_default_max_attempts() -> u32 {
    3
}
fn profile_default_escalation_depth() -> u32 {
    1
}
fn profile_default_advisor_consultations_per_attempt() -> u32 {
    1
}
fn profile_default_max_model_rounds() -> u32 {
    32
}
fn profile_default_max_tool_calls() -> u32 {
    256
}
fn profile_default_provider_retry_delay_seconds() -> u32 {
    300
}
fn profile_default_max_model_limit_wait_seconds() -> u32 {
    172_800
}
fn profile_default_idle_seconds() -> u64 {
    900
}
fn profile_default_hard_ceiling_seconds() -> u64 {
    14_400
}

/// managed-agent-operability 6.11 (REQ-MAR-014): where a profile's effective round/tool budget came from.
/// `Profile`: the body sets `max_model_rounds`/`max_tool_calls` explicitly, and a body without them is refused
/// at save time. `LegacyDefault`: a profile stored before the field was required keeps the historical default
/// (32 rounds, 256 calls) and is marked with this source wherever the budget is shown, instead of silently
/// continuing -- the live incident's profile v70 ran a whole burned Run on exactly that silent default.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileBudgetSource {
    Profile,
    /// An old server's feed carries no source at all: an unread source is the legacy default, never a lie.
    #[default]
    LegacyDefault,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentProfile {
    pub id: String,
    pub version: u32,
    /// Operator readiness gate for this worker image/runtime configuration.
    /// It is independent from `ModelDeployment::ready`, which reflects the
    /// deployment's current provider/model verification.
    pub ready: bool,
    /// Why a profile that the operator marked ready is not: `no_image` (it names no image of the catalog -- a profile written
    /// before images existed, D17) or `image_missing` (its image is gone). `None` when it is ready or simply not marked so.
    #[serde(default)]
    pub unready_reason: Option<String>,
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    pub isolation: IsolationClass,
    pub image_digest: String,
    pub service_account: String,
    pub cpu_limit: String,
    pub memory_limit: String,
    pub deadline_seconds: u64,
    #[serde(default = "profile_default_max_attempts")]
    pub max_attempts: u32,
    #[serde(default = "profile_default_escalation_depth")]
    pub escalation_depth: u32,
    #[serde(default = "profile_default_advisor_consultations_per_attempt")]
    pub advisor_consultations_per_attempt: u32,
    /// Maximum model rounds for one managed task chain. Existing per-mode worker safety caps may be lower.
    #[serde(default = "profile_default_max_model_rounds")]
    pub max_model_rounds: u32,
    /// Maximum tool calls for one managed task chain.
    #[serde(default = "profile_default_max_tool_calls")]
    pub max_tool_calls: u32,
    /// managed-agent-operability 6.11 (REQ-MAR-014): whether the budget above was set by the profile's body
    /// or is the legacy default a pre-requirement profile still runs on. The default keeps old feeds honest:
    /// no source means the legacy default, never an unlabelled one.
    #[serde(default)]
    pub budget_source: ProfileBudgetSource,
    /// agent-coding-iteration REQ-ACI-018: the stage sequence this profile's
    /// cycle uses, by slug of a `ProcessDefinition` in the same
    /// `DispatchCatalog`. `None` means the built-in default sequence
    /// (`ProcessDefinition::built_in_default`). Deliberately separate from
    /// `max_attempts`/`escalation_depth`/`advisor_consultations_per_attempt`
    /// above, which stay this profile's own fields (decided 2026-09-28) and
    /// are not part of the referenced process.
    #[serde(default)]
    pub process_ref: Option<String>,
    /// agent-coding-iteration REQ-ACI-016: the id (as in the feed's `deployments`) of the deployment that advises this
    /// profile's attempts, a stronger model than the one the profile runs. `None`: no advisor, whatever
    /// `advisor_consultations_per_attempt` says.
    #[serde(default)]
    pub advisor_deployment: Option<String>,
    /// agent-coding-iteration REQ-ACI-011: seconds a retry waits after `provider_unavailable` when the provider
    /// named no `Retry-After` (0: no pause). At most 3600; the platform caps it.
    #[serde(default = "profile_default_provider_retry_delay_seconds")]
    pub provider_retry_delay_seconds: u32,
    /// REQ-ACI-025: the whole time the chain may wait on model limits (0 to 604800 s); zero: no wait.
    #[serde(default = "profile_default_max_model_limit_wait_seconds")]
    pub max_model_limit_wait_seconds: u32,
    /// run-time-limits REQ-RTL-001: how long a run may show no sign of progress before it is stopped. Not a limit on how long it runs.
    #[serde(default = "profile_default_idle_seconds")]
    pub idle_seconds: u64,
    /// run-time-limits REQ-RTL-002: the emergency ceiling of a Job (`activeDeadlineSeconds`), hours and not minutes; reaching it is a fault of
    /// the stand, recorded as `job_deadline`, not an answer of the model.
    #[serde(default = "profile_default_hard_ceiling_seconds")]
    pub hard_ceiling_seconds: u64,
}

/// agent-coding-iteration REQ-ACI-018: a named, versioned sequence of
/// coding-attempt stages, catalog data the controller executes generically
/// instead of a fixed sequence of match arms. `id`/`version` mirror
/// `AgentProfile`'s own identity fields.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessDefinition {
    pub id: String,
    pub version: u32,
    pub stages: Vec<ProcessStage>,
}

/// One stage of a process definition. `kind: Platform` names one of the
/// controller's own deterministic primitives (REQ-ACI-009/013/011) and MUST
/// NOT carry skills or tools (checked by the server, REQ-ACI-019, since only
/// it knows the primitive registry); `kind: Model` names the variants of
/// skill this stage may use and the tools its run-scope offers.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessStage {
    pub name: String,
    pub kind: ProcessStageKind,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    /// REQ-MAR-015: when set on a `model` stage, the worker guarantees a run of the pinned compile
    /// check (`workspace__check_compilation`) after this many successful edits without one, putting
    /// its bounded output into the model's context. A reminder the model may ignore closed nothing
    /// (Run 3949c86e: 32 rounds, zero compilations), so the guarantee is platform-run, not asked.
    /// Optional and off by default; the validator refuses it on `platform` stages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_every_n_edits: Option<usize>,
    /// REQ-ACI-003: which of the stage's skill variants a failure class of the previous attempt gets
    /// (class -> skill-set slug, the slug named in `skills`). A class not listed gets the stage's first
    /// skill when it carries notes, and no variant notes otherwise -- never the next one in turn.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub variants: std::collections::BTreeMap<String, String>,
    /// The notes of the skill-sets `skills` names (slug -> notes), put there when the catalog is
    /// projected, so a chain's pinned document (REQ-ACI-020) carries the exact text it walked.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub notes: std::collections::BTreeMap<String, String>,
}

impl ProcessStage {
    /// The skill variant of this stage for an attempt whose predecessor failed with `failure_class`
    /// (`None` for a first attempt), with its notes. Only notes: the variant never changes the tools a
    /// run is offered (REQ-ACI-003).
    pub fn variant_for(&self, failure_class: Option<&str>) -> Option<(&str, &str)> {
        let by_class = failure_class.and_then(|class| self.variants.get(class));
        let slug = by_class.or_else(|| self.skills.first())?;
        let notes = self.notes.get(slug.as_str())?;
        Some((slug.as_str(), notes.as_str()))
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessStageKind {
    Platform,
    Model,
}

/// REQ-ACI-019: the controller's deterministic stage primitives that exist
/// today -- the single source of truth a `platform`-kind stage's `name` is
/// checked against when a `process-definition` version is published
/// (`apps/server::model_catalog::process_stage_problem`). Adding a name here
/// is exactly the code change REQ-ACI-019 says a genuinely new `platform`
/// primitive still requires; a `model`-kind stage names a skill variant
/// instead and is not bound by this list.
pub const KNOWN_PLATFORM_STAGE_NAMES: &[&str] = &["locate", "prove_red", "verify", "classify"];

impl ProcessDefinition {
    /// REQ-ACI-018: what a profile without `process_ref` uses -- the same
    /// stage sequence ACI8 already describes in prose, now also expressed as
    /// data so it can be diffed against a named `process-definition` and so
    /// a named one can be compared against it.
    pub fn built_in_default() -> Self {
        Self {
            id: "built-in-default".into(),
            version: 0,
            stages: vec![
                ProcessStage {
                    name: "locate".into(),
                    kind: ProcessStageKind::Platform,
                    skills: Vec::new(),
                    tools: Vec::new(),
                    variants: Default::default(),
                    notes: Default::default(),
                    check_every_n_edits: None,
                },
                // ACI28 path A: the attempt writes the task's evidence test and the platform sees it
                // fail before any product code is edited (REQ-ACI-015).
                ProcessStage {
                    name: "write_test".into(),
                    kind: ProcessStageKind::Model,
                    skills: vec!["write_test".into()],
                    tools: Vec::new(),
                    variants: Default::default(),
                    notes: Default::default(),
                    check_every_n_edits: None,
                },
                ProcessStage {
                    name: "prove_red".into(),
                    kind: ProcessStageKind::Platform,
                    skills: Vec::new(),
                    tools: Vec::new(),
                    variants: Default::default(),
                    notes: Default::default(),
                    check_every_n_edits: None,
                },
                ProcessStage {
                    name: "plan".into(),
                    kind: ProcessStageKind::Model,
                    skills: vec!["plan".into()],
                    tools: Vec::new(),
                    variants: Default::default(),
                    notes: Default::default(),
                    check_every_n_edits: None,
                },
                ProcessStage {
                    name: "edit".into(),
                    kind: ProcessStageKind::Model,
                    skills: vec!["edit".into()],
                    tools: Vec::new(),
                    variants: Default::default(),
                    notes: Default::default(),
                    check_every_n_edits: None,
                },
                ProcessStage {
                    name: "verify".into(),
                    kind: ProcessStageKind::Platform,
                    skills: Vec::new(),
                    tools: Vec::new(),
                    variants: Default::default(),
                    notes: Default::default(),
                    check_every_n_edits: None,
                },
                ProcessStage {
                    name: "classify".into(),
                    kind: ProcessStageKind::Platform,
                    skills: Vec::new(),
                    tools: Vec::new(),
                    variants: Default::default(),
                    notes: Default::default(),
                    check_every_n_edits: None,
                },
            ],
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskRequirements {
    pub required_capabilities: Vec<String>,
    #[serde(default)]
    pub optional_capabilities: Vec<String>,
    pub minimum_isolation: IsolationClass,
}

/// The product role is part of dispatch identity. Explore and coding workers
/// may share a model deployment, but they must not be interchangeable merely
/// because their model happens to be ready.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileRole {
    Explore,
    #[default]
    Coding,
    /// Writes the OpenSpec proposal for an approved conversation (`agent-authored-proposal`).
    Propose,
    /// Read-only AI reviewer of a merge request (`managed-mr-ai-review`): it never writes git,
    /// opens a merge request or decides anything; its result is findings text.
    Reviewer,
    /// Read-only synthesis profile that summarizes all reviewer findings for one stage.
    Supervisor,
}

/// A reference to a secret in the platform SecretStore. It intentionally has
/// no field that can carry the credential value.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SecretRef {
    pub store: String,
    pub name: String,
    #[serde(default)]
    pub version: Option<u32>,
}

/// Model-specific presentation settings for platform-generated tool skills.
/// The profile is optional so older deployments keep the explicit no-skills
/// behavior while the catalog remains forward-compatible only through fields
/// declared here.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillProfile {
    pub max_chars: usize,
    pub form: SkillForm,
    #[serde(default)]
    pub tools: Option<Vec<String>>,
    /// The administrator's notes for this model, put after the tool cards
    /// (`model-skill-binding`). Left out of the serialized profile when absent, so
    /// a deployment without notes gives the Job exactly what it gave before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// How many of the last `propose` rounds offer only the tools that end a proposal
    /// (`harness-token-economy`, REQ-HTE-002). Absent: the harness default. Left out of the
    /// serialized profile when absent, like `notes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_deadline_rounds: Option<usize>,
    /// How many characters of a file one `get_file_content` result shows the model before it must ask for the next page
    /// (`harness-token-economy`, D2). Absent: `DEFAULT_FILE_PAGE_CHARS`. Left out of the serialized profile when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_page_chars: Option<usize>,
}

/// The page of a file read that the model is shown when the deployment says nothing (3 KB, about fifty lines).
pub const DEFAULT_FILE_PAGE_CHARS: usize = 3 * 1024;
/// The bounds of `skills.file_page_chars`: the platform returns at most 400 lines per read, and a page under 512 characters is no page.
pub const FILE_PAGE_CHARS_RANGE: std::ops::RangeInclusive<usize> = 512..=65_536;

impl SkillProfile {
    pub fn validate(&self) -> Result<(), String> {
        if self.max_chars == 0 {
            return Err("skills.max_chars must be greater than zero".into());
        }
        if let Some(rounds) = self.write_deadline_rounds
            && !(1..propose::MAX_ROUNDS).contains(&rounds)
        {
            return Err(format!(
                "skills.write_deadline_rounds must be between 1 and {}",
                propose::MAX_ROUNDS - 1
            ));
        }
        if let Some(chars) = self.file_page_chars
            && !FILE_PAGE_CHARS_RANGE.contains(&chars)
        {
            return Err(format!(
                "skills.file_page_chars must be between {} and {}",
                FILE_PAGE_CHARS_RANGE.start(),
                FILE_PAGE_CHARS_RANGE.end()
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SkillForm {
    JsonCall,
    Native,
}

/// How much of an earlier conversation an explorer may be shown, per
/// deployment. Absent means the model answers without history (a small model
/// may do worse with a long prompt); the field is declared here because the
/// catalog denies unknown fields, so it cannot be dropped silently.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryProfile {
    pub max_chars: usize,
}

impl HistoryProfile {
    pub fn validate(&self) -> Result<(), String> {
        if self.max_chars == 0 {
            return Err("history.max_chars must be greater than zero".into());
        }
        Ok(())
    }
}

/// When a read-only result stops being repeated in the request to the model: once it is older than
/// `window_rounds` tool rounds and longer than `min_chars`, the request carries a pointer to it
/// instead (`harness-token-economy`, REQ-HTE-001). Its own deployment field, apart from
/// `history.max_chars`, which is the conversation budget of an explorer. Absent: the defaults.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MaskingProfile {
    pub window_rounds: usize,
    pub min_chars: usize,
}

impl MaskingProfile {
    pub fn validate(&self) -> Result<(), String> {
        if self.window_rounds == 0 {
            return Err("masking.window_rounds must be greater than zero".into());
        }
        if self.min_chars == 0 {
            return Err("masking.min_chars must be greater than zero".into());
        }
        Ok(())
    }
}

impl Default for MaskingProfile {
    /// The window the coding loop has always kept whole, and a result worth a pointer of about 300 characters.
    fn default() -> Self {
        Self {
            window_rounds: 4,
            min_chars: 1000,
        }
    }
}

/// The bound on the input of a coding request, per deployment (`managed-agent-operability`, REQ-MAR-006, D5): when the estimate of the
/// request copy passes `high_chars`, old completed read-only results are replaced by pointers in one step until it is at `low_chars`;
/// between such steps the request is only appended to. If what must stay does not fit under `high_chars`, the request is refused before
/// it is sent. Its own deployment field, apart from `masking` (a window by age, which changes the request every round). Absent: the defaults.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InputBudgetProfile {
    pub high_chars: usize,
    pub low_chars: usize,
}

impl InputBudgetProfile {
    pub fn validate(&self) -> Result<(), String> {
        if self.low_chars == 0 {
            return Err("input_budget.low_chars must be greater than zero".into());
        }
        if self.high_chars <= self.low_chars {
            return Err(
                "input_budget.high_chars must be greater than input_budget.low_chars".into(),
            );
        }
        Ok(())
    }
}

impl Default for InputBudgetProfile {
    /// 400 000 characters, about 100 000 tokens, was the limit of a coding request before the bound was a setting (it kept every request
    /// inside the context windows the coding role is admitted to); a step frees a quarter of it.
    fn default() -> Self {
        Self {
            high_chars: 400_000,
            low_chars: 300_000,
        }
    }
}

/// The cut of the output of a command the model asks for, per deployment (`harness-token-economy`, REQ-HTE-005, D10): a longer output is cut
/// from the middle to this many bytes when it is written to the history. Absent: 64 KB, which was the limit when it was a constant.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommandOutputProfile {
    pub max_bytes: usize,
}

impl CommandOutputProfile {
    pub fn validate(&self) -> Result<(), String> {
        if self.max_bytes == 0 {
            return Err("command_output.max_bytes must be greater than zero".into());
        }
        Ok(())
    }
}

impl Default for CommandOutputProfile {
    fn default() -> Self {
        Self {
            max_bytes: 64 * 1024,
        }
    }
}

fn deserialize_input_budget_profile<'de, D>(
    deserializer: D,
) -> Result<Option<InputBudgetProfile>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let profile = Option::<InputBudgetProfile>::deserialize(deserializer)?;
    if let Some(profile) = &profile {
        profile.validate().map_err(serde::de::Error::custom)?;
    }
    Ok(profile)
}

fn deserialize_command_output_profile<'de, D>(
    deserializer: D,
) -> Result<Option<CommandOutputProfile>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let profile = Option::<CommandOutputProfile>::deserialize(deserializer)?;
    if let Some(profile) = &profile {
        profile.validate().map_err(serde::de::Error::custom)?;
    }
    Ok(profile)
}

fn deserialize_masking_profile<'de, D>(deserializer: D) -> Result<Option<MaskingProfile>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let profile = Option::<MaskingProfile>::deserialize(deserializer)?;
    if let Some(profile) = &profile {
        profile.validate().map_err(serde::de::Error::custom)?;
    }
    Ok(profile)
}

fn deserialize_history_profile<'de, D>(deserializer: D) -> Result<Option<HistoryProfile>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let profile = Option::<HistoryProfile>::deserialize(deserializer)?;
    if let Some(profile) = &profile {
        profile.validate().map_err(serde::de::Error::custom)?;
    }
    Ok(profile)
}

fn deserialize_skill_profile<'de, D>(deserializer: D) -> Result<Option<SkillProfile>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let profile = Option::<SkillProfile>::deserialize(deserializer)?;
    if let Some(profile) = &profile {
        profile.validate().map_err(serde::de::Error::custom)?;
    }
    Ok(profile)
}

impl SecretRef {
    pub fn validate(&self) -> Result<(), String> {
        if self.store.trim().is_empty() || self.name.trim().is_empty() {
            return Err("secret reference requires store and name".into());
        }
        if self.store.chars().any(char::is_whitespace) || self.name.chars().any(char::is_whitespace)
        {
            return Err("secret reference cannot contain whitespace".into());
        }
        Ok(())
    }
}

/// Seconds of silence after which a worker gives a model request up when its deployment names no other value.
pub const DEFAULT_MODEL_REQUEST_TIMEOUT_SECONDS: u64 = 180;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModelDeployment {
    pub id: String,
    pub version: u32,
    pub provider: String,
    pub model_id: String,
    pub base_url: String,
    /// Names the harness adapter/protocol contract used by the worker.
    pub compatibility_profile: String,
    pub credential_ref: SecretRef,
    #[serde(default, deserialize_with = "deserialize_skill_profile")]
    pub skills: Option<SkillProfile>,
    #[serde(default, deserialize_with = "deserialize_history_profile")]
    pub history: Option<HistoryProfile>,
    #[serde(default, deserialize_with = "deserialize_masking_profile")]
    pub masking: Option<MaskingProfile>,
    /// Left out of the serialized deployment when absent, so a feed without the field stays what an older controller reads.
    #[serde(
        default,
        deserialize_with = "deserialize_input_budget_profile",
        skip_serializing_if = "Option::is_none"
    )]
    pub input_budget: Option<InputBudgetProfile>,
    /// The cut of the output of a command the model asks for (REQ-HTE-005). Left out of the serialized deployment when absent, as `input_budget`.
    #[serde(
        default,
        deserialize_with = "deserialize_command_output_profile",
        skip_serializing_if = "Option::is_none"
    )]
    pub command_output: Option<CommandOutputProfile>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// True only when enabled and the current provider/model configuration has
    /// a successful verification or an explicit administrator acceptance.
    pub ready: bool,
    /// Why a deployment that is otherwise enabled is not ready: `configuration:<profile>.<field>` when the catalog could not
    /// parse its `skills`, `history` or `masking` (REQ-MAR-001). `None` when it is ready or simply not marked so. Like
    /// `AgentProfile::unready_reason`; a controller older than this field refuses the feed that carries it, so it is updated first.
    #[serde(default)]
    pub unready_reason: Option<String>,
    pub max_concurrency: u32,
    /// Seconds of silence from the provider after which the worker gives a model request up; the deployment's own
    /// setting. `None` means the default of the worker (180 s).
    #[serde(default)]
    pub request_timeout_seconds: Option<u64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileAssignmentEffect {
    Allow,
    Deny,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProfileAssignmentScope {
    Organization { organization_id: String },
    Repository { repo_id: String },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileAssignment {
    pub profile_id: String,
    pub profile_version: u32,
    pub scope: ProfileAssignmentScope,
    pub effect: ProfileAssignmentEffect,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileRuntime {
    pub profile_id: String,
    pub profile_version: u32,
    /// Organization that owns this runtime and its profile in the platform catalog.
    /// Absent only in legacy single-repository development catalogs.
    #[serde(default)]
    pub organization_id: Option<String>,
    pub role: ProfileRole,
    pub deployment_id: String,
    pub deployment_version: u32,
    pub priority: i32,
    pub max_concurrency: u32,
    #[serde(default)]
    pub allowed_networks: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GrantInputs {
    pub requested_tools: Vec<String>,
    pub task_allowed_tools: Vec<String>,
    pub policy_allowed_tools: Vec<String>,
    pub requested_deadline_seconds: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct RunGrant {
    pub profile_id: String,
    pub profile_version: u32,
    pub tools: Vec<String>,
    pub deadline_seconds: u64,
    pub isolation: IsolationClass,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ManagedRunIntent {
    pub operation_key: String,
    pub task_id: String,
    pub repo_id: String,
    pub profile_id: String,
    pub profile_version: u32,
    pub grant: RunGrant,
}

impl ManagedRunIntent {
    pub fn new(
        operation_key: impl Into<String>,
        task_id: impl Into<String>,
        repo_id: impl Into<String>,
        grant: RunGrant,
    ) -> Self {
        Self {
            operation_key: operation_key.into(),
            task_id: task_id.into(),
            repo_id: repo_id.into(),
            profile_id: grant.profile_id.clone(),
            profile_version: grant.profile_version,
            grant,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GrantError {
    EmptyToolIntersection,
    InvalidDeadline,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfileSelection {
    pub profile: AgentProfile,
    pub excluded: Vec<String>,
    pub unmatched_optional_capabilities: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DispatchRequest {
    pub repo_id: String,
    pub organization_id: Option<String>,
    pub role: ProfileRole,
    pub requirements: TaskRequirements,
    /// Number of currently active attempts, keyed by `profile_id@version`.
    /// Capacity is evaluated before a Job is created.
    pub in_flight: std::collections::BTreeMap<String, u32>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DispatchSelection {
    pub profile: AgentProfile,
    pub runtime: ProfileRuntime,
    pub deployment: ModelDeployment,
    pub excluded: Vec<String>,
    pub unmatched_optional_capabilities: Vec<String>,
}

impl DispatchSelection {
    /// Returns the legacy profile-only view for callers that build the
    /// Kubernetes resource specification. The model deployment remains
    /// available on the dispatch selection for worker environment binding.
    pub fn profile_selection(&self) -> ProfileSelection {
        ProfileSelection {
            profile: self.profile.clone(),
            excluded: self.excluded.clone(),
            unmatched_optional_capabilities: self.unmatched_optional_capabilities.clone(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DispatchError {
    NoEligibleProfile { excluded: Vec<String> },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileCatalog {
    pub profiles: Vec<AgentProfile>,
}

impl ProfileCatalog {
    pub fn from_json(payload: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(payload)
    }

    pub fn select(
        &self,
        requirements: &TaskRequirements,
    ) -> Result<ProfileSelection, ProfileError> {
        select_profile(self.profiles.clone(), requirements)
    }
}

/// Versioned internal worker catalog. Kept separate from the legacy runtime
/// profile list so an old controller configuration cannot accidentally claim
/// to support model deployments or repository assignments it does not carry.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchCatalog {
    pub profiles: Vec<AgentProfile>,
    #[serde(default)]
    pub deployments: Vec<ModelDeployment>,
    #[serde(default)]
    pub runtimes: Vec<ProfileRuntime>,
    #[serde(default)]
    pub assignments: Vec<ProfileAssignment>,
    /// agent-coding-iteration REQ-ACI-018: named stage sequences a profile
    /// may reference by `process_ref`.
    #[serde(default)]
    pub processes: Vec<ProcessDefinition>,
    /// agent-images-and-run-journal D5 (REQ-ARI-004): each organization's dictionary of stack tags (language, stack, framework), by
    /// organization id. A task tag in its organization's dictionary is a requirement, not a hint.
    #[serde(default)]
    pub stack_dictionaries: std::collections::BTreeMap<String, Vec<String>>,
}

/// A profile's image stack tags travel as capabilities with this prefix (`stack:rust`), so a stack requirement of a task is an ordinary
/// required capability: the profile that lacks it is excluded, with the reason `missing_capability:stack:<tag>`.
pub const STACK_CAPABILITY_PREFIX: &str = "stack:";

impl DispatchCatalog {
    /// Splits a task's tags (REQ-ARI-004): those in the dictionary of the task's organization become required stack capabilities, the
    /// others stay hints. When the organization is not known, every dictionary counts -- a stack tag is never relaxed into a hint just
    /// because the lookup failed. A tag in no dictionary (`urgent-fix`) limits nothing.
    pub fn split_task_tags(
        &self,
        organization_id: Option<&str>,
        tags: &[String],
    ) -> (Vec<String>, Vec<String>) {
        let in_dictionary =
            |tag: &str| match organization_id.and_then(|org| self.stack_dictionaries.get(org)) {
                Some(dictionary) => dictionary.iter().any(|known| known == tag),
                None if organization_id.is_some() => false,
                None => self
                    .stack_dictionaries
                    .values()
                    .any(|dictionary| dictionary.iter().any(|known| known == tag)),
            };
        let (mut stacks, mut hints) = (Vec::new(), Vec::new());
        for tag in tags {
            if in_dictionary(tag) {
                let capability = format!("{STACK_CAPABILITY_PREFIX}{tag}");
                if !stacks.contains(&capability) {
                    stacks.push(capability);
                }
            } else {
                hints.push(tag.clone());
            }
        }
        (stacks, hints)
    }

    /// The first required stack for which no profile of this role, assigned to this repository and ready, carries the stack -- the case
    /// that is not a matter of waiting for a free slot but of the organization having no image of that stack. `None` when every
    /// required stack exists somewhere (a different reason then keeps the task back).
    pub fn missing_stack(&self, request: &DispatchRequest) -> Option<String> {
        request
            .requirements
            .required_capabilities
            .iter()
            .filter_map(|capability| capability.strip_prefix(STACK_CAPABILITY_PREFIX))
            .find(|stack| {
                let wanted = format!("{STACK_CAPABILITY_PREFIX}{stack}");
                !self.runtimes.iter().any(|runtime| {
                    runtime.role == request.role
                        && self.assignment_allows(runtime, request)
                        && self.profiles.iter().any(|profile| {
                            profile.id == runtime.profile_id
                                && profile.version == runtime.profile_version
                                && profile.ready
                                && profile.capabilities.contains(&wanted)
                        })
                        && self.deployments.iter().any(|deployment| {
                            deployment.id == runtime.deployment_id
                                && deployment.version == runtime.deployment_version
                                && deployment.ready
                        })
                })
            })
            .map(str::to_owned)
    }

    /// Restricts selection to one profile, retaining the shared dispatch rules.
    /// An absent version resolves the current version without historical fallback.
    pub fn for_profile(&self, profile_id: &str, version: Option<u32>) -> Self {
        let version = version.or_else(|| {
            self.profiles
                .iter()
                .filter(|profile| profile.id == profile_id)
                .map(|profile| profile.version)
                .max()
        });
        let mut eligible = self.clone();
        eligible
            .profiles
            .retain(|profile| profile.id == profile_id && Some(profile.version) == version);
        eligible.runtimes.retain(|runtime| {
            runtime.profile_id == profile_id && Some(runtime.profile_version) == version
        });
        eligible
    }

    pub fn from_json(payload: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(payload)
    }

    /// REQ-ACI-018: the process a profile's cycle actually uses -- the named
    /// one if `process_ref` resolves in this catalog, the built-in default
    /// otherwise (an absent `process_ref`, or -- defensively -- one that does
    /// not resolve, though the platform's own reference check makes that
    /// case unreachable through ordinary catalog writes).
    pub fn process_for(&self, profile: &AgentProfile) -> std::borrow::Cow<'_, ProcessDefinition> {
        profile
            .process_ref
            .as_deref()
            .and_then(|slug| self.processes.iter().find(|process| process.id == slug))
            .map(std::borrow::Cow::Borrowed)
            .unwrap_or_else(|| std::borrow::Cow::Owned(ProcessDefinition::built_in_default()))
    }

    /// Select a coding worker for the managed controller's current request.
    /// The event loop supplies only capability requirements; repository
    /// assignment and in-flight accounting are added when a richer caller
    /// has those facts available.  An empty assignment list is deliberately
    /// the explicit development default, not an implicit credential grant.
    pub fn select(
        &self,
        requirements: &TaskRequirements,
    ) -> Result<ProfileSelection, ProfileError> {
        self.dispatch(&DispatchRequest {
            repo_id: String::new(),
            organization_id: None,
            role: ProfileRole::Coding,
            requirements: requirements.clone(),
            in_flight: std::collections::BTreeMap::new(),
        })
        .map(|selection| ProfileSelection {
            profile: selection.profile,
            excluded: selection.excluded,
            unmatched_optional_capabilities: selection.unmatched_optional_capabilities,
        })
        .map_err(|error| match error {
            DispatchError::NoEligibleProfile { excluded } => {
                ProfileError::NoReadyProfile { excluded }
            }
        })
    }

    /// Selects one internal worker from the versioned profile/deployment
    /// catalog. Every rejection is retained so a queued task can explain
    /// whether it is unassigned, not ready, incompatible, or at capacity.
    pub fn dispatch(&self, request: &DispatchRequest) -> Result<DispatchSelection, DispatchError> {
        let mut runtimes = self.runtimes.clone();
        runtimes.sort_by(|left, right| {
            right
                .priority
                .cmp(&left.priority)
                .then(left.profile_id.cmp(&right.profile_id))
                .then(right.profile_version.cmp(&left.profile_version))
        });
        let mut excluded = Vec::new();
        for runtime in runtimes {
            let key = format!("{}@{}", runtime.profile_id, runtime.profile_version);
            let profile = match self.profiles.iter().find(|profile| {
                profile.id == runtime.profile_id && profile.version == runtime.profile_version
            }) {
                Some(profile) => profile,
                None => {
                    excluded.push(format!("{key}:missing_profile"));
                    continue;
                }
            };
            let deployment = match self.deployments.iter().find(|deployment| {
                deployment.id == runtime.deployment_id
                    && deployment.version == runtime.deployment_version
            }) {
                Some(deployment) => deployment,
                None => {
                    excluded.push(format!("{key}:missing_deployment"));
                    continue;
                }
            };
            if runtime.role != request.role {
                excluded.push(format!("{key}:role_mismatch"));
                continue;
            }
            if !self.assignment_allows(&runtime, request) {
                excluded.push(format!("{key}:not_assigned"));
                continue;
            }
            if !profile.ready || !deployment.ready {
                let reason = if !profile.ready {
                    profile.unready_reason.as_deref()
                } else {
                    deployment.unready_reason.as_deref()
                };
                excluded.push(format!("{key}:{}", reason.unwrap_or("not_ready")));
                continue;
            }
            if profile.isolation < request.requirements.minimum_isolation {
                excluded.push(format!("{key}:insufficient_isolation"));
                continue;
            }
            let has_capability = |required: &String| {
                profile
                    .capabilities
                    .iter()
                    .any(|capability| capability == required)
                    || deployment
                        .capabilities
                        .iter()
                        .any(|capability| capability == required)
            };
            if let Some(missing) = request
                .requirements
                .required_capabilities
                .iter()
                .find(|required| !has_capability(required))
            {
                excluded.push(format!("{key}:missing_capability:{missing}"));
                continue;
            }
            let limit = runtime.max_concurrency.min(deployment.max_concurrency);
            if limit == 0 {
                excluded.push(format!("{key}:concurrency_disabled"));
                continue;
            }
            if request.in_flight.get(&key).copied().unwrap_or_default() >= limit {
                excluded.push(format!("{key}:at_capacity"));
                continue;
            }
            if let Err(reason) = deployment.credential_ref.validate() {
                excluded.push(format!("{key}:invalid_credential_ref:{reason}"));
                continue;
            }
            let unmatched_optional_capabilities = request
                .requirements
                .optional_capabilities
                .iter()
                .filter(|hint| !has_capability(hint))
                .cloned()
                .collect();
            return Ok(DispatchSelection {
                profile: profile.clone(),
                runtime,
                deployment: deployment.clone(),
                excluded,
                unmatched_optional_capabilities,
            });
        }
        Err(DispatchError::NoEligibleProfile { excluded })
    }

    fn assignment_allows(&self, runtime: &ProfileRuntime, request: &DispatchRequest) -> bool {
        if runtime
            .organization_id
            .as_ref()
            .is_some_and(|owner| request.organization_id.as_ref() != Some(owner))
        {
            return false;
        }
        let matches = self.assignments.iter().filter(|assignment| {
            if assignment.profile_id != runtime.profile_id
                || assignment.profile_version != runtime.profile_version
            {
                return false;
            }
            match &assignment.scope {
                ProfileAssignmentScope::Repository { repo_id } => repo_id == &request.repo_id,
                ProfileAssignmentScope::Organization { organization_id } => {
                    request.organization_id.as_ref() == Some(organization_id)
                }
            }
        });
        // A catalog without assignments is the explicitly configured
        // development mode, but platform-owned runtimes remain organization scoped.
        if self.assignments.is_empty() {
            return true;
        }
        let mut allowed = false;
        for assignment in matches {
            match assignment.effect {
                ProfileAssignmentEffect::Deny => return false,
                ProfileAssignmentEffect::Allow => allowed = true,
            }
        }
        allowed
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ManagedJobSpec {
    pub name: String,
    pub operation_key: String,
    pub image_digest: String,
    pub service_account: String,
    pub runtime_class: Option<String>,
    pub cpu_limit: String,
    pub memory_limit: String,
    pub deadline_seconds: u64,
    /// run-time-limits REQ-RTL-001: how long the worker may see no progress of a command before it stops it.
    pub idle_seconds: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JobPhase {
    Pending,
    Running,
    Succeeded,
    Failed,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObservedJob {
    pub name: String,
    pub operation_key: String,
    pub phase: JobPhase,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReconcileAction {
    Create(ManagedJobSpec),
    Adopt(ObservedJob),
    Wait(String),
    Block(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProfileError {
    NoReadyProfile { excluded: Vec<String> },
    InvalidImageDigest,
    InvalidDeadline,
}

/// Selects deterministically and records why every rejected profile was not
/// eligible. Capabilities are matching hints only; they never grant tools or
/// credentials.
pub fn select_profile(
    mut profiles: Vec<AgentProfile>,
    requirements: &TaskRequirements,
) -> Result<ProfileSelection, ProfileError> {
    profiles.sort_by(|left, right| {
        left.id
            .cmp(&right.id)
            .then(right.version.cmp(&left.version))
    });
    let mut excluded = Vec::new();
    for profile in profiles {
        let reason = if !profile.ready {
            Some(profile.unready_reason.as_deref().unwrap_or("not_ready"))
        } else if profile.isolation < requirements.minimum_isolation {
            Some("insufficient_isolation")
        } else if requirements.required_capabilities.iter().any(|required| {
            !profile
                .capabilities
                .iter()
                .any(|capability| capability == required)
        }) {
            Some("missing_capability")
        } else {
            None
        };
        if let Some(reason) = reason {
            excluded.push(format!("{}@{}:{reason}", profile.id, profile.version));
        } else {
            let unmatched_optional_capabilities = requirements
                .optional_capabilities
                .iter()
                .filter(|hint| {
                    !profile
                        .capabilities
                        .iter()
                        .any(|capability| capability == *hint)
                })
                .cloned()
                .collect();
            return Ok(ProfileSelection {
                profile,
                excluded,
                unmatched_optional_capabilities,
            });
        }
    }
    Err(ProfileError::NoReadyProfile { excluded })
}

/// Constructs a grant by intersection only. A task or profile can narrow
/// access, but no input can widen the profile/policy boundary.
pub fn build_run_grant(
    profile: &AgentProfile,
    inputs: &GrantInputs,
) -> Result<RunGrant, GrantError> {
    if inputs.requested_deadline_seconds == 0 || profile.deadline_seconds == 0 {
        return Err(GrantError::InvalidDeadline);
    }
    let tools = inputs
        .requested_tools
        .iter()
        .filter(|tool| {
            profile
                .allowed_tools
                .iter()
                .any(|allowed| allowed == "*" || allowed == *tool)
                && inputs
                    .task_allowed_tools
                    .iter()
                    .any(|allowed| allowed == *tool)
                && inputs
                    .policy_allowed_tools
                    .iter()
                    .any(|allowed| allowed == *tool)
        })
        .cloned()
        .collect::<Vec<_>>();
    if tools.is_empty() && !inputs.requested_tools.is_empty() {
        return Err(GrantError::EmptyToolIntersection);
    }
    Ok(RunGrant {
        profile_id: profile.id.clone(),
        profile_version: profile.version,
        tools,
        deadline_seconds: inputs
            .requested_deadline_seconds
            .min(profile.deadline_seconds),
        isolation: profile.isolation,
    })
}

pub fn build_job_spec(
    operation_key: &str,
    selection: &ProfileSelection,
) -> Result<ManagedJobSpec, ProfileError> {
    let profile = &selection.profile;
    if !profile.image_digest.contains("@sha256:") {
        return Err(ProfileError::InvalidImageDigest);
    }
    if profile.hard_ceiling_seconds == 0 || profile.idle_seconds == 0 {
        return Err(ProfileError::InvalidDeadline);
    }
    Ok(ManagedJobSpec {
        name: kubernetes_label_value(&format!("agent-{operation_key}")),
        operation_key: operation_key.to_owned(),
        image_digest: profile.image_digest.clone(),
        service_account: profile.service_account.clone(),
        runtime_class: (profile.isolation == IsolationClass::Kata).then(|| "kata-qemu".into()),
        cpu_limit: profile.cpu_limit.clone(),
        memory_limit: profile.memory_limit.clone(),
        // The Job's `activeDeadlineSeconds` is the emergency ceiling and nothing else (REQ-RTL-002); the profile's `deadline_seconds`
        // stays what a run grant is bounded by.
        deadline_seconds: profile.hard_ceiling_seconds,
        idle_seconds: profile.idle_seconds,
    })
}

/// Converts a durable operation identity into a DNS-1123-compatible value.
/// Long values retain a readable prefix and a stable digest suffix so both
/// Kubernetes object names and labels stay within their 63-byte boundary.
pub fn kubernetes_label_value(value: &str) -> String {
    let mut normalized = String::with_capacity(value.len());
    let mut previous_was_separator = false;
    for character in value.chars() {
        if character.is_ascii_alphanumeric() {
            normalized.push(character.to_ascii_lowercase());
            previous_was_separator = false;
        } else if !previous_was_separator && !normalized.is_empty() {
            normalized.push('-');
            previous_was_separator = true;
        }
    }
    while normalized.ends_with('-') {
        normalized.pop();
    }
    if normalized.is_empty() {
        normalized.push_str("value");
    }
    if normalized.len() <= KUBERNETES_LABEL_MAX_LENGTH {
        return normalized;
    }
    let digest = Sha256::digest(value.as_bytes());
    let suffix = digest[..KUBERNETES_HASH_LENGTH / 2]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let prefix_length = KUBERNETES_LABEL_MAX_LENGTH - 1 - suffix.len();
    let prefix = normalized[..prefix_length].trim_end_matches('-');
    format!("{prefix}-{suffix}")
}

/// Reconciles one durable intent against the observed Job set. Matching is by
/// the immutable operation key, never by a generated name or event offset.
/// More than one active match is a hard blocker: the controller must not pick
/// one arbitrarily and hide a duplicate execution.
pub fn reconcile_job(
    operation_key: &str,
    intent_exists: bool,
    spec: ManagedJobSpec,
    observed: &[ObservedJob],
) -> ReconcileAction {
    let matches: Vec<_> = observed
        .iter()
        .filter(|job| job.operation_key == operation_key)
        .cloned()
        .collect();
    if matches.len() > 1 {
        return ReconcileAction::Block(format!(
            "multiple jobs share operation key {operation_key}"
        ));
    }
    if let Some(job) = matches.into_iter().next() {
        return match job.phase {
            JobPhase::Pending | JobPhase::Running => ReconcileAction::Adopt(job),
            JobPhase::Succeeded | JobPhase::Failed => ReconcileAction::Wait(job.name),
            JobPhase::Unknown => {
                ReconcileAction::Block(format!("job {} has unknown phase", job.name))
            }
        };
    }
    if intent_exists {
        ReconcileAction::Create(spec)
    } else {
        ReconcileAction::Block("job intent is missing".into())
    }
}

/// Where a claimable task is executed.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DispatchMode {
    /// An already-running external worker claims the task.
    External,
    /// The controller starts and owns the managed execution.
    Managed,
    /// The controller may start managed execution while external workers
    /// remain valid consumers of the same task queue.
    Mixed,
}

/// The controller's operator-facing switch and dispatch mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ControllerConfig {
    pub enabled: bool,
    pub mode: DispatchMode,
}

/// The subset of `task_status_changed` consumed by the controller. The
/// controller receives the event after the platform has committed the task
/// transition; it never owns or mutates the queue.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct TaskStatusEvent {
    pub task_id: String,
    pub repo_id: String,
    pub old_status: String,
    pub new_status: String,
    #[serde(default)]
    pub skill_tags: Vec<String>,
    /// Set by the platform when the task has a plan behind it: adopted from
    /// an OpenSpec change or opened for an MR. An event without the field
    /// (older platform, replayed backlog) is not ready.
    #[serde(default)]
    pub coding_ready: bool,
}

/// Prefix of the tag that names the managed agent a task asks for: `agent:managed` is any managed agent, any other
/// `agent:<name>` is a capability the profile or its model deployment has to carry (`agent:deepseek-v4-pro`), so the
/// operator decides in the catalog which deployment answers to which name.
pub const AGENT_TAG_PREFIX: &str = "agent:";

/// The generic request for a managed agent, any profile; `coding` is the older spelling of it.
const ANY_MANAGED_AGENT_TAGS: [&str; 2] = ["agent:managed", "coding"];

/// True when the task asks for a managed agent: an `agent:*` tag, the legacy `coding`, a role tag (`explore`, `propose`)
/// or a pinned product-process profile. Every other tag is about the task, not a request to run an agent on it.
pub fn requests_managed_agent(skill_tags: &[String]) -> bool {
    skill_tags.iter().any(|tag| {
        let tag = tag.trim();
        let lower = tag.to_ascii_lowercase();
        (lower.starts_with(AGENT_TAG_PREFIX) && lower.len() > AGENT_TAG_PREFIX.len())
            || tag.starts_with("product-process-profile:")
            || matches!(lower.as_str(), "coding" | "explore" | "propose")
    })
}

/// The `agent:<name>` tags of a task that name a specific agent (not the generic `agent:managed`); each is a capability
/// the selected profile or deployment must carry.
pub fn agent_capability_tags(skill_tags: &[String]) -> Vec<String> {
    let mut named: Vec<String> = skill_tags
        .iter()
        .map(|tag| tag.trim().to_ascii_lowercase())
        .filter(|tag| {
            tag.starts_with(AGENT_TAG_PREFIX)
                && tag.len() > AGENT_TAG_PREFIX.len()
                && !ANY_MANAGED_AGENT_TAGS.contains(&tag.as_str())
        })
        .collect();
    named.sort();
    named.dedup();
    named
}

/// Minimal durable signal for a cold recovery. It intentionally carries no
/// token, profile or file content; the controller resolves those only through
/// the platform resume boundary after validating the checkpoint.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CheckpointRecoveryEvent {
    pub repo_id: String,
    pub run_id: String,
    pub checkpoint_id: String,
}

impl CheckpointRecoveryEvent {
    pub fn from_json(payload: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(payload)
    }
}

impl TaskStatusEvent {
    /// Decodes the platform event payload without accepting an absent task
    /// identity or lifecycle state.
    pub fn from_json(payload: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(payload)
    }
}

/// A dispatch plan for one committed task event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DispatchPlan {
    pub task_id: String,
    pub repo_id: String,
    /// Stable identity for the managed execution attempt. It is deliberately
    /// independent of event offsets so redelivery and controller restarts
    /// address the same durable intent.
    pub operation_key: String,
    pub decision: DispatchDecision,
    pub skill_tags: Vec<String>,
}

impl Default for ControllerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: DispatchMode::External,
        }
    }
}

impl ControllerConfig {
    /// Parses the environment representation used by the future controller
    /// process. Unknown values fail closed instead of silently selecting a
    /// different execution path.
    pub fn from_env_values(enabled: &str, mode: &str) -> Result<Self, ConfigError> {
        let enabled = match enabled.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => true,
            "0" | "false" | "no" | "off" => false,
            value => return Err(ConfigError::InvalidEnabled(value.to_owned())),
        };
        let mode = mode
            .parse()
            .map_err(|_| ConfigError::InvalidMode(mode.to_owned()))?;
        Ok(Self { enabled, mode })
    }

    /// Computes the only side effects permitted for a task-status event.
    pub fn decision(self) -> DispatchDecision {
        if !self.enabled {
            return DispatchDecision::Disabled;
        }
        match self.mode {
            DispatchMode::External => DispatchDecision::ExternalWorker,
            DispatchMode::Managed => DispatchDecision::ManagedWorker,
            DispatchMode::Mixed => DispatchDecision::ExternalOrManaged,
        }
    }

    /// Converts one domain event into a plan. Only a transition into `open`
    /// is claimable; duplicate or unrelated lifecycle events are ignored.
    pub fn plan_for(self, event: TaskStatusEvent) -> Option<DispatchPlan> {
        if !self.enabled || event.new_status != "open" || event.old_status == "open" {
            return None;
        }
        // A task is handed to a managed agent only when it asks for one by tag
        // (see `requests_managed_agent`). A plan behind the task, or any other
        // tag (`claude-manual`, a topic), is not a request.
        if !requests_managed_agent(&event.skill_tags) {
            return None;
        }
        Some(DispatchPlan {
            operation_key: format!("managed:{}:{}", event.repo_id, event.task_id),
            task_id: event.task_id,
            repo_id: event.repo_id,
            decision: self.decision(),
            skill_tags: event.skill_tags,
        })
    }
}

impl std::str::FromStr for DispatchMode {
    type Err = ();

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "external" => Ok(Self::External),
            "managed" => Ok(Self::Managed),
            "mixed" => Ok(Self::Mixed),
            _ => Err(()),
        }
    }
}

/// Side-effect boundary returned by the pure controller policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DispatchDecision {
    Disabled,
    ExternalWorker,
    ManagedWorker,
    ExternalOrManaged,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConfigError {
    InvalidEnabled(String),
    InvalidMode(String),
}

#[cfg(test)]
mod tests {
    /// REQ-ACI-003: the variant follows the failure class of the previous attempt, never the turn. A
    /// class the stage does not map gets the stage's first skill (when it has notes), however many
    /// attempts went before; a stage with no notes has no variant to put.
    #[test]
    fn a_stage_variant_follows_the_failure_class_and_never_the_turn() {
        let stage = ProcessStage {
            name: "edit".into(),
            kind: ProcessStageKind::Model,
            skills: vec![
                "edit-plain".into(),
                "edit-compiler".into(),
                "edit-tests".into(),
            ],
            tools: Vec::new(),
            variants: [
                ("compile_error".to_owned(), "edit-compiler".to_owned()),
                ("test_failed".to_owned(), "edit-tests".to_owned()),
            ]
            .into(),
            notes: [
                ("edit-plain", "plain"),
                ("edit-compiler", "read the compiler output"),
                ("edit-tests", "read the failing test"),
            ]
            .map(|(slug, notes)| (slug.to_owned(), notes.to_owned()))
            .into(),
            check_every_n_edits: None,
        };
        assert_eq!(
            stage.variant_for(Some("compile_error")),
            Some(("edit-compiler", "read the compiler output"))
        );
        assert_eq!(
            stage.variant_for(Some("test_failed")),
            Some(("edit-tests", "read the failing test"))
        );
        // Unmapped classes and a first attempt take the default, the same each time -- not the next in the list.
        for class in [Some("no_edit"), Some("stuck"), Some("invalid_call"), None] {
            assert_eq!(
                stage.variant_for(class),
                Some(("edit-plain", "plain")),
                "{class:?}"
            );
        }
        let without_notes = ProcessStage {
            notes: Default::default(),
            ..stage
        };
        assert_eq!(without_notes.variant_for(Some("compile_error")), None);
    }

    #[test]
    fn external_unknown_result_requires_same_key_reconcile() {
        let mut operation =
            ExternalOperation::intent("op-1", "dedup-1", "dev", "deploy", "sha256:p");
        operation.response_lost();
        assert_eq!(
            operation.reconcile(ReconcileResult::NotFound),
            ReconcileDecision::RetryWithSameDedupKey
        );
    }

    #[test]
    fn unavailable_reconcile_is_bounded_retryable_but_unknown_is_blocking() {
        let mut operation =
            ExternalOperation::intent("op-1", "dedup-1", "dev", "deploy", "sha256:p");
        operation.submitted("job-1", "op-1");
        assert_eq!(
            operation.reconcile(ReconcileResult::Unavailable("connection refused".into())),
            ReconcileDecision::RetryWithSameDedupKey
        );
        assert_eq!(operation.status, ExternalOperationStatus::Unknown);

        assert!(matches!(
            operation.reconcile(ReconcileResult::Unknown(
                "provider committed but response was lost".into()
            )),
            ReconcileDecision::Block(_)
        ));
        assert_eq!(operation.status, ExternalOperationStatus::Unknown);
    }
    #[test]
    fn external_confirmation_and_duplicate_callback_are_idempotent() {
        let mut operation =
            ExternalOperation::intent("op-1", "dedup-1", "dev", "deploy", "sha256:p");
        operation.response_lost();
        assert_eq!(
            operation.reconcile(ReconcileResult::Confirmed {
                external_job_id: "job-7".into(),
                provenance: "op-1".into()
            }),
            ReconcileDecision::Complete
        );
        assert_eq!(
            operation.accept_callback("dedup-1", "op-1"),
            CallbackDecision::Duplicate
        );
    }
    #[test]
    fn external_provenance_mismatch_is_blocked() {
        let mut operation =
            ExternalOperation::intent("op-1", "dedup-1", "dev", "deploy", "sha256:p");
        operation.response_lost();
        assert!(matches!(
            operation.reconcile(ReconcileResult::Confirmed {
                external_job_id: "job-7".into(),
                provenance: "other".into()
            }),
            ReconcileDecision::Block(_)
        ));
    }

    use super::*;

    #[test]
    fn disabled_controller_has_no_dispatch_side_effect() {
        assert_eq!(
            ControllerConfig::default().decision(),
            DispatchDecision::Disabled
        );
    }

    #[test]
    fn each_mode_selects_its_declared_dispatch_boundary() {
        assert_eq!(
            ControllerConfig {
                enabled: true,
                mode: DispatchMode::External
            }
            .decision(),
            DispatchDecision::ExternalWorker
        );
        assert_eq!(
            ControllerConfig {
                enabled: true,
                mode: DispatchMode::Managed
            }
            .decision(),
            DispatchDecision::ManagedWorker
        );
        assert_eq!(
            ControllerConfig {
                enabled: true,
                mode: DispatchMode::Mixed
            }
            .decision(),
            DispatchDecision::ExternalOrManaged
        );
    }

    #[test]
    fn configuration_rejects_unknown_values() {
        assert!(matches!(
            ControllerConfig::from_env_values("maybe", "external"),
            Err(ConfigError::InvalidEnabled(_))
        ));
        assert!(matches!(
            ControllerConfig::from_env_values("true", "local"),
            Err(ConfigError::InvalidMode(_))
        ));
    }

    #[test]
    fn mode_serializes_as_operator_facing_lowercase() {
        assert_eq!(
            serde_json::to_string(&DispatchMode::Mixed).unwrap(),
            "\"mixed\""
        );
    }

    #[test]
    fn only_a_transition_into_open_is_dispatchable() {
        let config = ControllerConfig {
            enabled: true,
            mode: DispatchMode::Mixed,
        };
        let event = |old_status: &str, new_status: &str| TaskStatusEvent {
            task_id: "task-1".into(),
            repo_id: "repo-1".into(),
            old_status: old_status.into(),
            new_status: new_status.into(),
            skill_tags: vec!["agent:managed".into()],
            coding_ready: false,
        };
        assert!(config.plan_for(event("blocked", "open")).is_some());
        assert!(config.plan_for(event("open", "open")).is_none());
        assert!(config.plan_for(event("in_progress", "done")).is_none());
    }

    #[test]
    fn disabled_controller_keeps_event_non_dispatchable() {
        let event = TaskStatusEvent {
            task_id: "task-1".into(),
            repo_id: "repo-1".into(),
            old_status: "blocked".into(),
            new_status: "open".into(),
            skill_tags: Vec::new(),
            coding_ready: true,
        };
        assert!(ControllerConfig::default().plan_for(event).is_none());
    }

    #[test]
    fn only_a_task_that_asks_for_a_managed_agent_is_dispatched() {
        let config = ControllerConfig {
            enabled: true,
            mode: DispatchMode::Mixed,
        };
        let event = |tags: &[&str], coding_ready: bool| TaskStatusEvent {
            task_id: "task-1".into(),
            repo_id: "repo-1".into(),
            old_status: "created".into(),
            new_status: "open".into(),
            skill_tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            coding_ready,
        };
        // No request: untagged, blank, a plan behind the task, another tag, a topic tag.
        assert!(config.plan_for(event(&[], false)).is_none());
        assert!(config.plan_for(event(&["  "], false)).is_none());
        assert!(
            config.plan_for(event(&[], true)).is_none(),
            "a plan is not a request"
        );
        assert!(config.plan_for(event(&["claude-manual"], true)).is_none());
        assert!(
            config
                .plan_for(event(&["rust", "kubernetes"], false))
                .is_none()
        );
        assert!(
            config.plan_for(event(&["agent:"], false)).is_none(),
            "an empty agent name is no request"
        );
        // A request: an agent tag, the legacy coding, a role, a pinned profile.
        for tags in [
            &["agent:managed"][..],
            &["agent:deepseek-v4-pro"],
            &["Agent:DeepSeek"],
            &["coding"],
            &["claude-manual", "coding"],
            &["explore"],
            &["propose"],
            &["product-process-profile:p@1"],
        ] {
            assert!(
                config.plan_for(event(tags, false)).is_some(),
                "{tags:?} asks for an agent"
            );
        }
        let legacy = br#"{"task_id":"t","repo_id":"r","old_status":"created","new_status":"open"}"#;
        assert!(
            config
                .plan_for(TaskStatusEvent::from_json(legacy).unwrap())
                .is_none()
        );
    }

    #[test]
    fn a_named_agent_tag_is_a_capability_and_the_generic_ones_are_not() {
        let tags = |list: &[&str]| list.iter().map(|tag| (*tag).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            agent_capability_tags(&tags(&[
                "agent:deepseek-v4-pro",
                " Agent:DeepSeek-V4-Pro ",
                "rust"
            ])),
            vec!["agent:deepseek-v4-pro"]
        );
        assert!(agent_capability_tags(&tags(&["agent:managed", "coding", "agent:"])).is_empty());
    }

    #[test]
    fn event_decoder_preserves_tags_and_rejects_malformed_json() {
        let payload = br#"{"task_id":"task-1","repo_id":"repo-1","old_status":"blocked","new_status":"open","skill_tags":["review"]}"#;
        let event = TaskStatusEvent::from_json(payload).unwrap();
        assert_eq!(event.skill_tags, vec!["review"]);
        assert!(TaskStatusEvent::from_json(b"not-json").is_err());
    }

    fn profile(id: &str, version: u32, ready: bool, isolation: IsolationClass) -> AgentProfile {
        AgentProfile {
            unready_reason: None,
            id: id.into(),
            version,
            ready,
            capabilities: vec!["rust".into()],
            allowed_tools: vec!["read_repo".into(), "write_repo".into()],
            isolation,
            image_digest: "registry.example/agent@sha256:abc".into(),
            service_account: "agent-runner".into(),
            cpu_limit: "2".into(),
            memory_limit: "2Gi".into(),
            deadline_seconds: 900,
            max_attempts: 3,
            escalation_depth: 1,
            advisor_consultations_per_attempt: 1,
            max_model_rounds: 32,
            max_tool_calls: 256,
            budget_source: ProfileBudgetSource::Profile,
            process_ref: None,
            advisor_deployment: None,
            provider_retry_delay_seconds: 300,
            max_model_limit_wait_seconds: 172_800,
            idle_seconds: 900,
            hard_ceiling_seconds: 14_400,
        }
    }

    /// run-time-limits 2.2 (REQ-RTL-002): the Job's `activeDeadlineSeconds` is the profile's emergency ceiling, hours and not the 30 minutes
    /// that killed 10 of the 24 trials of the first baseline run; a change of the profile's field changes the Job with no rebuild.
    #[test]
    fn a_job_deadline_is_the_hard_ceiling_of_its_profile() {
        let mut selected = profile("coding", 1, true, IsolationClass::Standard);
        selected.deadline_seconds = 1_800;
        selected.hard_ceiling_seconds = 14_400;
        let selection = |profile: AgentProfile| ProfileSelection {
            profile,
            excluded: Vec::new(),
            unmatched_optional_capabilities: Vec::new(),
        };
        assert_eq!(
            build_job_spec("op", &selection(selected.clone()))
                .unwrap()
                .deadline_seconds,
            14_400
        );
        selected.hard_ceiling_seconds = 5_000;
        selected.idle_seconds = 1_234;
        let built = build_job_spec("op", &selection(selected.clone())).unwrap();
        assert_eq!(
            (built.deadline_seconds, built.idle_seconds),
            (5_000, 1_234),
            "the fields of the profile, not constants"
        );
        selected.hard_ceiling_seconds = 0;
        assert_eq!(
            build_job_spec("op", &selection(selected)).unwrap_err(),
            ProfileError::InvalidDeadline
        );
    }

    /// A profile that names no limits runs with the defaults the change recommends (900 s without progress, a 4 hour ceiling).
    #[test]
    fn a_profile_that_names_no_run_limits_gets_the_defaults() {
        let mut value =
            serde_json::to_value(profile("coding", 3, true, IsolationClass::Standard)).unwrap();
        value.as_object_mut().unwrap().remove("idle_seconds");
        value
            .as_object_mut()
            .unwrap()
            .remove("hard_ceiling_seconds");
        let parsed: AgentProfile = serde_json::from_value(value).unwrap();
        assert_eq!(
            (parsed.idle_seconds, parsed.hard_ceiling_seconds),
            (900, 14_400)
        );
    }

    #[test]
    fn profile_loop_limits_are_deserialized_from_the_pinned_profile() {
        let mut value =
            serde_json::to_value(profile("coding", 3, true, IsolationClass::Standard)).unwrap();
        value["max_model_rounds"] = serde_json::json!(24);
        value["max_tool_calls"] = serde_json::json!(96);
        let parsed: AgentProfile = serde_json::from_value(value).unwrap();
        assert_eq!(parsed.max_model_rounds, 24);
        assert_eq!(parsed.max_tool_calls, 96);
    }

    #[test]
    fn profile_selection_is_deterministic_and_fail_closed() {
        let requirements = TaskRequirements {
            required_capabilities: vec!["rust".into()],
            optional_capabilities: Vec::new(),
            minimum_isolation: IsolationClass::Kata,
        };
        let selected = select_profile(
            vec![
                profile("a-standard", 1, true, IsolationClass::Standard),
                profile("z-kata", 2, true, IsolationClass::Kata),
            ],
            &requirements,
        )
        .unwrap();
        assert_eq!(selected.profile.id, "z-kata");
        assert_eq!(
            selected.excluded,
            vec!["a-standard@1:insufficient_isolation"]
        );

        let error = select_profile(
            vec![profile("standard", 1, true, IsolationClass::Standard)],
            &requirements,
        )
        .unwrap_err();
        assert!(matches!(error, ProfileError::NoReadyProfile { .. }));
    }

    #[test]
    fn dispatch_requires_assignment_and_capacity_ready_model_deployment() {
        let catalog = DispatchCatalog {
            stack_dictionaries: Default::default(),
            processes: Vec::new(),
            profiles: vec![profile("coding", 1, true, IsolationClass::Standard)],
            deployments: vec![ModelDeployment {
                id: "local-model".into(),
                version: 1,
                provider: "internal".into(),
                model_id: "coding-model".into(),
                base_url: "https://models.internal/v1".into(),
                compatibility_profile: "openai-chat-completions-v1".into(),
                credential_ref: SecretRef {
                    store: "vault".into(),
                    name: "models/coding".into(),
                    version: Some(3),
                },
                skills: None,
                history: None,
                masking: None,
                input_budget: None,
                command_output: None,
                unready_reason: None,
                capabilities: vec!["rust".into()],
                ready: true,
                max_concurrency: 1,
                request_timeout_seconds: None,
            }],
            runtimes: vec![ProfileRuntime {
                profile_id: "coding".into(),
                profile_version: 1,
                organization_id: None,
                role: ProfileRole::Coding,
                deployment_id: "local-model".into(),
                deployment_version: 1,
                priority: 10,
                max_concurrency: 1,
                allowed_networks: vec!["mcp".into()],
            }],
            assignments: vec![ProfileAssignment {
                profile_id: "coding".into(),
                profile_version: 1,
                scope: ProfileAssignmentScope::Repository {
                    repo_id: "repo-1".into(),
                },
                effect: ProfileAssignmentEffect::Allow,
            }],
        };
        let result = catalog.dispatch(&DispatchRequest {
            repo_id: "repo-1".into(),
            organization_id: Some("org-1".into()),
            role: ProfileRole::Coding,
            requirements: TaskRequirements {
                required_capabilities: vec!["rust".into()],
                optional_capabilities: vec![],
                minimum_isolation: IsolationClass::Standard,
            },
            in_flight: std::collections::BTreeMap::new(),
        });
        assert_eq!(result.unwrap().deployment.model_id, "coding-model");
    }

    #[test]
    fn named_profile_resolution_keeps_exact_pins_and_never_falls_back() {
        let catalog = DispatchCatalog {
            profiles: vec![
                profile("worker", 1, true, IsolationClass::Standard),
                profile("worker", 2, false, IsolationClass::Standard),
                profile("other", 3, true, IsolationClass::Standard),
            ],
            ..DispatchCatalog::default()
        };
        let current = catalog.for_profile("worker", None);
        assert_eq!(current.profiles.len(), 1);
        assert_eq!(current.profiles[0].version, 2);
        assert!(!current.profiles[0].ready);
        let pinned = catalog.for_profile("worker", Some(1));
        assert_eq!(pinned.profiles.len(), 1);
        assert_eq!(pinned.profiles[0].version, 1);
        assert!(catalog.for_profile("missing", None).profiles.is_empty());
        assert!(catalog.for_profile("worker", Some(99)).profiles.is_empty());
        assert_eq!(catalog.profiles.len(), 3);
    }

    /// A catalog with one ready model and three coding profiles whose images carry a stack each; `node` has the highest priority, so a
    /// selection that treated the task's stack as a hint would send everything there.
    fn stack_catalog() -> DispatchCatalog {
        let stack_profile = |id: &str, stack: &str| {
            let mut stacked = profile(id, 1, true, IsolationClass::Standard);
            stacked.capabilities = vec![format!("{STACK_CAPABILITY_PREFIX}{stack}")];
            stacked
        };
        let runtime = |id: &str, priority: i32| ProfileRuntime {
            profile_id: id.into(),
            profile_version: 1,
            organization_id: None,
            role: ProfileRole::Coding,
            deployment_id: "model".into(),
            deployment_version: 1,
            priority,
            max_concurrency: 4,
            allowed_networks: Vec::new(),
        };
        DispatchCatalog {
            profiles: vec![
                stack_profile("node-worker", "node"),
                stack_profile("java-worker", "java"),
                stack_profile("rust-worker", "rust"),
            ],
            deployments: vec![ModelDeployment {
                id: "model".into(),
                version: 1,
                provider: "internal".into(),
                model_id: "m".into(),
                base_url: "https://models.internal/v1".into(),
                compatibility_profile: "openai-chat-completions-v1".into(),
                credential_ref: SecretRef {
                    store: "vault".into(),
                    name: "models/coding".into(),
                    version: None,
                },
                skills: None,
                history: None,
                masking: None,
                input_budget: None,
                command_output: None,
                capabilities: Vec::new(),
                ready: true,
                unready_reason: None,
                max_concurrency: 8,
                request_timeout_seconds: None,
            }],
            runtimes: vec![
                runtime("node-worker", 100),
                runtime("java-worker", 50),
                runtime("rust-worker", 10),
            ],
            stack_dictionaries: [(
                "org-1".to_owned(),
                ["rust", "node", "java", "kotlin"]
                    .map(String::from)
                    .to_vec(),
            )]
            .into(),
            ..DispatchCatalog::default()
        }
    }

    fn dispatch_for(
        catalog: &DispatchCatalog,
        organization: Option<&str>,
        tags: &[&str],
    ) -> (Result<DispatchSelection, DispatchError>, Option<String>) {
        let tags: Vec<String> = tags.iter().map(|tag| (*tag).to_owned()).collect();
        let (required_capabilities, optional_capabilities) =
            catalog.split_task_tags(organization, &tags);
        let request = DispatchRequest {
            repo_id: "repo".into(),
            organization_id: organization.map(str::to_owned),
            role: ProfileRole::Coding,
            requirements: TaskRequirements {
                required_capabilities,
                optional_capabilities,
                minimum_isolation: IsolationClass::Standard,
            },
            in_flight: std::collections::BTreeMap::new(),
        };
        (catalog.dispatch(&request), catalog.missing_stack(&request))
    }

    /// agent-images-and-run-journal 1.6 (REQ-ARI-004): the stack tags of a task are requirements, the others hints.
    #[test]
    fn a_stack_tag_of_a_task_is_a_requirement_and_the_other_tags_stay_hints() {
        let catalog = stack_catalog();
        // A `rust` task takes the rust profile although a node profile has the greater priority.
        let (selected, missing) = dispatch_for(&catalog, Some("org-1"), &["rust"]);
        assert_eq!(selected.unwrap().profile.id, "rust-worker");
        assert_eq!(missing, None);
        // Two stacks are both required: nothing carries both, so nothing takes the task, and neither is missing on its own.
        let (selected, missing) = dispatch_for(&catalog, Some("org-1"), &["rust", "node"]);
        assert!(matches!(
            selected,
            Err(DispatchError::NoEligibleProfile { .. })
        ));
        assert_eq!(
            missing, None,
            "each stack exists in some profile: this is not a missing stack"
        );
        // `kotlin` is in the dictionary and no profile carries it: the task is not given to `java`, and the missing stack is named.
        let (selected, missing) = dispatch_for(&catalog, Some("org-1"), &["kotlin"]);
        let Err(DispatchError::NoEligibleProfile { excluded }) = selected else {
            panic!("a kotlin task must not be dispatched")
        };
        assert!(
            excluded
                .iter()
                .all(|reason| reason.contains("missing_capability:stack:kotlin")),
            "{excluded:?}"
        );
        assert_eq!(missing.as_deref(), Some("kotlin"));
        // A tag the dictionary does not know limits nothing: the first profile by priority takes the task, the tag is an unmet hint.
        let (selected, missing) = dispatch_for(&catalog, Some("org-1"), &["urgent-fix"]);
        let selected = selected.unwrap();
        assert_eq!(
            (
                selected.profile.id.as_str(),
                selected.unmatched_optional_capabilities.as_slice(),
                missing
            ),
            ("node-worker", ["urgent-fix".to_owned()].as_slice(), None)
        );
        // A task with no tags is selected as before.
        assert_eq!(
            dispatch_for(&catalog, Some("org-1"), &[])
                .0
                .unwrap()
                .profile
                .id,
            "node-worker"
        );
    }

    /// D17: a profile the feed gives as not ready for want of an image (`unready_reason`) takes no task, and the refusal says why instead of
    /// the general `not_ready`; the same profile with its image takes the task again.
    #[test]
    fn a_profile_without_an_image_takes_no_task_and_the_refusal_says_why() {
        let mut catalog = stack_catalog();
        let rust = catalog
            .profiles
            .iter_mut()
            .find(|p| p.id == "rust-worker")
            .unwrap();
        rust.ready = false;
        rust.unready_reason = Some("no_image".into());
        let (selected, _) = dispatch_for(&catalog, Some("org-1"), &["rust"]);
        let Err(DispatchError::NoEligibleProfile { excluded }) = selected else {
            panic!("a profile without an image must not take the task")
        };
        assert!(
            excluded
                .iter()
                .any(|reason| reason == "rust-worker@1:no_image"),
            "{excluded:?}"
        );
        // An operator-set `not ready` keeps its own word.
        let rust = catalog
            .profiles
            .iter_mut()
            .find(|p| p.id == "rust-worker")
            .unwrap();
        rust.unready_reason = None;
        let Err(DispatchError::NoEligibleProfile { excluded }) =
            dispatch_for(&catalog, Some("org-1"), &["rust"]).0
        else {
            panic!("not ready takes no task")
        };
        assert!(
            excluded
                .iter()
                .any(|reason| reason == "rust-worker@1:not_ready"),
            "{excluded:?}"
        );
        // With its image the profile is ready and takes the task.
        let rust = catalog
            .profiles
            .iter_mut()
            .find(|p| p.id == "rust-worker")
            .unwrap();
        rust.ready = true;
        assert_eq!(
            dispatch_for(&catalog, Some("org-1"), &["rust"])
                .0
                .unwrap()
                .profile
                .id,
            "rust-worker"
        );
    }

    /// REQ-MAR-001: a deployment the feed gives as not ready for a profile the catalog could not parse (`unready_reason`) takes no task, the
    /// refusal names the profile and field instead of the general `not_ready`, and the feed that carries the reason parses as a document.
    #[test]
    fn a_deployment_with_an_unreadable_profile_takes_no_task_and_the_refusal_names_the_field() {
        let mut catalog = stack_catalog();
        let document = serde_json::to_vec(&catalog).unwrap();
        for deployment in &mut catalog.deployments {
            deployment.ready = false;
            deployment.unready_reason = Some("configuration:skills.future_field".into());
        }
        let parsed = DispatchCatalog::from_json(&serde_json::to_vec(&catalog).unwrap())
            .expect("the feed with a reason parses");
        assert!(
            DispatchCatalog::from_json(&document).is_ok(),
            "a feed without the field parses as before"
        );
        let Err(DispatchError::NoEligibleProfile { excluded }) =
            dispatch_for(&parsed, Some("org-1"), &["rust"]).0
        else {
            panic!("a deployment with an unreadable profile must not take the task")
        };
        assert!(
            excluded
                .iter()
                .any(|reason| reason == "rust-worker@1:configuration:skills.future_field"),
            "{excluded:?}"
        );
        // A deployment that is not ready without a reason keeps the general word.
        for deployment in &mut catalog.deployments {
            deployment.unready_reason = None;
        }
        let Err(DispatchError::NoEligibleProfile { excluded }) =
            dispatch_for(&catalog, Some("org-1"), &["rust"]).0
        else {
            panic!("not ready takes no task")
        };
        assert!(
            excluded
                .iter()
                .any(|reason| reason == "rust-worker@1:not_ready"),
            "{excluded:?}"
        );
    }

    /// The dictionary is the organization's own. Another organization's `rust` is a hint; when the organization is not known, a tag in any
    /// dictionary still counts as a requirement rather than being relaxed into a hint by a failed lookup.
    #[test]
    fn the_dictionary_is_per_organization_and_an_unknown_organization_does_not_relax_it() {
        let mut catalog = stack_catalog();
        catalog
            .stack_dictionaries
            .insert("org-2".to_owned(), vec!["go".to_owned()]);
        let tags = ["rust".to_owned(), "go".to_owned()];
        assert_eq!(
            catalog.split_task_tags(Some("org-2"), &tags),
            (vec!["stack:go".to_owned()], vec!["rust".to_owned()])
        );
        assert_eq!(
            catalog.split_task_tags(Some("org-3"), &tags),
            (Vec::<String>::new(), tags.to_vec()),
            "an organization with no dictionary has no stack tags"
        );
        assert_eq!(
            catalog.split_task_tags(None, &tags),
            (
                vec!["stack:rust".to_owned(), "stack:go".to_owned()],
                Vec::<String>::new()
            )
        );
        assert_eq!(
            dispatch_for(&catalog, None, &["kotlin"]).1.as_deref(),
            Some("kotlin")
        );
    }

    #[test]
    fn dispatch_exposes_capacity_and_scope_denials_without_fallback() {
        let mut catalog = DispatchCatalog {
            stack_dictionaries: Default::default(),
            processes: Vec::new(),
            profiles: vec![profile("coding", 1, true, IsolationClass::Standard)],
            deployments: vec![ModelDeployment {
                id: "local-model".into(),
                version: 1,
                provider: "internal".into(),
                model_id: "coding-model".into(),
                base_url: "https://models.internal/v1".into(),
                compatibility_profile: "openai-chat-completions-v1".into(),
                credential_ref: SecretRef {
                    store: "vault".into(),
                    name: "models/coding".into(),
                    version: None,
                },
                skills: None,
                history: None,
                masking: None,
                input_budget: None,
                command_output: None,
                unready_reason: None,
                capabilities: vec!["rust".into()],
                ready: true,
                max_concurrency: 1,
                request_timeout_seconds: None,
            }],
            runtimes: vec![ProfileRuntime {
                profile_id: "coding".into(),
                profile_version: 1,
                organization_id: None,
                role: ProfileRole::Coding,
                deployment_id: "local-model".into(),
                deployment_version: 1,
                priority: 10,
                max_concurrency: 1,
                allowed_networks: vec!["mcp".into()],
            }],
            assignments: vec![ProfileAssignment {
                profile_id: "coding".into(),
                profile_version: 1,
                scope: ProfileAssignmentScope::Organization {
                    organization_id: "org-1".into(),
                },
                effect: ProfileAssignmentEffect::Allow,
            }],
        };
        let request = DispatchRequest {
            repo_id: "repo-1".into(),
            organization_id: Some("org-1".into()),
            role: ProfileRole::Coding,
            requirements: TaskRequirements {
                required_capabilities: vec!["rust".into()],
                optional_capabilities: vec![],
                minimum_isolation: IsolationClass::Standard,
            },
            in_flight: [("coding@1".into(), 1)].into_iter().collect(),
        };
        let error = catalog.dispatch(&request).unwrap_err();
        assert_eq!(
            error,
            DispatchError::NoEligibleProfile {
                excluded: vec!["coding@1:at_capacity".into()]
            }
        );

        catalog.assignments.push(ProfileAssignment {
            profile_id: "coding".into(),
            profile_version: 1,
            scope: ProfileAssignmentScope::Repository {
                repo_id: "repo-1".into(),
            },
            effect: ProfileAssignmentEffect::Deny,
        });
        let mut available = request;
        available.in_flight.clear();
        let error = catalog.dispatch(&available).unwrap_err();
        assert_eq!(
            error,
            DispatchError::NoEligibleProfile {
                excluded: vec!["coding@1:not_assigned".into()]
            }
        );
    }

    #[test]
    fn dispatch_keeps_explore_and_coding_runtimes_separate() {
        let deployment = |id: &str, model_id: &str| ModelDeployment {
            id: id.into(),
            version: 1,
            provider: "openai-compatible".into(),
            model_id: model_id.into(),
            base_url: "http://model.internal/v1".into(),
            compatibility_profile: "openai-chat-completions-v1".into(),
            credential_ref: SecretRef {
                store: "kubernetes".into(),
                name: "agent-worker-model-credentials".into(),
                version: Some(1),
            },
            skills: None,
            history: None,
            masking: None,
            input_budget: None,
            command_output: None,
            capabilities: vec!["tool_calling".into()],
            ready: true,
            unready_reason: None,
            max_concurrency: 1,
            request_timeout_seconds: None,
        };
        let catalog = DispatchCatalog {
            stack_dictionaries: Default::default(),
            processes: Vec::new(),
            profiles: vec![
                profile("coding", 1, true, IsolationClass::Standard),
                profile("explore", 1, true, IsolationClass::Standard),
            ],
            deployments: vec![
                deployment("coding-model", "coding-model"),
                deployment("explore-model", "explore-model"),
            ],
            runtimes: vec![
                ProfileRuntime {
                    profile_id: "coding".into(),
                    profile_version: 1,
                    organization_id: None,
                    role: ProfileRole::Coding,
                    deployment_id: "coding-model".into(),
                    deployment_version: 1,
                    priority: 10,
                    max_concurrency: 1,
                    allowed_networks: vec!["platform-api".into()],
                },
                ProfileRuntime {
                    profile_id: "explore".into(),
                    profile_version: 1,
                    organization_id: None,
                    role: ProfileRole::Explore,
                    deployment_id: "explore-model".into(),
                    deployment_version: 1,
                    priority: 10,
                    max_concurrency: 1,
                    allowed_networks: vec!["platform-api".into()],
                },
            ],
            assignments: Vec::new(),
        };
        let request = |role| DispatchRequest {
            repo_id: "repo-1".into(),
            organization_id: None,
            role,
            requirements: TaskRequirements {
                required_capabilities: vec!["rust".into()],
                optional_capabilities: vec![],
                minimum_isolation: IsolationClass::Standard,
            },
            in_flight: std::collections::BTreeMap::new(),
        };
        let coding = catalog.dispatch(&request(ProfileRole::Coding)).unwrap();
        assert_eq!(coding.profile.id, "coding");
        assert_eq!(coding.deployment.model_id, "coding-model");
        let explore = catalog.dispatch(&request(ProfileRole::Explore)).unwrap();
        assert_eq!(explore.profile.id, "explore");
        assert_eq!(explore.deployment.model_id, "explore-model");
        let coding_only = DispatchCatalog {
            runtimes: catalog
                .runtimes
                .iter()
                .filter(|runtime| runtime.role == ProfileRole::Coding)
                .cloned()
                .collect(),
            ..catalog
        };
        assert_eq!(
            coding_only
                .dispatch(&request(ProfileRole::Explore))
                .unwrap_err(),
            DispatchError::NoEligibleProfile {
                excluded: vec!["coding@1:role_mismatch".into()]
            }
        );
    }

    /// `agent-authored-proposal`: a proposal is written by its own role, never by whichever
    /// profile happens to be ready.
    #[test]
    fn the_propose_role_is_dispatched_to_a_propose_runtime_and_to_no_other() {
        let deployment = |id: &str| ModelDeployment {
            id: id.into(),
            version: 1,
            provider: "openai-compatible".into(),
            model_id: format!("{id}-model"),
            base_url: "http://model.internal/v1".into(),
            compatibility_profile: "openai-chat-completions-v1".into(),
            credential_ref: SecretRef {
                store: "kubernetes".into(),
                name: "agent-worker-model-credentials".into(),
                version: Some(1),
            },
            skills: None,
            history: None,
            masking: None,
            input_budget: None,
            command_output: None,
            capabilities: vec!["tool_calling".into()],
            ready: true,
            unready_reason: None,
            max_concurrency: 1,
            request_timeout_seconds: None,
        };
        let runtime = |profile: &str, role, deployment: &str| ProfileRuntime {
            profile_id: profile.into(),
            profile_version: 1,
            organization_id: None,
            role,
            deployment_id: deployment.into(),
            deployment_version: 1,
            priority: 10,
            max_concurrency: 1,
            allowed_networks: vec!["platform-api".into()],
        };
        let catalog = DispatchCatalog {
            stack_dictionaries: Default::default(),
            processes: Vec::new(),
            profiles: vec![
                profile("coding", 1, true, IsolationClass::Standard),
                profile("explore", 1, true, IsolationClass::Standard),
                profile("propose", 1, true, IsolationClass::Standard),
            ],
            deployments: vec![
                deployment("coding"),
                deployment("explore"),
                deployment("propose"),
            ],
            runtimes: vec![
                runtime("coding", ProfileRole::Coding, "coding"),
                runtime("explore", ProfileRole::Explore, "explore"),
                runtime("propose", ProfileRole::Propose, "propose"),
            ],
            assignments: Vec::new(),
        };
        let request = |role| DispatchRequest {
            repo_id: "repo-1".into(),
            organization_id: None,
            role,
            requirements: TaskRequirements {
                required_capabilities: vec!["rust".into()],
                optional_capabilities: vec![],
                minimum_isolation: IsolationClass::Standard,
            },
            in_flight: std::collections::BTreeMap::new(),
        };
        let chosen = catalog.dispatch(&request(ProfileRole::Propose)).unwrap();
        assert_eq!(
            (
                chosen.profile.id.as_str(),
                chosen.deployment.model_id.as_str()
            ),
            ("propose", "propose-model")
        );
        let without = DispatchCatalog {
            runtimes: catalog
                .runtimes
                .iter()
                .filter(|r| r.role != ProfileRole::Propose)
                .cloned()
                .collect(),
            ..catalog
        };
        assert!(
            without.dispatch(&request(ProfileRole::Propose)).is_err(),
            "no propose runtime, no proposal: an explore or coding profile does not stand in"
        );
        assert_eq!(
            serde_json::to_string(&ProfileRole::Propose).unwrap(),
            "\"propose\""
        );
    }

    #[test]
    fn deployment_serialization_contains_only_a_secret_reference() {
        let deployment = ModelDeployment {
            id: "internal".into(),
            version: 4,
            provider: "internal".into(),
            model_id: "model".into(),
            base_url: "https://models.internal/v1".into(),
            compatibility_profile: "openai-chat-completions-v1".into(),
            credential_ref: SecretRef {
                store: "vault".into(),
                name: "model/token".into(),
                version: Some(9),
            },
            skills: None,
            history: None,
            masking: None,
            input_budget: None,
            command_output: None,
            unready_reason: None,
            capabilities: vec!["tool_calling".into()],
            ready: true,
            max_concurrency: 2,
            request_timeout_seconds: None,
        };
        let encoded = serde_json::to_string(&deployment).unwrap();
        assert!(encoded.contains("model/token"));
        assert!(!encoded.contains("Bearer "));
        assert!(!encoded.contains("sk-"));
        assert!(deployment.credential_ref.validate().is_ok());
    }

    #[test]
    fn model_deployment_accepts_and_validates_the_optional_skill_profile() {
        let payload = br#"{
            "id":"qwen-explorer",
            "version":2,
            "provider":"openai-compatible",
            "model_id":"qwen2.5-coder:1.5b-instruct",
            "base_url":"http://ollama:11434/v1",
            "compatibility_profile":"openai-chat-completions-v1",
            "credential_ref":{"store":"kubernetes","name":"model-credentials"},
            "skills":{"max_chars":4000,"form":"json-call","tools":["get_diff"]},
            "capabilities":[],
            "ready":true,
            "max_concurrency":1
        }"#;
        let deployment: ModelDeployment = serde_json::from_slice(payload).unwrap();
        let skills = deployment.skills.unwrap();
        assert_eq!(skills.max_chars, 4000);
        assert_eq!(skills.form, SkillForm::JsonCall);
        assert_eq!(skills.tools, Some(vec!["get_diff".to_owned()]));
    }

    /// `model-skill-binding` REQ-MSB-001: the catalog denies unknown fields, so
    /// `notes` has to be declared here or a deployment that has them would be
    /// unparseable (or, worse, silently read without them).
    #[test]
    fn a_skill_profile_carries_notes_and_a_profile_without_them_serializes_as_before() {
        let with = r#"{"max_chars":4000,"form":"json-call","notes":"For requirements use the requirement search."}"#;
        let profile: SkillProfile = serde_json::from_str(with).unwrap();
        assert_eq!(
            profile.notes.as_deref(),
            Some("For requirements use the requirement search.")
        );
        assert_eq!(
            serde_json::to_string(&profile).unwrap(),
            r#"{"max_chars":4000,"form":"json-call","tools":null,"notes":"For requirements use the requirement search."}"#
        );
        let without: SkillProfile =
            serde_json::from_str(r#"{"max_chars":4000,"form":"json-call"}"#).unwrap();
        assert_eq!(without.notes, None);
        assert!(
            !serde_json::to_string(&without).unwrap().contains("notes"),
            "no notes must not add a key to what the Job receives"
        );
        assert!(
            serde_json::from_str::<SkillProfile>(
                r#"{"max_chars":4000,"form":"json-call","note":"typo"}"#
            )
            .is_err(),
            "an unknown key still fails"
        );
    }

    #[test]
    fn model_deployment_accepts_a_history_budget_and_refuses_a_malformed_one() {
        let base = r#"{
            "id":"model","version":1,"provider":"internal","model_id":"model",
            "base_url":"http://model/v1","compatibility_profile":"openai-chat-completions-v1",
            "credential_ref":{"store":"kubernetes","name":"model-credentials"},
            "capabilities":[],"ready":true,"max_concurrency":1
        }"#;
        assert_eq!(
            serde_json::from_str::<ModelDeployment>(base)
                .unwrap()
                .history,
            None,
            "no profile: no history"
        );
        let with = |history: &str| {
            base.replace(
                "\"capabilities\":[]",
                &format!("\"history\":{history},\"capabilities\":[]"),
            )
        };
        let ok: ModelDeployment = serde_json::from_str(&with(r#"{"max_chars":6000}"#)).unwrap();
        assert_eq!(ok.history, Some(HistoryProfile { max_chars: 6000 }));
        assert!(serde_json::from_str::<ModelDeployment>(&with(r#"{"max_chars":0}"#)).is_err());
        assert!(
            serde_json::from_str::<ModelDeployment>(&with(r#"{"max_chars":10,"turns":3}"#))
                .is_err(),
            "an unknown field must fail, not be ignored"
        );
        assert!(serde_json::from_str::<ModelDeployment>(&with("{}")).is_err());
    }

    #[test]
    fn model_deployment_accepts_an_input_budget_and_refuses_a_malformed_one() {
        let base = r#"{
            "id":"model","version":1,"provider":"internal","model_id":"model",
            "base_url":"http://model/v1","compatibility_profile":"openai-chat-completions-v1",
            "credential_ref":{"store":"kubernetes","name":"model-credentials"},
            "capabilities":[],"ready":true,"max_concurrency":1
        }"#;
        assert_eq!(
            serde_json::from_str::<ModelDeployment>(base)
                .unwrap()
                .input_budget,
            None,
            "no field: the defaults apply"
        );
        let with = |budget: &str| {
            base.replace(
                "\"capabilities\":[]",
                &format!("\"input_budget\":{budget},\"capabilities\":[]"),
            )
        };
        let ok: ModelDeployment =
            serde_json::from_str(&with(r#"{"high_chars":200000,"low_chars":150000}"#)).unwrap();
        assert_eq!(
            ok.input_budget,
            Some(InputBudgetProfile {
                high_chars: 200_000,
                low_chars: 150_000
            })
        );
        assert!(
            serde_json::from_str::<ModelDeployment>(&with(r#"{"high_chars":100,"low_chars":0}"#))
                .is_err()
        );
        assert!(
            serde_json::from_str::<ModelDeployment>(&with(r#"{"high_chars":100,"low_chars":100}"#))
                .is_err(),
            "the low mark is under the high one"
        );
        assert!(serde_json::from_str::<ModelDeployment>(&with(r#"{"high_chars":100}"#)).is_err());
        assert!(
            serde_json::from_str::<ModelDeployment>(&with(
                r#"{"high_chars":100,"low_chars":50,"extra":1}"#
            ))
            .is_err()
        );
        assert_eq!(
            InputBudgetProfile::default(),
            InputBudgetProfile {
                high_chars: 400_000,
                low_chars: 300_000
            }
        );
    }

    #[test]
    fn model_deployment_accepts_a_command_output_limit_and_refuses_a_malformed_one() {
        let base = r#"{
            "id":"model","version":1,"provider":"internal","model_id":"model",
            "base_url":"http://model/v1","compatibility_profile":"openai-chat-completions-v1",
            "credential_ref":{"store":"kubernetes","name":"model-credentials"},
            "capabilities":[],"ready":true,"max_concurrency":1
        }"#;
        assert_eq!(
            serde_json::from_str::<ModelDeployment>(base)
                .unwrap()
                .command_output,
            None,
            "no field: the default limit applies"
        );
        let with = |limit: &str| {
            base.replace(
                "\"capabilities\":[]",
                &format!("\"command_output\":{limit},\"capabilities\":[]"),
            )
        };
        let ok: ModelDeployment = serde_json::from_str(&with(r#"{"max_bytes":20000}"#)).unwrap();
        assert_eq!(
            ok.command_output,
            Some(CommandOutputProfile { max_bytes: 20_000 })
        );
        assert!(
            serde_json::from_str::<ModelDeployment>(&with(r#"{"max_bytes":0}"#)).is_err(),
            "a limit of nothing keeps nothing"
        );
        assert!(serde_json::from_str::<ModelDeployment>(&with("{}")).is_err());
        assert!(
            serde_json::from_str::<ModelDeployment>(&with(r#"{"max_bytes":100,"extra":1}"#))
                .is_err()
        );
        assert_eq!(
            CommandOutputProfile::default(),
            CommandOutputProfile { max_bytes: 65_536 }
        );
        assert!(
            !serde_json::to_string(&serde_json::from_str::<ModelDeployment>(base).unwrap())
                .unwrap()
                .contains("command_output"),
            "no limit adds no key to the feed"
        );
    }

    #[test]
    fn model_deployment_accepts_a_masking_window_and_refuses_a_malformed_one() {
        let base = r#"{
            "id":"model","version":1,"provider":"internal","model_id":"model",
            "base_url":"http://model/v1","compatibility_profile":"openai-chat-completions-v1",
            "credential_ref":{"store":"kubernetes","name":"model-credentials"},
            "capabilities":[],"ready":true,"max_concurrency":1
        }"#;
        assert_eq!(
            serde_json::from_str::<ModelDeployment>(base)
                .unwrap()
                .masking,
            None,
            "no field: the defaults apply"
        );
        let with = |masking: &str| {
            base.replace(
                "\"capabilities\":[]",
                &format!("\"masking\":{masking},\"capabilities\":[]"),
            )
        };
        let ok: ModelDeployment =
            serde_json::from_str(&with(r#"{"window_rounds":2,"min_chars":500}"#)).unwrap();
        assert_eq!(
            ok.masking,
            Some(MaskingProfile {
                window_rounds: 2,
                min_chars: 500
            })
        );
        assert!(
            serde_json::from_str::<ModelDeployment>(&with(
                r#"{"window_rounds":0,"min_chars":500}"#
            ))
            .is_err()
        );
        assert!(
            serde_json::from_str::<ModelDeployment>(&with(r#"{"window_rounds":2,"min_chars":0}"#))
                .is_err()
        );
        assert!(
            serde_json::from_str::<ModelDeployment>(&with(r#"{"window_rounds":2}"#)).is_err(),
            "both values are given"
        );
        assert!(
            serde_json::from_str::<ModelDeployment>(&with(
                r#"{"window_rounds":2,"min_chars":5,"max_chars":9}"#
            ))
            .is_err(),
            "an unknown field must fail, not be ignored"
        );
        assert_eq!(
            MaskingProfile::default(),
            MaskingProfile {
                window_rounds: 4,
                min_chars: 1000
            }
        );
    }

    #[test]
    fn model_deployment_rejects_invalid_skill_profiles_and_defaults_to_none() {
        let base = r#"{
            "id":"model","version":1,"provider":"internal","model_id":"model",
            "base_url":"http://model/v1","compatibility_profile":"openai-chat-completions-v1",
            "credential_ref":{"store":"kubernetes","name":"model-credentials"},
            "capabilities":[],"ready":true,"max_concurrency":1
        }"#;
        let deployment: ModelDeployment = serde_json::from_str(base).unwrap();
        assert_eq!(deployment.skills, None);

        let zero = base.replace(
            "\"capabilities\":[]",
            "\"skills\":{\"max_chars\":0,\"form\":\"native\"},\"capabilities\":[]",
        );
        assert!(serde_json::from_str::<ModelDeployment>(&zero).is_err());

        let unknown_form = base.replace(
            "\"capabilities\":[]",
            "\"skills\":{\"max_chars\":1,\"form\":\"prompt-xml\"},\"capabilities\":[]",
        );
        assert!(serde_json::from_str::<ModelDeployment>(&unknown_form).is_err());
    }

    #[test]
    fn unknown_optional_capability_is_visible_but_not_a_deny() {
        let requirements = TaskRequirements {
            required_capabilities: vec!["rust".into()],
            optional_capabilities: vec![
                "semantic-search".into(),
                "privileged-secret-reader".into(),
            ],
            minimum_isolation: IsolationClass::Standard,
        };
        let selection = select_profile(
            vec![profile("agent", 1, true, IsolationClass::Standard)],
            &requirements,
        )
        .unwrap();
        assert_eq!(
            selection.unmatched_optional_capabilities,
            vec!["semantic-search", "privileged-secret-reader"]
        );
        assert_eq!(
            selection.profile.allowed_tools,
            vec!["read_repo", "write_repo"],
            "an unknown hint never adds tools to the selected profile",
        );
    }

    #[test]
    fn job_spec_requires_digest_and_preserves_isolation() {
        let selection = ProfileSelection {
            profile: profile("kata", 1, true, IsolationClass::Kata),
            excluded: Vec::new(),
            unmatched_optional_capabilities: Vec::new(),
        };
        let spec = build_job_spec("managed:repo:task", &selection).unwrap();
        assert_eq!(spec.runtime_class.as_deref(), Some("kata-qemu"));
        assert_eq!(spec.name, "agent-managed-repo-task");

        let mut invalid = selection.profile;
        invalid.image_digest = "registry.example/agent:latest".into();
        assert_eq!(
            build_job_spec(
                "op",
                &ProfileSelection {
                    profile: invalid,
                    excluded: Vec::new(),
                    unmatched_optional_capabilities: Vec::new(),
                }
            ),
            Err(ProfileError::InvalidImageDigest)
        );
    }

    #[test]
    fn reconciliation_adopts_existing_job_and_blocks_duplicates() {
        let selection = ProfileSelection {
            profile: profile("kata", 1, true, IsolationClass::Kata),
            excluded: Vec::new(),
            unmatched_optional_capabilities: Vec::new(),
        };
        let spec = build_job_spec("managed:repo:task", &selection).unwrap();
        let existing = ObservedJob {
            name: spec.name.clone(),
            operation_key: spec.operation_key.clone(),
            phase: JobPhase::Running,
        };
        assert!(matches!(
            reconcile_job(
                &spec.operation_key,
                true,
                spec.clone(),
                std::slice::from_ref(&existing)
            ),
            ReconcileAction::Adopt(_)
        ));

        let duplicate = ObservedJob {
            name: "agent-duplicate".into(),
            operation_key: spec.operation_key.clone(),
            phase: JobPhase::Running,
        };
        let operation_key = spec.operation_key.clone();
        assert!(matches!(
            reconcile_job(&operation_key, true, spec, &[existing, duplicate]),
            ReconcileAction::Block(_)
        ));
    }

    #[test]
    fn reconciliation_never_creates_without_durable_intent() {
        let selection = ProfileSelection {
            profile: profile("kata", 1, true, IsolationClass::Kata),
            excluded: Vec::new(),
            unmatched_optional_capabilities: Vec::new(),
        };
        let spec = build_job_spec("managed:repo:task", &selection).unwrap();
        let operation_key = spec.operation_key.clone();
        assert_eq!(
            reconcile_job(&operation_key, false, spec, &[]),
            ReconcileAction::Block("job intent is missing".into())
        );
    }

    #[test]
    fn profile_catalog_rejects_unknown_configuration_fields() {
        let payload = br#"{"profiles":[],"fallback":"runc"}"#;
        assert!(ProfileCatalog::from_json(payload).is_err());
        let payload = br#"{"profiles":[{"id":"p","version":1,"ready":true,"capabilities":[],"isolation":"kata","image_digest":"x@sha256:y","service_account":"sa","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":10}]}"#;
        let catalog = ProfileCatalog::from_json(payload).unwrap();
        assert_eq!(catalog.profiles[0].isolation, IsolationClass::Kata);
        assert_eq!(
            (
                catalog.profiles[0].max_attempts,
                catalog.profiles[0].escalation_depth,
                catalog.profiles[0].advisor_consultations_per_attempt
            ),
            (3, 1, 1)
        );
    }

    #[test]
    fn profile_catalog_preserves_iteration_limits() {
        let payload = br#"{"profiles":[{"id":"p","version":2,"ready":true,"capabilities":[],"isolation":"standard","image_digest":"x@sha256:y","service_account":"sa","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":10,"max_attempts":5,"escalation_depth":0,"advisor_consultations_per_attempt":2}]}"#;
        let catalog = ProfileCatalog::from_json(payload)
            .expect("profile iteration settings are part of the catalog contract");
        let profile = serde_json::to_value(&catalog.profiles[0]).unwrap();
        assert_eq!(profile["max_attempts"], 5);
        assert_eq!(profile["escalation_depth"], 0);
        assert_eq!(profile["advisor_consultations_per_attempt"], 2);
    }

    /// REQ-ACI-018: the built-in default is the sequence ACI8 describes in
    /// prose, with the task's evidence test written and seen red before the
    /// edit (ACI28, REQ-ACI-015): locate → write_test → prove_red → plan →
    /// edit → verify → classify.
    #[test]
    fn built_in_default_process_matches_the_documented_stage_sequence() {
        let process = ProcessDefinition::built_in_default();
        let names: Vec<&str> = process
            .stages
            .iter()
            .map(|stage| stage.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "locate",
                "write_test",
                "prove_red",
                "plan",
                "edit",
                "verify",
                "classify"
            ]
        );
        let kind_of = |name: &str| process.stages.iter().find(|s| s.name == name).unwrap().kind;
        assert_eq!(kind_of("locate"), ProcessStageKind::Platform);
        assert_eq!(kind_of("write_test"), ProcessStageKind::Model);
        assert_eq!(kind_of("prove_red"), ProcessStageKind::Platform);
        assert_eq!(kind_of("plan"), ProcessStageKind::Model);
        assert_eq!(kind_of("edit"), ProcessStageKind::Model);
        assert_eq!(kind_of("verify"), ProcessStageKind::Platform);
        assert_eq!(kind_of("classify"), ProcessStageKind::Platform);
    }

    /// REQ-ACI-018: a profile without `process_ref` gets the built-in
    /// default; a profile with `process_ref` gets the named process from the
    /// same catalog, not the default.
    #[test]
    fn a_profile_resolves_its_named_process_or_falls_back_to_the_built_in_default() {
        let named = ProcessDefinition {
            id: "weak-model-cycle".into(),
            version: 3,
            stages: vec![ProcessStage {
                name: "locate".into(),
                kind: ProcessStageKind::Platform,
                skills: Vec::new(),
                tools: Vec::new(),
                variants: Default::default(),
                notes: Default::default(),
                check_every_n_edits: None,
            }],
        };
        let catalog = DispatchCatalog {
            stack_dictionaries: Default::default(),
            profiles: Vec::new(),
            deployments: Vec::new(),
            runtimes: Vec::new(),
            assignments: Vec::new(),
            processes: vec![named.clone()],
        };
        let without_ref = profile("coding", 1, true, IsolationClass::Standard);
        assert_eq!(
            catalog.process_for(&without_ref).into_owned(),
            ProcessDefinition::built_in_default()
        );

        let with_ref = AgentProfile {
            process_ref: Some("weak-model-cycle".into()),
            ..profile("coding", 1, true, IsolationClass::Standard)
        };
        assert_eq!(catalog.process_for(&with_ref).into_owned(), named);

        let dangling = AgentProfile {
            process_ref: Some("no-such-process".into()),
            ..profile("coding", 1, true, IsolationClass::Standard)
        };
        assert_eq!(
            catalog.process_for(&dangling).into_owned(),
            ProcessDefinition::built_in_default(),
            "a dangling reference falls back defensively, though ordinary catalog writes cannot produce one"
        );
    }

    #[test]
    fn run_grant_is_only_the_three_way_intersection() {
        let profile = AgentProfile {
            capabilities: vec!["read_repo".into(), "write_repo".into()],
            allowed_tools: vec!["read_repo".into(), "write_repo".into()],
            ..profile("agent", 3, true, IsolationClass::Standard)
        };
        let grant = build_run_grant(
            &profile,
            &GrantInputs {
                requested_tools: vec!["read_repo".into(), "write_repo".into(), "shell".into()],
                task_allowed_tools: vec!["read_repo".into(), "shell".into()],
                policy_allowed_tools: vec!["read_repo".into(), "write_repo".into()],
                requested_deadline_seconds: 3_600,
            },
        )
        .unwrap();
        assert_eq!(grant.tools, vec!["read_repo"]);
        assert_eq!(grant.deadline_seconds, 900);
    }

    /// `*` in the profile's allowed tools is the absence of the profile's narrowing, not a permission of its own:
    /// the task's and the policy's lists still decide.
    #[test]
    fn a_wildcard_profile_narrows_nothing_but_the_task_and_the_policy_still_do() {
        let starred = AgentProfile {
            allowed_tools: vec!["*".into()],
            ..profile("agent", 3, true, IsolationClass::Standard)
        };
        let grant = build_run_grant(
            &starred,
            &GrantInputs {
                requested_tools: vec!["read_repo".into(), "write_repo".into(), "shell".into()],
                task_allowed_tools: vec!["read_repo".into(), "write_repo".into(), "shell".into()],
                policy_allowed_tools: vec!["read_repo".into(), "shell".into()],
                requested_deadline_seconds: 60,
            },
        )
        .unwrap();
        assert_eq!(
            grant.tools,
            vec!["read_repo", "shell"],
            "a tool the profile never named is granted, one the policy lacks is not"
        );
        let named = AgentProfile {
            allowed_tools: vec!["read_repo".into()],
            ..profile("agent", 3, true, IsolationClass::Standard)
        };
        let narrow = build_run_grant(
            &named,
            &GrantInputs {
                requested_tools: vec!["read_repo".into(), "shell".into()],
                task_allowed_tools: vec!["read_repo".into(), "shell".into()],
                policy_allowed_tools: vec!["read_repo".into(), "shell".into()],
                requested_deadline_seconds: 60,
            },
        )
        .unwrap();
        assert_eq!(
            narrow.tools,
            vec!["read_repo"],
            "without `*` the profile still narrows"
        );
    }

    #[test]
    fn grant_rejects_requested_access_with_no_intersection() {
        let profile = profile("agent", 1, true, IsolationClass::Standard);
        let error = build_run_grant(
            &profile,
            &GrantInputs {
                requested_tools: vec!["shell".into()],
                task_allowed_tools: vec!["shell".into()],
                policy_allowed_tools: vec!["shell".into()],
                requested_deadline_seconds: 60,
            },
        )
        .unwrap_err();
        assert_eq!(error, GrantError::EmptyToolIntersection);
    }

    #[test]
    fn managed_run_intent_carries_profile_version_without_secrets() {
        let grant = RunGrant {
            profile_id: "agent".into(),
            profile_version: 7,
            tools: vec!["read_repo".into()],
            deadline_seconds: 60,
            isolation: IsolationClass::Standard,
        };
        let intent = ManagedRunIntent::new("managed:repo:task", "task", "repo", grant);
        let encoded = serde_json::to_value(&intent).unwrap();
        assert_eq!(encoded["profile_version"], 7);
        assert!(encoded.get("token").is_none());
        assert!(encoded.get("secret").is_none());
    }

    /// `skills.file_page_chars` (`harness-token-economy`, D2): absent is the default, and a value outside the bounds is refused.
    #[test]
    fn a_file_page_size_must_be_inside_its_bounds() {
        let skills = |page: &str| {
            serde_json::from_str::<SkillProfile>(&format!(
                r#"{{"max_chars":4000,"form":"native"{page}}}"#
            ))
            .unwrap()
        };
        assert!(skills("").validate().is_ok());
        assert_eq!(skills("").file_page_chars, None);
        assert!(skills(r#","file_page_chars":512"#).validate().is_ok());
        assert!(skills(r#","file_page_chars":65536"#).validate().is_ok());
        for refused in [0, 511, 65_537] {
            let error = skills(&format!(r#","file_page_chars":{refused}"#))
                .validate()
                .unwrap_err();
            assert!(
                error.contains("file_page_chars must be between 512 and 65536"),
                "{error}"
            );
        }
        assert!(
            !serde_json::to_string(&skills(""))
                .unwrap()
                .contains("file_page_chars"),
            "absent stays absent in the Job's profile"
        );
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ReviewFixCheckout {
    pub merge_request_id: String,
    pub source_branch: String,
    pub head_sha: String,
    #[serde(default)]
    pub evidence_execution_id: Option<String>,
    #[serde(default)]
    pub evidence_commands: Vec<Vec<String>>,
}

impl ReviewFixCheckout {
    pub fn has_server_evidence(&self) -> bool {
        self.evidence_execution_id.is_some() && !self.evidence_commands.is_empty()
    }
}
