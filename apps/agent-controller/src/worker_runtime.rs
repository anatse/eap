//! `PlatformLoopRuntime` (REQ-ART-002, change `agent-runtime`): the worker's own loop behind the `AgentRuntime` SPI. It wraps `Worker::run` and
//! changes nothing in it: the session is one worker run, the gate it was given stands in front of every model call, the worker's events become
//! the session's events, and the platform's stop request is looked at before the next model call.
//!
//! What the wrapper does not do in this task, and says so:
//! - A resume (`resume_from`) goes on from the messages of the checkpoint: they are the history the run continues, `locate` does not build it
//!   again. The workspace files and the state of the process still come from the platform's own checkpoint (`restore_best_checkpoint`), as for
//!   every continuation of this worker; the contract's checkpoint carries neither (decision of task 1.4, option A).
//! - `allowed_tools` must be empty. The worker takes its tools from the run's profile and cannot narrow them from outside.
//! - `stop` works for a coding run. Explore and propose runs report their own end and are not stopped from outside.
//! - The checkpoint of a paused session is a view of the messages of the stage in hand when the run stopped; the platform checkpoint the worker
//!   publishes before each model request is still the one a continuation restores.

use super::{gate::PlatformModelGate, HarnessEvent, McpBridge, RuntimeTap, StopRequested, Worker, WorkerConfig, WorkerMode};
use adapter_contracts::{
    async_trait, AgentRuntime, Error, ModelCallAdmission, ModelCallGate, ModelCallOutcome, ModelCallRequest, ModelMessage, Result, RuntimeEvent, RuntimeEventEnvelope, RuntimeReadiness, RuntimeUsage, SessionCheckpoint, SessionId,
    SessionOutcome, SessionStart, SessionState, StopReason, AGENT_RUNTIME_CONTRACT_VERSION,
};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::watch;

pub(super) struct PlatformLoopRuntime {
    config: WorkerConfig,
    /// The one MCP session of this runtime: the worker of its session and [`Self::platform_gate`] speak on it, so the platform sees one handshake.
    pub(super) bridge: McpBridge,
    pub(super) sessions: Mutex<HashMap<SessionId, Arc<Session>>>,
}

impl PlatformLoopRuntime {
    pub(super) fn new(config: WorkerConfig) -> Result<Self> {
        let bridge = McpBridge::new(&config).map_err(|error| Error::Other(format!("{error:#}")))?;
        Ok(Self { config, bridge, sessions: Mutex::new(HashMap::new()) })
    }

    /// The worker's own check in front of its model calls: the server's admission and the usage report, on the session of this runtime.
    /// Handing it to `start` keeps the platform's accounting exactly as the bare worker makes it.
    pub(super) fn platform_gate(&self) -> Arc<dyn ModelCallGate> {
        Arc::new(PlatformModelGate::new(&self.config, self.bridge.clone()))
    }

    fn session(&self, id: &SessionId) -> Result<Arc<Session>> {
        self.sessions.lock().map_err(|_| Error::Other("the session table is poisoned".into()))?.get(id).cloned().ok_or_else(|| Error::NotFound(format!("session {}", id.as_str())))
    }
}

pub(super) struct Session {
    pub(super) events: Mutex<Vec<RuntimeEventEnvelope>>,
    pub(super) state: watch::Sender<SessionState>,
    pub(super) stop: Arc<std::sync::atomic::AtomicU8>,
    /// The messages of the stage in hand before the last model request.
    pub(super) messages: Mutex<Vec<ModelMessage>>,
    pub(super) calls: AtomicU32,
    /// The MCP session the worker of this session speaks on, kept so that the sharing with the runtime's gate can be checked.
    pub(super) bridge: McpBridge,
}

impl Session {
    fn push(&self, event: RuntimeEvent) {
        if let Ok(mut events) = self.events.lock() {
            let sequence = events.len() as u64 + 1;
            events.push(RuntimeEventEnvelope { contract_version: AGENT_RUNTIME_CONTRACT_VERSION, sequence, event });
        }
    }

    /// How the run ended becomes the state of the session and its last events.
    pub(super) fn finish(&self, ended: std::result::Result<anyhow::Result<()>, tokio::time::error::Elapsed>) {
        let outcome = match ended {
            Ok(Ok(())) => SessionOutcome::Succeeded,
            Ok(Err(error)) => match error.chain().find_map(|cause| cause.downcast_ref::<StopRequested>()) {
                Some(StopRequested(StopReason::Paused)) => {
                    self.push(RuntimeEvent::Stopped { reason: StopReason::Paused });
                    self.state.send_replace(SessionState::Paused);
                    return;
                }
                Some(StopRequested(StopReason::Cancelled)) => {
                    self.push(RuntimeEvent::Stopped { reason: StopReason::Cancelled });
                    SessionOutcome::Cancelled
                }
                None => SessionOutcome::Failed { reason: format!("{error:#}") },
            },
            Err(_) => SessionOutcome::TimedOut,
        };
        self.push(RuntimeEvent::Terminal { outcome: outcome.clone() });
        self.state.send_replace(SessionState::Finished(outcome));
    }
}

/// The gate the session was given, with its settled calls told to the session as usage events.
struct ObservedGate {
    inner: Arc<dyn ModelCallGate>,
    session: Arc<Session>,
}

#[async_trait]
impl ModelCallGate for ObservedGate {
    async fn admit(&self, call: &ModelCallRequest) -> Result<ModelCallAdmission> {
        self.session.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.admit(call).await
    }

    async fn settle(&self, call: &ModelCallRequest, outcome: ModelCallOutcome) -> Result<()> {
        let usage = match &outcome {
            ModelCallOutcome::Completed { usage, .. } => usage.clone(),
            ModelCallOutcome::Failed { .. } => RuntimeUsage::default(),
        };
        self.inner.settle(call, outcome).await?;
        self.session.push(RuntimeEvent::Usage(usage));
        Ok(())
    }
}

fn runtime_event(session: &Session, id: &SessionId, event: &HarnessEvent) -> Option<RuntimeEvent> {
    Some(match event {
        HarnessEvent::Started { .. } => RuntimeEvent::Started { session_id: id.clone() },
        HarnessEvent::ModelText { text } => RuntimeEvent::ModelOutput { text: text.clone() },
        HarnessEvent::ToolStarted { name, .. } => RuntimeEvent::ToolCall { name: name.clone(), phase: "started".into() },
        HarnessEvent::ToolFinished { name, .. } => RuntimeEvent::ToolCall { name: name.clone(), phase: "finished".into() },
        // An explore or a propose run reports a tool call once, when it is done.
        HarnessEvent::ExploreTool { name, .. } | HarnessEvent::ProposeTool { name, .. } => RuntimeEvent::ToolCall { name: name.clone(), phase: "finished".into() },
        HarnessEvent::ExploreAnswer { text, .. } => RuntimeEvent::ModelOutput { text: text.clone() },
        HarnessEvent::CheckpointPublished { .. } => RuntimeEvent::CheckpointAvailable { round: session.calls.load(Ordering::SeqCst) },
        _ => return None,
    })
}

#[async_trait]
impl AgentRuntime for PlatformLoopRuntime {
    fn name(&self) -> &str {
        "platform-loop"
    }

    async fn readiness(&self) -> Result<RuntimeReadiness> {
        Ok(RuntimeReadiness::Ready { contract_version: AGENT_RUNTIME_CONTRACT_VERSION })
    }

    async fn start(&self, request: SessionStart, gate: Arc<dyn ModelCallGate>) -> Result<SessionId> {
        request.validate()?;
        if !request.allowed_tools.is_empty() {
            return Err(Error::InvalidInput("PlatformLoopRuntime takes its tools from the profile of the run; allowed_tools must be empty".into()));
        }
        if request.run_id != self.config.agent_run_id || request.repo_id.to_string() != self.config.repository_id {
            return Err(Error::InvalidInput("the session names another run or repository than the one this runtime was made for".into()));
        }
        let mut config = self.config.clone();
        if !request.prompt.trim().is_empty() {
            config.task_prompt = request.prompt;
        }
        let mut worker = Worker::new(config).map_err(|error| Error::Other(format!("{error:#}")))?;
        if let Some(checkpoint) = &request.resume_from {
            let history: serde_json::Result<Vec<Value>> = checkpoint.messages.iter().map(serde_json::to_value).collect();
            worker.resume_messages = Some(history.map_err(|error| Error::InvalidInput(format!("the checkpoint holds a message the worker cannot read: {error}")))?);
        }
        worker.mcp = self.bridge.clone();

        let id = SessionId::new(format!("platform-loop:{}", self.config.agent_run_id)).ok_or_else(|| Error::InvalidInput("the run has no id".into()))?;
        let (state, _) = watch::channel(SessionState::Running);
        let session = Arc::new(Session { events: Mutex::new(Vec::new()), state, stop: Arc::new(std::sync::atomic::AtomicU8::new(0)), messages: Mutex::new(Vec::new()), calls: AtomicU32::new(0), bridge: worker.mcp.clone() });
        worker.tap = RuntimeTap {
            gate: Some(Arc::new(ObservedGate { inner: gate, session: session.clone() })),
            stop: session.stop.clone(),
            on_event: Some({
                let (session, id) = (session.clone(), id.clone());
                Arc::new(move |event: &HarnessEvent| {
                    if let Some(event) = runtime_event(&session, &id, event) {
                        session.push(event);
                    }
                })
            }),
            on_messages: Some({
                let session = session.clone();
                Arc::new(move |messages: &[Value]| {
                    let seen: Option<Vec<ModelMessage>> = messages.iter().map(|message| serde_json::from_value(message.clone()).ok()).collect();
                    if let (Some(seen), Ok(mut kept)) = (seen, session.messages.lock()) {
                        *kept = seen;
                    }
                })
            }),
        };
        self.sessions.lock().map_err(|_| Error::Other("the session table is poisoned".into()))?.insert(id.clone(), session.clone());
        let deadline = Duration::from_secs(request.deadline_seconds);
        tokio::spawn(async move {
            let ended = tokio::time::timeout(deadline, worker.run()).await;
            session.finish(ended);
        });
        Ok(id)
    }

    async fn state(&self, id: &SessionId) -> Result<SessionState> {
        Ok(self.session(id)?.state.borrow().clone())
    }

    async fn events(&self, id: &SessionId, after_sequence: u64) -> Result<Vec<RuntimeEventEnvelope>> {
        let session = self.session(id)?;
        let events = session.events.lock().map_err(|_| Error::Other("the event list is poisoned".into()))?;
        Ok(events.iter().filter(|envelope| envelope.sequence > after_sequence).cloned().collect())
    }

    async fn stop(&self, id: &SessionId, reason: StopReason) -> Result<SessionState> {
        if self.config.mode != WorkerMode::Coding {
            return Err(Error::InvalidInput("PlatformLoopRuntime stops a coding run only; an explore or propose run reports its own end".into()));
        }
        let session = self.session(id)?;
        let mut changes = session.state.subscribe();
        if *changes.borrow() == SessionState::Running {
            session.stop.store(if reason == StopReason::Paused { 1 } else { 2 }, Ordering::SeqCst);
        }
        // The run looks at the flag before its next model call, so the answer comes when the call in hand is done.
        let _ = changes.wait_for(|state| *state != SessionState::Running).await;
        let state = session.state.borrow().clone();
        Ok(state)
    }

    async fn checkpoint(&self, id: &SessionId) -> Result<SessionCheckpoint> {
        let session = self.session(id)?;
        if *session.state.borrow() != SessionState::Paused {
            return Err(Error::InvalidInput("only a paused session has a checkpoint".into()));
        }
        let messages = session.messages.lock().map_err(|_| Error::Other("the message view is poisoned".into()))?.clone();
        if messages.is_empty() {
            return Err(Error::InvalidInput("the run stopped before it had a message to hand over".into()));
        }
        Ok(SessionCheckpoint::new(session.calls.load(Ordering::SeqCst), messages))
    }
}
