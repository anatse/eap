//! `RigRuntime` (REQ-ART-001, REQ-ART-003, change `agent-runtime`, task 1.3): the second implementation of the `AgentRuntime` SPI, on Rig
//! (`rig-agent` 0.44.0), the candidate of decision AV2-D8. Nothing of Rig crosses the contract: this crate is the only one that names it.
//!
//! What the spike (`architecture-v2`, `evidence/2.5-rig-runtime.md`) found, and how it is used here:
//! - A hook runs before every model call and may stop the run. The hook asks the session's [`ModelCallGate`] (`admit`) and stops the run when
//!   the platform says stop (`StopReason`) or the gate refuses.
//! - The usage of a call is `Option` per component. A call whose usage was not reported settles with an unknown usage (all `None`), never with
//!   zeros, and the usage of the whole run is never used: it adds up only what was reported and understates the rest.
//! - The history is kept in the platform's messages (`ModelMessage`) and converted at the edge ([`convert`]). A Rig `AgentRun` is never stored:
//!   it is format-versioned, and a stop arrives as `Cancelled` carrying the history, which is what a checkpoint is made of.
//!
//! What this runtime does not do in this task, and says so:
//! - The output cap of an admission (`max_output_tokens`) is not applied to the request; the Model Gateway enforces it in production.
//! - Tools are given at construction (`RigTool`), not looked up on the platform. The platform's MCP tools reach Rig through an adapter of the
//!   controller, which is outside this task.

pub mod convert;

use adapter_contracts::{
    async_trait, AgentRuntime, Error, ModelCallAdmission, ModelCallFailure, ModelCallGate, ModelCallOutcome, ModelCallRequest, Result, RuntimeEvent, RuntimeEventEnvelope, RuntimeReadiness, RuntimeUsage,
    SessionCheckpoint, SessionId, SessionOutcome, SessionStart, SessionState, StopReason, AGENT_RUNTIME_CONTRACT_VERSION,
};
use futures_util::StreamExt;
use rig_agent::agent::{CompletionCallAction, CompletionCallEvent, HookContext, ModelTurnAction, ModelTurnFinished, MultiTurnStreamItem, RunSettled, SettledOutcome};
use rig_agent::prelude::*;
use rig_agent::run::PromptError;
use rig_core::message::Message;
use rig_core::providers::openai::{OpenAIConfig, Route};
use rig_core::tool::{DynamicTool, ToolExecutionError, ToolOutput};
use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::watch;

/// A tool the agent may call: its name, what it does, the JSON schema of its arguments, and what it runs.
#[derive(Clone)]
pub struct RigTool {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
    pub run: Arc<dyn Fn(serde_json::Value) -> std::result::Result<String, String> + Send + Sync>,
}

/// What a `RigRuntime` is made for: the OpenAI-compatible endpoint of the model and the run it serves.
#[derive(Clone)]
pub struct RigConfig {
    /// The platform's Agent Run this runtime serves. A session names the same one.
    pub run_id: String,
    pub repo_id: adapter_contracts::RepoId,
    /// Base URL of the chat completions route, for example `https://gateway/v1/deployments/<id>`.
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub preamble: String,
    pub tools: Vec<RigTool>,
    /// The most model calls one session may make.
    pub max_turns: usize,
    pub max_tokens: Option<u64>,
    /// The deployment the calls are attributed to, told to the gate.
    pub deployment_id: Option<String>,
}

pub struct RigRuntime {
    config: RigConfig,
    sessions: Mutex<HashMap<SessionId, Arc<Session>>>,
}

impl RigRuntime {
    pub fn new(config: RigConfig) -> Self {
        Self { config, sessions: Mutex::new(HashMap::new()) }
    }

    fn session(&self, id: &SessionId) -> Result<Arc<Session>> {
        self.sessions.lock().map_err(|_| Error::Other("the session table is poisoned".into()))?.get(id).cloned().ok_or_else(|| Error::NotFound(format!("session {}", id.as_str())))
    }
}

struct Session {
    events: Mutex<Vec<RuntimeEventEnvelope>>,
    state: watch::Sender<SessionState>,
    /// 0 none, 1 paused, 2 cancelled. Looked at by the hook before every model call.
    stop: AtomicU8,
    /// The history of the stopped run, in the platform's messages: what `checkpoint` hands over.
    checkpoint: Mutex<Option<SessionCheckpoint>>,
}

impl Session {
    fn push(&self, event: RuntimeEvent) {
        if let Ok(mut events) = self.events.lock() {
            let sequence = events.len() as u64 + 1;
            events.push(RuntimeEventEnvelope { contract_version: AGENT_RUNTIME_CONTRACT_VERSION, sequence, event });
        }
    }

    fn end(&self, outcome: SessionOutcome) {
        self.push(RuntimeEvent::Terminal { outcome: outcome.clone() });
        self.state.send_replace(SessionState::Finished(outcome));
    }
}

/// The hook of one session: the gate in front of every model call, the usage of each call settled, the stop flag looked at.
struct GateHook {
    gate: Arc<dyn ModelCallGate>,
    session: Arc<Session>,
    run_id: String,
    deployment_id: Option<String>,
    /// The call admitted and not yet settled.
    pending: Mutex<Option<ModelCallRequest>>,
    /// Why the gate stopped the run, when it did (a refusal, or the gate itself failed).
    refused: Arc<Mutex<Option<String>>>,
}

impl AgentHook for GateHook {
    async fn on_completion_call(&self, _ctx: &HookContext, event: CompletionCallEvent<'_>) -> CompletionCallAction {
        match self.session.stop.load(Ordering::SeqCst) {
            0 => {}
            1 => return CompletionCallAction::stop("paused"),
            _ => return CompletionCallAction::stop("cancelled"),
        }
        let call = ModelCallRequest {
            call_key: format!("{}:{}", self.run_id, event.turn),
            round: u32::try_from(event.turn.saturating_sub(1)).unwrap_or(u32::MAX),
            origin: "rig".to_owned(),
            deployment_id: self.deployment_id.clone(),
            estimated_input_tokens: None,
        };
        match self.gate.admit(&call).await {
            Ok(ModelCallAdmission::Allowed { .. }) => {
                if let Ok(mut pending) = self.pending.lock() {
                    *pending = Some(call);
                }
                CompletionCallAction::continue_run()
            }
            Ok(ModelCallAdmission::Denied(denial)) => self.refuse(format!("the gate refused the call: {denial:?}")),
            Err(error) => self.refuse(format!("the gate failed: {error}")),
        }
    }

    async fn on_model_turn_finished(&self, _ctx: &HookContext, event: ModelTurnFinished<'_>) -> ModelTurnAction {
        // The usage of this call as the call reported it. A call that reported none settles unknown, not zero.
        let usage = if event.usage.is_reported() {
            RuntimeUsage { input_tokens: event.usage.input_tokens, output_tokens: event.usage.output_tokens, reported_cost_micros: None, source: Some("rig".to_owned()) }
        } else {
            RuntimeUsage::default()
        };
        let call = self.pending.lock().ok().and_then(|mut pending| pending.take());
        if let Some(call) = call
            && let Err(error) = self.gate.settle(&call, ModelCallOutcome::Completed { usage: usage.clone(), receipt: None }).await
        {
            return ModelTurnAction::stop(format!("the gate could not settle the call: {error}"));
        }
        self.session.push(RuntimeEvent::Usage(usage));
        ModelTurnAction::continue_run()
    }

    async fn on_run_settled(&self, _ctx: &HookContext, event: RunSettled<'_>) {
        // A call admitted and never settled: the provider failed or its answer was lost. Its usage is unknown.
        let call = self.pending.lock().ok().and_then(|mut pending| pending.take());
        if let (Some(call), SettledOutcome::Error(message)) = (call, event.outcome) {
            let _ = self.gate.settle(&call, ModelCallOutcome::Failed { failure: ModelCallFailure::Transient, reason: message.to_owned() }).await;
            self.session.push(RuntimeEvent::Usage(RuntimeUsage::default()));
        }
    }
}

impl GateHook {
    fn refuse(&self, reason: String) -> CompletionCallAction {
        if let Ok(mut refused) = self.refused.lock() {
            *refused = Some(reason.clone());
        }
        CompletionCallAction::stop(reason)
    }
}

fn dynamic_tool(tool: &RigTool) -> Option<DynamicTool> {
    let name = rig_core::message::ToolName::new(&tool.name).ok()?;
    let run = tool.run.clone();
    Some(DynamicTool::new(name, tool.description.clone(), tool.parameters.clone(), move |arguments| {
        let run = run.clone();
        Box::pin(async move { run(arguments).map(ToolOutput::text).map_err(ToolExecutionError::other) }) as Pin<Box<dyn Future<Output = std::result::Result<ToolOutput, ToolExecutionError>> + Send>>
    }))
}

#[async_trait]
impl AgentRuntime for RigRuntime {
    fn name(&self) -> &str {
        "rig"
    }

    async fn readiness(&self) -> Result<RuntimeReadiness> {
        Ok(RuntimeReadiness::Ready { contract_version: AGENT_RUNTIME_CONTRACT_VERSION })
    }

    async fn start(&self, request: SessionStart, gate: Arc<dyn ModelCallGate>) -> Result<SessionId> {
        request.validate()?;
        if request.run_id != self.config.run_id || request.repo_id != self.config.repo_id {
            return Err(Error::InvalidInput("the session names another run or repository than the one this runtime was made for".into()));
        }
        // Empty means all the tools the runtime was made with; a name it does not have is refused.
        let tools: Vec<&RigTool> = if request.allowed_tools.is_empty() {
            self.config.tools.iter().collect()
        } else {
            request
                .allowed_tools
                .iter()
                .map(|name| self.config.tools.iter().find(|tool| &tool.name == name).ok_or_else(|| Error::InvalidInput(format!("tool {name:?} is not one of this runtime's"))))
                .collect::<Result<_>>()?
        };
        let (history, prompt) = match &request.resume_from {
            Some(checkpoint) => {
                let mut history = convert::to_rig(&checkpoint.messages).map_err(|error| Error::InvalidInput(error.to_string()))?;
                let pending = history.pop().ok_or_else(|| Error::InvalidInput("a checkpoint must hold at least one message".into()))?;
                (history, pending)
            }
            None => (Vec::new(), Message::user(request.prompt.clone())),
        };

        let id = SessionId::new(format!("rig:{}", self.config.run_id)).ok_or_else(|| Error::InvalidInput("the run has no id".into()))?;
        let (state, _) = watch::channel(SessionState::Running);
        let session = Arc::new(Session { events: Mutex::new(Vec::new()), state, stop: AtomicU8::new(0), checkpoint: Mutex::new(None) });
        let refused = Arc::new(Mutex::new(None));
        let hook = GateHook {
            gate,
            session: session.clone(),
            run_id: self.config.run_id.clone(),
            deployment_id: self.config.deployment_id.clone(),
            pending: Mutex::new(None),
            refused: refused.clone(),
        };

        let mut openai = OpenAIConfig::new(self.config.api_key.clone()).with_route(Route::Chat);
        openai.base_url = self.config.base_url.clone();
        let mut builder = AgentBuilder::new(openai.client().completion(&self.config.model)).preamble(&self.config.preamble).add_hook(hook);
        if let Some(max_tokens) = self.config.max_tokens {
            builder = builder.max_tokens(max_tokens);
        }
        let dynamic: Vec<DynamicTool> = tools.iter().filter_map(|tool| dynamic_tool(tool)).collect();
        let agent = builder.dynamic_tools(dynamic).build();

        self.sessions.lock().map_err(|_| Error::Other("the session table is poisoned".into()))?.insert(id.clone(), session.clone());
        session.push(RuntimeEvent::Started { session_id: id.clone() });
        let (max_turns, deadline) = (self.config.max_turns, Duration::from_secs(request.deadline_seconds));
        let resumed_round = request.resume_from.as_ref().map_or(0, |checkpoint| checkpoint.round);
        tokio::spawn(async move {
            let run = async {
                let mut stream = agent.prompt(prompt).max_turns(max_turns).history(history).stream();
                let mut outcome = SessionOutcome::Succeeded;
                while let Some(item) = stream.next().await {
                    match item {
                        Ok(MultiTurnStreamItem::ToolCall { tool_call }) => session.push(RuntimeEvent::ToolCall { name: tool_call.function.name.as_str().to_owned(), phase: "started".into() }),
                        Ok(MultiTurnStreamItem::ToolExecutionCommitted { tool_call, .. }) => session.push(RuntimeEvent::ToolCall { name: tool_call.function.name.as_str().to_owned(), phase: "finished".into() }),
                        Ok(MultiTurnStreamItem::FinalResponse(response)) => session.push(RuntimeEvent::ModelOutput { text: response.output().to_owned() }),
                        Ok(_) => {}
                        Err(PromptError::Cancelled { chat_history, .. }) => {
                            let refusal = refused.lock().ok().and_then(|slot| slot.clone());
                            if let Some(reason) = refusal {
                                outcome = SessionOutcome::Failed { reason };
                            } else if session.stop.load(Ordering::SeqCst) == 1 {
                                let calls = chat_history.iter().filter(|message| matches!(message, Message::Assistant(_))).count();
                                let round = resumed_round.saturating_add(u32::try_from(calls).unwrap_or(u32::MAX));
                                if let Ok(mut kept) = session.checkpoint.lock() {
                                    *kept = Some(SessionCheckpoint::new(round, convert::from_rig(&chat_history)));
                                }
                                session.push(RuntimeEvent::Stopped { reason: StopReason::Paused });
                                session.state.send_replace(SessionState::Paused);
                                return;
                            } else {
                                session.push(RuntimeEvent::Stopped { reason: StopReason::Cancelled });
                                outcome = SessionOutcome::Cancelled;
                            }
                        }
                        Err(error) => outcome = SessionOutcome::Failed { reason: error.to_string() },
                    }
                }
                session.end(outcome);
            };
            if tokio::time::timeout(deadline, run).await.is_err() {
                session.end(SessionOutcome::TimedOut);
            }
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
        let session = self.session(id)?;
        let mut changes = session.state.subscribe();
        if *changes.borrow() == SessionState::Running {
            session.stop.store(if reason == StopReason::Paused { 1 } else { 2 }, Ordering::SeqCst);
        }
        // The hook looks at the flag before the next model call, so the answer comes when the call in hand is done.
        let _ = changes.wait_for(|state| *state != SessionState::Running).await;
        let state = session.state.borrow().clone();
        Ok(state)
    }

    async fn checkpoint(&self, id: &SessionId) -> Result<SessionCheckpoint> {
        let session = self.session(id)?;
        if *session.state.borrow() != SessionState::Paused {
            return Err(Error::InvalidInput("only a paused session has a checkpoint".into()));
        }
        let checkpoint = session.checkpoint.lock().map_err(|_| Error::Other("the checkpoint is poisoned".into()))?.clone();
        checkpoint.ok_or_else(|| Error::InvalidInput("the run stopped before it had a message to hand over".into()))
    }
}

#[cfg(test)]
mod tests;
