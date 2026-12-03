//! The `AgentRuntime` SPI: the contract a runtime implementation meets to run one agent session for the platform
//! (REQ-ART-001, change `agent-runtime`, phase 3 of `architecture-v2`).
//!
//! Decisions it carries (user, 2026-10-20):
//! - D1 = A: a session contract. A runtime starts a session, the platform reads its events, asks it to stop and takes its
//!   checkpoint. Before every outbound model call the runtime MUST ask the [`ModelCallGate`] it was given and report the
//!   outcome back; the platform's admission and action-budget checks sit behind that gate.
//! - D2 = A: a checkpoint holds platform messages ([`ModelMessage`]) and a format number, never a runtime's own state.
//! - D3 = B: one `stop` with a [`StopReason`]. `Paused` leaves a checkpoint to resume from, `Cancelled` ends the session.
//!
//! No type of an agent framework appears here. A usage figure a runtime did not see stays `None`, never zero.

use crate::ModelMessage;
use async_trait::async_trait;
use common::{Error, RepoId, Result};
use std::sync::Arc;

/// Version of the contract. A runtime refuses a start request of another version.
pub const AGENT_RUNTIME_CONTRACT_VERSION: u16 = 1;

/// Version of the checkpoint message format. A checkpoint of another format is refused on resume.
pub const CHECKPOINT_FORMAT_VERSION: u32 = 1;

/// Identity of one session, issued by the runtime that started it.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SessionId(String);
impl SessionId {
    pub fn new(value: impl Into<String>) -> Option<Self> {
        let value = value.into();
        (!value.trim().is_empty()).then_some(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl AsRef<str> for SessionId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

/// Where a session can be resumed from: the conversation so far in the platform's message format.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionCheckpoint {
    pub format_version: u32,
    /// Model calls already made in the session.
    pub round: u32,
    pub messages: Vec<ModelMessage>,
}

impl SessionCheckpoint {
    pub fn new(round: u32, messages: Vec<ModelMessage>) -> Self {
        Self { format_version: CHECKPOINT_FORMAT_VERSION, round, messages }
    }

    pub fn validate(&self) -> Result<()> {
        if self.format_version != CHECKPOINT_FORMAT_VERSION {
            return Err(Error::InvalidInput(format!("unsupported checkpoint format {}", self.format_version)));
        }
        if self.messages.is_empty() {
            return Err(Error::InvalidInput("a checkpoint must hold at least one message".to_owned()));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionStart {
    pub contract_version: u16,
    /// The platform's Agent Run this session belongs to.
    pub run_id: String,
    /// The repository the run is scoped to.
    pub repo_id: RepoId,
    pub prompt: String,
    pub allowed_tools: Vec<String>,
    pub deadline_seconds: u64,
    /// Resume a paused session instead of starting from the prompt.
    pub resume_from: Option<SessionCheckpoint>,
}

impl SessionStart {
    pub fn validate(&self) -> Result<()> {
        if self.contract_version != AGENT_RUNTIME_CONTRACT_VERSION {
            return Err(Error::InvalidInput(format!("unsupported agent runtime contract version {}", self.contract_version)));
        }
        if self.run_id.trim().is_empty() {
            return Err(Error::InvalidInput("a session must name its agent run".to_owned()));
        }
        if self.prompt.trim().is_empty() && self.resume_from.is_none() {
            return Err(Error::InvalidInput("a session needs a prompt or a checkpoint to resume from".to_owned()));
        }
        if self.deadline_seconds == 0 {
            return Err(Error::InvalidInput("a session deadline must be positive".to_owned()));
        }
        self.resume_from.as_ref().map_or(Ok(()), SessionCheckpoint::validate)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RuntimeReadiness {
    Ready { contract_version: u16 },
    NotReady { reason: String },
}

/// Why the platform asks a session to stop. One request, two meanings (D3 = B).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StopReason {
    /// The session keeps a checkpoint and can be resumed from it.
    Paused,
    /// The session ends; nothing resumes it.
    Cancelled,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SessionState {
    Running,
    /// Stopped with [`StopReason::Paused`]; [`AgentRuntime::checkpoint`] returns what to resume from.
    Paused,
    Finished(SessionOutcome),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SessionOutcome {
    Succeeded,
    Failed { reason: String },
    Cancelled,
    TimedOut,
}

/// What a runtime saw of the tokens a model call used. A field it did not see stays `None`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RuntimeUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reported_cost_micros: Option<u64>,
    pub source: Option<String>,
}

impl RuntimeUsage {
    pub fn is_unknown(&self) -> bool {
        self.input_tokens.is_none() && self.output_tokens.is_none() && self.reported_cost_micros.is_none()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum RuntimeEvent {
    Started { session_id: SessionId },
    ModelOutput { text: String },
    ToolCall { name: String, phase: String },
    /// One model call's usage, as the call reported it, not a running total.
    Usage(RuntimeUsage),
    CheckpointAvailable { round: u32 },
    Stopped { reason: StopReason },
    Terminal { outcome: SessionOutcome },
}

/// Events are observations; the platform stays the source of truth for run state and policy.
#[derive(Clone, Debug, PartialEq)]
pub struct RuntimeEventEnvelope {
    pub contract_version: u16,
    pub sequence: u64,
    pub event: RuntimeEvent,
}

/// What a runtime tells the gate about an outbound model call, before it and again when it settles.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelCallRequest {
    /// Names the call to the platform's ledger, so a repeat of the same call is told from a new one. Made by the runtime.
    pub call_key: String,
    /// Zero-based index of the call within the session.
    pub round: u32,
    /// Which part of the session makes the call (for example a planning or an editing stage).
    pub origin: String,
    /// The model deployment the call goes to, when the session names one.
    pub deployment_id: Option<String>,
    pub estimated_input_tokens: Option<u64>,
}

/// Why the gate does not let a call out. Each is a decision about the deployment's budget, not a failure of the call.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ModelCallDenial {
    /// The deployment's token window is full or its breaker is open. The session may wait and ask again at `retry_at`.
    BudgetUnavailable { retry_at: Option<String>, breaker_open: bool },
    /// The call needs more tokens than the whole limit of the deployment. No window admits it.
    ExceedsBudget { message: String, needed_tokens: Option<u64>, token_limit: Option<u64> },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ModelCallAdmission {
    /// The call may go out, capped and bounded as the platform says.
    Allowed {
        max_output_tokens: Option<u64>,
        /// The call holds the probe permit of a half-open breaker and may run only this long.
        probe_deadline_seconds: Option<u64>,
    },
    /// The call must not go out.
    Denied(ModelCallDenial),
}

/// Whether a failed call is worth repeating.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModelCallFailure {
    Transient,
    Permanent,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ModelCallOutcome {
    /// The call answered. `receipt` is the provider's own account of the usage, kept beside the normalised figures.
    Completed { usage: RuntimeUsage, receipt: Option<serde_json::Value> },
    /// The call failed or its answer was lost: its usage is unknown.
    Failed { failure: ModelCallFailure, reason: String },
}

/// The platform's check in front of every outbound model call of a session (D1 = A). A runtime asks `admit` before the call
/// and `settle`s the call it was allowed to make, whatever its outcome. A transport failure of the check itself is an `Err`.
#[async_trait]
pub trait ModelCallGate: Send + Sync {
    async fn admit(&self, call: &ModelCallRequest) -> Result<ModelCallAdmission>;
    async fn settle(&self, call: &ModelCallRequest, outcome: ModelCallOutcome) -> Result<()>;
}

#[async_trait]
pub trait AgentRuntime: Send + Sync {
    fn name(&self) -> &str;
    async fn readiness(&self) -> Result<RuntimeReadiness>;
    /// Starts a session, or resumes one when `request.resume_from` is set. Every model call goes through `gate`.
    async fn start(&self, request: SessionStart, gate: Arc<dyn ModelCallGate>) -> Result<SessionId>;
    async fn state(&self, id: &SessionId) -> Result<SessionState>;
    async fn events(&self, id: &SessionId, after_sequence: u64) -> Result<Vec<RuntimeEventEnvelope>>;
    /// Asks the session to stop. The session stops before its next model call and reports `Stopped`.
    async fn stop(&self, id: &SessionId, reason: StopReason) -> Result<SessionState>;
    /// The checkpoint of a paused session.
    async fn checkpoint(&self, id: &SessionId) -> Result<SessionCheckpoint>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn start_request() -> SessionStart {
        SessionStart {
            contract_version: AGENT_RUNTIME_CONTRACT_VERSION,
            run_id: "run-1".into(),
            repo_id: RepoId::generate(),
            prompt: "run".into(),
            allowed_tools: vec!["get_file_content".into()],
            deadline_seconds: 60,
            resume_from: None,
        }
    }

    #[test]
    fn a_start_request_is_refused_for_another_version_a_missing_prompt_or_a_missing_deadline() {
        assert!(start_request().validate().is_ok());
        let other_version = SessionStart { contract_version: AGENT_RUNTIME_CONTRACT_VERSION + 1, ..start_request() };
        let no_deadline = SessionStart { deadline_seconds: 0, ..start_request() };
        let no_prompt = SessionStart { prompt: "  ".into(), ..start_request() };
        let no_run = SessionStart { run_id: String::new(), ..start_request() };
        for refused in [other_version, no_deadline, no_prompt, no_run] {
            assert!(refused.validate().is_err(), "{refused:?}");
        }
    }

    #[test]
    fn a_resume_needs_no_prompt_but_a_checkpoint_of_another_format_is_refused() {
        let checkpoint = SessionCheckpoint::new(2, vec![ModelMessage::user("go")]);
        let resume = SessionStart { prompt: String::new(), resume_from: Some(checkpoint.clone()), ..start_request() };
        assert!(resume.validate().is_ok());
        let foreign = SessionCheckpoint { format_version: CHECKPOINT_FORMAT_VERSION + 1, ..checkpoint };
        let refused = SessionStart { resume_from: Some(foreign), ..resume.clone() };
        assert!(refused.validate().is_err());
        let empty = SessionStart { resume_from: Some(SessionCheckpoint::new(0, Vec::new())), ..resume };
        assert!(empty.validate().is_err());
    }

    #[test]
    fn a_usage_nobody_saw_is_unknown_not_zero() {
        let unseen = RuntimeUsage::default();
        assert!(unseen.is_unknown());
        assert_eq!((unseen.input_tokens, unseen.output_tokens), (None, None));
        let seen_zero = RuntimeUsage { input_tokens: Some(0), output_tokens: Some(0), ..RuntimeUsage::default() };
        assert!(!seen_zero.is_unknown(), "a call that reported zero tokens is not an unknown one");
    }

    /// An adapter that meets the contract with the contract's types alone: it compiles here without any framework type, and it
    /// asks the gate before its model call, settles it, and ends on `Cancelled` or `Paused` as the stop reason says.
    struct ScriptedRuntime {
        events: Mutex<Vec<RuntimeEventEnvelope>>,
        state: Mutex<SessionState>,
        messages: Mutex<Vec<ModelMessage>>,
    }

    impl ScriptedRuntime {
        fn new() -> Self {
            Self { events: Mutex::new(Vec::new()), state: Mutex::new(SessionState::Running), messages: Mutex::new(Vec::new()) }
        }
        fn push(&self, event: RuntimeEvent) {
            let mut events = self.events.lock().unwrap();
            let sequence = events.len() as u64 + 1;
            events.push(RuntimeEventEnvelope { contract_version: AGENT_RUNTIME_CONTRACT_VERSION, sequence, event });
        }
    }

    #[async_trait]
    impl AgentRuntime for ScriptedRuntime {
        fn name(&self) -> &str {
            "scripted"
        }
        async fn readiness(&self) -> Result<RuntimeReadiness> {
            Ok(RuntimeReadiness::Ready { contract_version: AGENT_RUNTIME_CONTRACT_VERSION })
        }
        async fn start(&self, request: SessionStart, gate: Arc<dyn ModelCallGate>) -> Result<SessionId> {
            request.validate()?;
            let id = SessionId::new("scripted-1").unwrap();
            self.push(RuntimeEvent::Started { session_id: id.clone() });
            self.messages.lock().unwrap().push(ModelMessage::user(request.prompt));
            let call = ModelCallRequest { call_key: "run-1:0".into(), round: 0, origin: "scripted".into(), deployment_id: None, estimated_input_tokens: None };
            match gate.admit(&call).await? {
                ModelCallAdmission::Allowed { .. } => {
                    gate.settle(&call, ModelCallOutcome::Completed { usage: RuntimeUsage::default(), receipt: None }).await?;
                    self.push(RuntimeEvent::Usage(RuntimeUsage::default()));
                }
                ModelCallAdmission::Denied(denial) => {
                    let reason = format!("{denial:?}");
                    *self.state.lock().unwrap() = SessionState::Finished(SessionOutcome::Failed { reason: reason.clone() });
                    self.push(RuntimeEvent::Terminal { outcome: SessionOutcome::Failed { reason } });
                }
            }
            Ok(id)
        }
        async fn state(&self, _id: &SessionId) -> Result<SessionState> {
            Ok(self.state.lock().unwrap().clone())
        }
        async fn events(&self, _id: &SessionId, after_sequence: u64) -> Result<Vec<RuntimeEventEnvelope>> {
            Ok(self.events.lock().unwrap().iter().filter(|envelope| envelope.sequence > after_sequence).cloned().collect())
        }
        async fn stop(&self, _id: &SessionId, reason: StopReason) -> Result<SessionState> {
            let next = match reason {
                StopReason::Paused => SessionState::Paused,
                StopReason::Cancelled => SessionState::Finished(SessionOutcome::Cancelled),
            };
            *self.state.lock().unwrap() = next.clone();
            self.push(RuntimeEvent::Stopped { reason });
            Ok(next)
        }
        async fn checkpoint(&self, _id: &SessionId) -> Result<SessionCheckpoint> {
            Ok(SessionCheckpoint::new(1, self.messages.lock().unwrap().clone()))
        }
    }

    struct CountingGate {
        allow: bool,
        admitted: Mutex<u32>,
        settled: Mutex<Vec<(String, ModelCallOutcome)>>,
        cap: Option<u64>,
    }

    #[async_trait]
    impl ModelCallGate for CountingGate {
        async fn admit(&self, _call: &ModelCallRequest) -> Result<ModelCallAdmission> {
            *self.admitted.lock().unwrap() += 1;
            Ok(if self.allow {
                ModelCallAdmission::Allowed { max_output_tokens: self.cap, probe_deadline_seconds: None }
            } else {
                ModelCallAdmission::Denied(ModelCallDenial::BudgetUnavailable { retry_at: Some("later".into()), breaker_open: false })
            })
        }
        async fn settle(&self, call: &ModelCallRequest, outcome: ModelCallOutcome) -> Result<()> {
            self.settled.lock().unwrap().push((call.call_key.clone(), outcome));
            Ok(())
        }
    }

    fn gate(allow: bool) -> Arc<CountingGate> {
        Arc::new(CountingGate { allow, admitted: Mutex::new(0), settled: Mutex::new(Vec::new()), cap: Some(512) })
    }

    #[tokio::test]
    async fn a_runtime_asks_the_gate_before_its_call_and_settles_with_the_usage_unknown() {
        let (runtime, gate) = (ScriptedRuntime::new(), gate(true));
        let id = runtime.start(start_request(), gate.clone()).await.unwrap();
        assert_eq!(*gate.admitted.lock().unwrap(), 1);
        let settled = gate.settled.lock().unwrap().clone();
        assert_eq!(settled, vec![("run-1:0".to_owned(), ModelCallOutcome::Completed { usage: RuntimeUsage::default(), receipt: None })], "settled under the key the runtime made");
        let events = runtime.events(&id, 0).await.unwrap();
        assert!(matches!(events[1].event, RuntimeEvent::Usage(ref usage) if usage.is_unknown()), "{events:?}");
        assert_eq!(runtime.events(&id, 1).await.unwrap().len(), events.len() - 1, "events after a sequence number only");
    }

    #[tokio::test]
    async fn a_denied_call_never_goes_out_and_ends_the_session() {
        let (runtime, gate) = (ScriptedRuntime::new(), gate(false));
        let id = runtime.start(start_request(), gate.clone()).await.unwrap();
        assert!(gate.settled.lock().unwrap().is_empty(), "a denied call has nothing to settle");
        let reason = format!("{:?}", ModelCallDenial::BudgetUnavailable { retry_at: Some("later".into()), breaker_open: false });
        assert_eq!(runtime.state(&id).await.unwrap(), SessionState::Finished(SessionOutcome::Failed { reason }), "the denial reaches the session with its retry time");
    }

    #[tokio::test]
    async fn pause_leaves_a_checkpoint_and_cancel_ends_the_session() {
        let (runtime, gate) = (ScriptedRuntime::new(), gate(true));
        let id = runtime.start(start_request(), gate).await.unwrap();
        assert_eq!(runtime.stop(&id, StopReason::Paused).await.unwrap(), SessionState::Paused);
        let checkpoint = runtime.checkpoint(&id).await.unwrap();
        assert!(checkpoint.validate().is_ok());
        let resume = SessionStart { prompt: String::new(), resume_from: Some(checkpoint), ..start_request() };
        assert!(resume.validate().is_ok(), "what a pause leaves is what a resume accepts");
        assert_eq!(runtime.stop(&id, StopReason::Cancelled).await.unwrap(), SessionState::Finished(SessionOutcome::Cancelled));
    }

    /// The contract names no framework. The test reads the module itself, so a framework type added to its public surface fails
    /// here and not in a copy of it.
    #[test]
    fn the_contract_source_names_no_agent_framework() {
        let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/agent_runtime.rs")).unwrap();
        let public_part = source.split("#[cfg(test)]").next().unwrap();
        for framework in ["rig::", "rig_core", "rig_agent", "langchain", "autogen", "crewai"] {
            assert!(!public_part.contains(framework), "the contract names {framework}");
        }
    }
}
