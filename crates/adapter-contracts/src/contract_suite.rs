//! The contract suite of the `AgentRuntime` SPI (REQ-ART-003, change `agent-runtime`): one set of checks that every runtime implementation passes.
//!
//! An implementation does not write its own copy of a check. It gives the suite a [`Harness`], which builds a runtime whose model answers a
//! script, and calls [`run_all`] (or one scenario). The scenarios speak the contract's types and the OpenAI-compatible request the model
//! receives; they name no runtime. A check a runtime cannot pass is a defect of the runtime or a decision about the contract, never a reason to
//! loosen the scenario for that runtime.
//!
//! The suite is behind the `contract-suite` feature: implementations enable it in their dev-dependencies, nothing else compiles it.

use crate::{
    async_trait, AgentRuntime, ModelCallAdmission, ModelCallDenial, ModelCallGate, ModelCallOutcome, ModelCallRequest, ModelMessage, Result, RuntimeEvent, RuntimeUsage, SessionCheckpoint, SessionId, SessionOutcome, SessionStart, SessionState,
    StopReason, AGENT_RUNTIME_CONTRACT_VERSION,
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Notify;

/// One model call of a script: what the model answers is the harness's business, what it reports about the tokens is the scenario's.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScriptedCall {
    /// `Some((input, output))`: the answer carries a usage. `None`: it carries none, and the usage is unknown.
    pub usage: Option<(u64, u64)>,
}

/// What the model received, as the runtime sent it.
pub trait ModelSeen: Send + Sync {
    /// The JSON body of every request that reached the model, in order.
    fn requests(&self) -> Vec<serde_json::Value>;
}

/// A runtime under test, with the model behind it.
pub struct Fixture {
    pub runtime: Arc<dyn AgentRuntime>,
    /// A valid request that starts a fresh session on this runtime.
    pub start: SessionStart,
    pub model: Arc<dyn ModelSeen>,
}

#[async_trait]
pub trait Harness: Send + Sync {
    /// A new runtime whose model answers `calls` in order, one answer per model call the session makes, and makes no other call.
    /// A session started on it makes exactly `calls.len()` model calls, then ends.
    async fn fixture(&self, calls: Vec<ScriptedCall>) -> Fixture;
}

/// The messages of a request, in the platform's format. A content given as a list of text parts (a valid OpenAI-compatible form that some
/// libraries send) is read as the text of its parts.
pub fn messages_of(request: &serde_json::Value) -> Vec<ModelMessage> {
    let mut messages = request.get("messages").cloned().unwrap_or_default();
    for message in messages.as_array_mut().into_iter().flatten() {
        if let Some(parts) = message.get("content").and_then(serde_json::Value::as_array) {
            let text: String = parts.iter().filter_map(|part| part.get("text").and_then(serde_json::Value::as_str)).collect();
            message["content"] = serde_json::Value::String(text);
        }
    }
    serde_json::from_value(messages).unwrap_or_else(|error| panic!("a request carries messages in the OpenAI-compatible form: {error}: {request}"))
}

/// The gate of the suite: what it was asked and told, in order, and what it answers. It can hold the session in a settle, so that a scenario
/// asks the runtime to stop between two model calls, at a place that does not depend on timing.
pub struct SuiteGate {
    log: Mutex<Vec<String>>,
    requests: Mutex<Vec<ModelCallRequest>>,
    settled: Mutex<Vec<ModelCallOutcome>>,
    deny: bool,
    hold_after: Option<usize>,
    held: Notify,
    release: Notify,
}

impl SuiteGate {
    fn build(deny: bool, hold_after: Option<usize>) -> Arc<Self> {
        Arc::new(Self { log: Mutex::default(), requests: Mutex::default(), settled: Mutex::default(), deny, hold_after, held: Notify::new(), release: Notify::new() })
    }

    pub fn allowing() -> Arc<Self> {
        Self::build(false, None)
    }

    pub fn refusing() -> Arc<Self> {
        Self::build(true, None)
    }

    /// Holds the session inside the settle of its `count`-th call until [`SuiteGate::release`].
    pub fn holding_after(count: usize) -> Arc<Self> {
        Self::build(false, Some(count))
    }

    pub async fn wait_until_held(&self) {
        within(self.held.notified()).await;
    }

    pub fn release(&self) {
        self.release.notify_one();
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn requests(&self) -> Vec<ModelCallRequest> {
        self.requests.lock().unwrap().clone()
    }

    fn settled(&self) -> Vec<ModelCallOutcome> {
        self.settled.lock().unwrap().clone()
    }
}

#[async_trait]
impl ModelCallGate for SuiteGate {
    async fn admit(&self, call: &ModelCallRequest) -> Result<ModelCallAdmission> {
        self.log.lock().unwrap().push(format!("admit {}", call.round));
        self.requests.lock().unwrap().push(call.clone());
        Ok(if self.deny {
            ModelCallAdmission::Denied(ModelCallDenial::BudgetUnavailable { retry_at: Some("2030-01-01T00:00:00Z".into()), breaker_open: false })
        } else {
            ModelCallAdmission::Allowed { max_output_tokens: None, probe_deadline_seconds: None }
        })
    }

    async fn settle(&self, call: &ModelCallRequest, outcome: ModelCallOutcome) -> Result<()> {
        self.log.lock().unwrap().push(format!("settle {}", call.round));
        let count = {
            let mut settled = self.settled.lock().unwrap();
            settled.push(outcome);
            settled.len()
        };
        if self.hold_after == Some(count) {
            self.held.notify_one();
            self.release.notified().await;
        }
        Ok(())
    }
}

/// A scenario that does not end in this time is a runtime that hangs.
const SCENARIO_LIMIT: Duration = Duration::from_secs(60);

async fn within<T>(work: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(SCENARIO_LIMIT, work).await.expect("the scenario did not finish in time: the runtime hangs")
}

async fn wait_for(runtime: &dyn AgentRuntime, id: &SessionId, done: impl Fn(&SessionState) -> bool) -> SessionState {
    within(async {
        loop {
            let state = runtime.state(id).await.expect("the session is known to its runtime");
            if done(&state) {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
}

async fn finished(runtime: &dyn AgentRuntime, id: &SessionId) -> SessionOutcome {
    match wait_for(runtime, id, |state| matches!(state, SessionState::Finished(_))).await {
        SessionState::Finished(outcome) => outcome,
        other => unreachable!("waited for a finished session, got {other:?}"),
    }
}

fn calls(usage: &[Option<(u64, u64)>]) -> Vec<ScriptedCall> {
    usage.iter().map(|usage| ScriptedCall { usage: *usage }).collect()
}

fn usage_of(outcome: &ModelCallOutcome) -> RuntimeUsage {
    match outcome {
        ModelCallOutcome::Completed { usage, .. } => usage.clone(),
        other => panic!("a call that answered settles as completed, got {other:?}"),
    }
}

/// Every scenario, in one run.
pub async fn run_all(harness: &dyn Harness) {
    a_session_runs_to_its_end_and_tells_it_in_order(harness).await;
    the_gate_is_asked_before_each_model_call_and_told_what_the_call_reported(harness).await;
    a_usage_the_call_did_not_report_stays_unknown(harness).await;
    a_call_the_gate_refuses_is_not_made_and_ends_the_session_failed(harness).await;
    a_start_request_the_contract_refuses_is_refused(harness).await;
    a_paused_session_leaves_a_checkpoint_that_a_resume_continues_from(harness).await;
    a_cancelled_session_ends_and_leaves_no_checkpoint(harness).await;
    stop_on_a_session_that_has_ended_changes_nothing(harness).await;
}

pub async fn a_session_runs_to_its_end_and_tells_it_in_order(harness: &dyn Harness) {
    let fixture = harness.fixture(calls(&[Some((10, 4)), Some((20, 6))])).await;
    let gate = SuiteGate::allowing();
    let id = within(fixture.runtime.start(fixture.start.clone(), gate)).await.expect("a valid request starts a session");
    assert_eq!(finished(fixture.runtime.as_ref(), &id).await, SessionOutcome::Succeeded);

    let events = fixture.runtime.events(&id, 0).await.unwrap();
    assert!(events.iter().all(|envelope| envelope.contract_version == AGENT_RUNTIME_CONTRACT_VERSION));
    assert_eq!(events.iter().map(|envelope| envelope.sequence).collect::<Vec<_>>(), (1..=events.len() as u64).collect::<Vec<_>>(), "sequence numbers count up from one without a gap");
    assert!(matches!(&events.first().unwrap().event, RuntimeEvent::Started { session_id } if *session_id == id), "{events:?}");
    assert!(matches!(&events.last().unwrap().event, RuntimeEvent::Terminal { outcome: SessionOutcome::Succeeded }), "the last event is how the session ended: {events:?}");
    assert_eq!(events.iter().filter(|envelope| matches!(envelope.event, RuntimeEvent::Terminal { .. })).count(), 1, "a session ends once");
    let later = fixture.runtime.events(&id, 1).await.unwrap();
    assert_eq!(later.len(), events.len() - 1, "events after a sequence number only");
    assert!(fixture.runtime.checkpoint(&id).await.is_err(), "a session that ran to its end has nothing to resume from");
    assert_eq!(fixture.model.requests().len(), 2, "one request per scripted call");
}

pub async fn the_gate_is_asked_before_each_model_call_and_told_what_the_call_reported(harness: &dyn Harness) {
    let fixture = harness.fixture(calls(&[Some((10, 4)), Some((20, 6))])).await;
    let gate = SuiteGate::allowing();
    let id = within(fixture.runtime.start(fixture.start.clone(), gate.clone())).await.unwrap();
    assert_eq!(finished(fixture.runtime.as_ref(), &id).await, SessionOutcome::Succeeded);

    assert_eq!(gate.log(), ["admit 0", "settle 0", "admit 1", "settle 1"], "asked before each call, told after it");
    let requests = gate.requests();
    assert_eq!(requests.len(), 2);
    assert_ne!(requests[0].call_key, requests[1].call_key, "each call has its own key, or the ledger cannot tell a repeat from a new call");
    assert!(requests.iter().all(|call| !call.call_key.is_empty() && !call.origin.is_empty()));
    let told: Vec<_> = gate.settled().iter().map(usage_of).map(|usage| (usage.input_tokens, usage.output_tokens)).collect();
    assert_eq!(told, [(Some(10), Some(4)), (Some(20), Some(6))], "the usage the calls reported, call by call, not a running total");
    let events = fixture.runtime.events(&id, 0).await.unwrap();
    let reported: Vec<_> = events.iter().filter_map(|envelope| if let RuntimeEvent::Usage(usage) = &envelope.event { Some((usage.input_tokens, usage.output_tokens)) } else { None }).collect();
    assert_eq!(reported, told, "the session's events tell the same usage");
}

pub async fn a_usage_the_call_did_not_report_stays_unknown(harness: &dyn Harness) {
    let fixture = harness.fixture(calls(&[None, Some((7, 3))])).await;
    let gate = SuiteGate::allowing();
    let id = within(fixture.runtime.start(fixture.start.clone(), gate.clone())).await.unwrap();
    assert_eq!(finished(fixture.runtime.as_ref(), &id).await, SessionOutcome::Succeeded);

    let settled = gate.settled();
    let first = usage_of(&settled[0]);
    assert!(first.is_unknown(), "a call that reported no usage settles with an unknown usage, not with zeros: {first:?}");
    assert_eq!((first.input_tokens, first.output_tokens), (None, None));
    let second = usage_of(&settled[1]);
    assert_eq!((second.input_tokens, second.output_tokens), (Some(7), Some(3)), "an unknown call does not blur the call after it");
    let events = fixture.runtime.events(&id, 0).await.unwrap();
    let usage: Vec<_> = events.iter().filter_map(|envelope| if let RuntimeEvent::Usage(usage) = &envelope.event { Some(usage.clone()) } else { None }).collect();
    assert!(usage[0].is_unknown(), "the event of an unknown call is unknown too: {usage:?}");
}

pub async fn a_call_the_gate_refuses_is_not_made_and_ends_the_session_failed(harness: &dyn Harness) {
    let fixture = harness.fixture(calls(&[Some((1, 1))])).await;
    let gate = SuiteGate::refusing();
    let id = within(fixture.runtime.start(fixture.start.clone(), gate.clone())).await.unwrap();
    let outcome = finished(fixture.runtime.as_ref(), &id).await;
    assert!(matches!(outcome, SessionOutcome::Failed { .. }), "{outcome:?}");
    assert!(fixture.model.requests().is_empty(), "a refused call never reached the model");
    assert!(gate.settled().is_empty(), "a call that was not made has nothing to settle");
    assert_eq!(gate.log(), ["admit 0"]);
}

pub async fn a_start_request_the_contract_refuses_is_refused(harness: &dyn Harness) {
    let fixture = harness.fixture(calls(&[Some((1, 1))])).await;
    let refused = [
        SessionStart { contract_version: AGENT_RUNTIME_CONTRACT_VERSION + 1, ..fixture.start.clone() },
        SessionStart { prompt: "  ".into(), ..fixture.start.clone() },
        SessionStart { deadline_seconds: 0, ..fixture.start.clone() },
        SessionStart { resume_from: Some(SessionCheckpoint { format_version: crate::CHECKPOINT_FORMAT_VERSION + 1, ..SessionCheckpoint::new(1, vec![ModelMessage::user("go")]) }), ..fixture.start.clone() },
    ];
    for request in refused {
        let gate = SuiteGate::allowing();
        assert!(within(fixture.runtime.start(request.clone(), gate.clone())).await.is_err(), "{request:?}");
        assert!(gate.log().is_empty() && fixture.model.requests().is_empty(), "a refused request starts nothing");
    }
}

/// D3 = B, the half that is `Paused`: a pause stops the session before its next model call, leaves the checkpoint, and a new session started from
/// that checkpoint carries on from it.
pub async fn a_paused_session_leaves_a_checkpoint_that_a_resume_continues_from(harness: &dyn Harness) {
    let fixture = harness.fixture(calls(&[Some((10, 5)), Some((20, 1))])).await;
    let gate = SuiteGate::holding_after(1);
    let id = within(fixture.runtime.start(fixture.start.clone(), gate.clone())).await.unwrap();
    gate.wait_until_held().await;
    // The first call is settled and the session waits in the gate; the stop is asked and then the session goes on.
    let (stopped, ()) = within(async { tokio::join!(fixture.runtime.stop(&id, StopReason::Paused), async { gate.release() }) }).await;
    assert_eq!(stopped.unwrap(), SessionState::Paused, "stop answers once the session has stopped");
    assert_eq!(fixture.runtime.state(&id).await.unwrap(), SessionState::Paused);
    assert_eq!(fixture.model.requests().len(), 1, "the second call never went out");
    assert_eq!(gate.log(), ["admit 0", "settle 0"], "the gate was not asked about a call that was never made");
    let events = fixture.runtime.events(&id, 0).await.unwrap();
    assert!(events.iter().any(|envelope| envelope.event == RuntimeEvent::Stopped { reason: StopReason::Paused }), "{events:?}");
    assert!(!events.iter().any(|envelope| matches!(envelope.event, RuntimeEvent::Terminal { .. })), "a pause is not the end of the session: {events:?}");

    let checkpoint = fixture.runtime.checkpoint(&id).await.expect("a paused session has a checkpoint");
    assert!(checkpoint.validate().is_ok());
    assert_eq!(checkpoint.round, 1, "one model call was made");
    assert!(checkpoint.messages.len() >= 2, "the history holds the request and what the model answered: {:?}", checkpoint.messages);

    // The resume: a new runtime, a new session, only the checkpoint is handed over.
    let resumed = harness.fixture(calls(&[Some((20, 1))])).await;
    let request = SessionStart { prompt: String::new(), resume_from: Some(checkpoint.clone()), ..resumed.start.clone() };
    let gate = SuiteGate::allowing();
    let id = within(resumed.runtime.start(request, gate.clone())).await.expect("what a pause leaves is what a resume accepts");
    assert_eq!(finished(resumed.runtime.as_ref(), &id).await, SessionOutcome::Succeeded);
    let requests = resumed.model.requests();
    assert_eq!(requests.len(), 1, "the resumed session makes the one call that was left");
    let sent = messages_of(&requests[0]);
    assert!(
        sent.windows(checkpoint.messages.len()).any(|window| window == checkpoint.messages.as_slice()),
        "the model is asked with the history of the checkpoint, in order and unbroken.\ncheckpoint: {:?}\nsent: {:?}",
        checkpoint.messages,
        sent
    );
    let log = gate.log();
    assert!(matches!(log.as_slice(), [admit, settle] if admit.starts_with("admit ") && settle.starts_with("settle ")), "the resumed call goes through the gate like any other: {log:?}");
}

/// D3 = B, the half that is `Cancelled`: a cancel is terminal.
pub async fn a_cancelled_session_ends_and_leaves_no_checkpoint(harness: &dyn Harness) {
    let fixture = harness.fixture(calls(&[Some((10, 5)), Some((20, 1))])).await;
    let gate = SuiteGate::holding_after(1);
    let id = within(fixture.runtime.start(fixture.start.clone(), gate.clone())).await.unwrap();
    gate.wait_until_held().await;
    let (stopped, ()) = within(async { tokio::join!(fixture.runtime.stop(&id, StopReason::Cancelled), async { gate.release() }) }).await;
    assert_eq!(stopped.unwrap(), SessionState::Finished(SessionOutcome::Cancelled));
    assert_eq!(fixture.model.requests().len(), 1, "the second call never went out");
    assert!(fixture.runtime.checkpoint(&id).await.is_err(), "nothing resumes a cancelled session");
    let events = fixture.runtime.events(&id, 0).await.unwrap();
    assert!(matches!(&events.last().unwrap().event, RuntimeEvent::Terminal { outcome: SessionOutcome::Cancelled }), "{events:?}");
    assert!(events.iter().any(|envelope| envelope.event == RuntimeEvent::Stopped { reason: StopReason::Cancelled }), "{events:?}");
    // A second stop does not bring the session back.
    let again = within(fixture.runtime.stop(&id, StopReason::Paused)).await;
    assert!(again.is_err() || again.unwrap() == SessionState::Finished(SessionOutcome::Cancelled));
    assert_eq!(fixture.runtime.state(&id).await.unwrap(), SessionState::Finished(SessionOutcome::Cancelled));
}

pub async fn stop_on_a_session_that_has_ended_changes_nothing(harness: &dyn Harness) {
    let fixture = harness.fixture(calls(&[Some((1, 1))])).await;
    let id = within(fixture.runtime.start(fixture.start.clone(), SuiteGate::allowing())).await.unwrap();
    assert_eq!(finished(fixture.runtime.as_ref(), &id).await, SessionOutcome::Succeeded);
    let after = within(fixture.runtime.stop(&id, StopReason::Cancelled)).await;
    assert!(after.is_err() || after.unwrap() == SessionState::Finished(SessionOutcome::Succeeded), "a finished session stays as it ended");
    assert_eq!(fixture.runtime.state(&id).await.unwrap(), SessionState::Finished(SessionOutcome::Succeeded));
}
