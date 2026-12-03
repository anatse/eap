//! 1.3 (REQ-ART-001, REQ-ART-003): the real `RigRuntime` against a stub OpenAI-compatible server that records the bodies it receives. The
//! gate is the test's own; Rig, its hooks, its streaming and the converter are the real ones.

use super::*;
use adapter_contracts::{ModelMessage, ModelRole, RepoId};
use std::collections::VecDeque;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct Stub {
    bodies: Arc<Mutex<Vec<serde_json::Value>>>,
    url: String,
}

fn chunk(delta: serde_json::Value, finish: Option<&str>) -> String {
    let value = serde_json::json!({"id": "c", "object": "chat.completion.chunk", "model": "m", "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]});
    format!("data: {value}\n\n")
}

fn usage_chunk(prompt: u64, completion: u64) -> String {
    let value = serde_json::json!({"id": "c", "object": "chat.completion.chunk", "model": "m", "choices": [], "usage": {"prompt_tokens": prompt, "completion_tokens": completion, "total_tokens": prompt + completion}});
    format!("data: {value}\n\n")
}

/// The model asks for the tool `add(2, 3)`; `usage` is what the provider reports for the call, when it reports any.
fn tool_turn(usage: Option<(u64, u64)>) -> String {
    let mut text = chunk(serde_json::json!({"role": "assistant", "tool_calls": [{"index": 0, "id": "call_1", "type": "function", "function": {"name": "add", "arguments": "{\"a\":2,\"b\":3}"}}]}), None);
    text += &chunk(serde_json::json!({}), Some("tool_calls"));
    if let Some((prompt, completion)) = usage {
        text += &usage_chunk(prompt, completion);
    }
    text + "data: [DONE]\n\n"
}

fn text_turn(answer: &str, usage: Option<(u64, u64)>) -> String {
    let mut text = chunk(serde_json::json!({"role": "assistant", "content": answer}), None);
    text += &chunk(serde_json::json!({}), Some("stop"));
    if let Some((prompt, completion)) = usage {
        text += &usage_chunk(prompt, completion);
    }
    text + "data: [DONE]\n\n"
}

async fn stub(script: Vec<String>) -> Stub {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let bodies: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
    let script: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(script.into()));
    let recorded = bodies.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else { break };
            let (recorded, script) = (recorded.clone(), script.clone());
            tokio::spawn(async move {
                let mut request = Vec::new();
                let (head_end, length) = loop {
                    let mut chunk = [0u8; 8192];
                    let read = socket.read(&mut chunk).await.unwrap_or(0);
                    if read == 0 {
                        return;
                    }
                    request.extend_from_slice(&chunk[..read]);
                    if let Some(end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&request[..end]).to_lowercase();
                        let length = head.lines().find_map(|line| line.strip_prefix("content-length:")).and_then(|value| value.trim().parse().ok()).unwrap_or(0usize);
                        break (end + 4, length);
                    }
                };
                while request.len() < head_end + length {
                    let mut chunk = [0u8; 8192];
                    let read = socket.read(&mut chunk).await.unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..read]);
                }
                let body = serde_json::from_slice(&request[head_end..head_end + length]).unwrap_or(serde_json::Value::Null);
                recorded.lock().unwrap().push(body);
                let reply = script.lock().unwrap().pop_front().unwrap_or_else(|| text_turn("script exhausted", None));
                if let Some(partial) = reply.strip_prefix("DROP:") {
                    // A stream that dies in the middle: headers and one chunk, then the socket is closed with no terminator.
                    let _ = socket.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n").await;
                    let _ = socket.write_all(format!("{:x}\r\n{}\r\n", partial.len(), partial).as_bytes()).await;
                    let _ = socket.shutdown().await;
                    return;
                }
                let head = format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", reply.len());
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(reply.as_bytes()).await;
            });
        }
    });
    Stub { bodies, url }
}

fn add_tool() -> RigTool {
    RigTool {
        name: "add".into(),
        description: "add two integers".into(),
        parameters: serde_json::json!({"type": "object", "properties": {"a": {"type": "integer"}, "b": {"type": "integer"}}, "required": ["a", "b"]}),
        run: Arc::new(|arguments| Ok((arguments["a"].as_i64().unwrap_or(0) + arguments["b"].as_i64().unwrap_or(0)).to_string())),
    }
}

fn runtime_for(url: &str, repo_id: RepoId) -> RigRuntime {
    RigRuntime::new(RigConfig {
        run_id: "run-1".into(),
        repo_id,
        base_url: url.to_owned(),
        api_key: "key".into(),
        model: "m".into(),
        preamble: "You can use tools.".into(),
        tools: vec![add_tool()],
        max_turns: 5,
        max_tokens: Some(64),
        deployment_id: Some("deployment-1".into()),
    })
}

fn start_for(repo_id: RepoId, resume_from: Option<SessionCheckpoint>) -> SessionStart {
    SessionStart {
        contract_version: AGENT_RUNTIME_CONTRACT_VERSION,
        run_id: "run-1".into(),
        repo_id,
        prompt: if resume_from.is_some() { String::new() } else { "what is 2+3".into() },
        allowed_tools: Vec::new(),
        deadline_seconds: 30,
        resume_from,
    }
}

type AfterSettle = Box<dyn FnMut(usize) + Send>;

/// The gate of the tests: what it was asked and told, in order, and what it answers.
struct TestGate {
    log: Mutex<Vec<String>>,
    settled: Mutex<Vec<ModelCallOutcome>>,
    stub_hits: Option<Arc<Mutex<Vec<serde_json::Value>>>>,
    deny: bool,
    /// Called after a settle: the test's way of asking the runtime to stop at a precise place.
    after_settle: Mutex<Option<AfterSettle>>,
}

impl TestGate {
    fn new(stub: Option<&Stub>) -> Arc<Self> {
        Arc::new(Self { log: Mutex::default(), settled: Mutex::default(), stub_hits: stub.map(|stub| stub.bodies.clone()), deny: false, after_settle: Mutex::new(None) })
    }
}

#[async_trait]
impl ModelCallGate for TestGate {
    async fn admit(&self, call: &ModelCallRequest) -> Result<ModelCallAdmission> {
        let hits = self.stub_hits.as_ref().map_or(0, |bodies| bodies.lock().unwrap().len());
        self.log.lock().unwrap().push(format!("admit {} round={} deployment={:?} stub_hits={hits}", call.call_key, call.round, call.deployment_id));
        if self.deny {
            return Ok(ModelCallAdmission::Denied(adapter_contracts::ModelCallDenial::BudgetUnavailable { retry_at: None, breaker_open: false }));
        }
        Ok(ModelCallAdmission::Allowed { max_output_tokens: None, probe_deadline_seconds: None })
    }

    async fn settle(&self, call: &ModelCallRequest, outcome: ModelCallOutcome) -> Result<()> {
        self.log.lock().unwrap().push(format!("settle {}", call.call_key));
        let count = {
            let mut settled = self.settled.lock().unwrap();
            settled.push(outcome);
            settled.len()
        };
        if let Some(callback) = self.after_settle.lock().unwrap().as_mut() {
            callback(count);
        }
        Ok(())
    }
}

async fn wait_for(runtime: &RigRuntime, id: &SessionId, done: impl Fn(&SessionState) -> bool) -> SessionState {
    for _ in 0..400 {
        let state = runtime.state(id).await.unwrap();
        if done(&state) {
            return state;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the session did not reach the state in time");
}

fn finished(state: &SessionState) -> bool {
    matches!(state, SessionState::Finished(_))
}

fn usage_of(outcome: &ModelCallOutcome) -> (Option<u64>, Option<u64>) {
    match outcome {
        ModelCallOutcome::Completed { usage, .. } => (usage.input_tokens, usage.output_tokens),
        other => panic!("a call that answered settles as completed, got {other:?}"),
    }
}

fn messages_of(body: &serde_json::Value) -> serde_json::Value {
    body.get("messages").cloned().unwrap_or(serde_json::Value::Null)
}

/// The shared contract suite (task 1.4, REQ-ART-003) on the real `RigRuntime`: the model asks for a tool in every call but the last, so a
/// script of N calls is a loop of N-1 tool rounds and a closing answer.
struct RigHarness;

struct StubSeen(Arc<Mutex<Vec<serde_json::Value>>>);

impl adapter_contracts::contract_suite::ModelSeen for StubSeen {
    fn requests(&self) -> Vec<serde_json::Value> {
        self.0.lock().unwrap().clone()
    }
}

#[async_trait]
impl adapter_contracts::contract_suite::Harness for RigHarness {
    async fn fixture(&self, calls: Vec<adapter_contracts::contract_suite::ScriptedCall>) -> adapter_contracts::contract_suite::Fixture {
        let repo_id = RepoId::generate();
        let last = calls.len() - 1;
        let script = calls.iter().enumerate().map(|(index, call)| if index == last { text_turn("5", call.usage) } else { tool_turn(call.usage) }).collect();
        let model = stub(script).await;
        adapter_contracts::contract_suite::Fixture { runtime: Arc::new(runtime_for(&model.url, repo_id)), start: start_for(repo_id, None), model: Arc::new(StubSeen(model.bodies.clone())) }
    }
}

#[tokio::test]
async fn the_shared_contract_suite_passes_on_the_rig_runtime() {
    adapter_contracts::contract_suite::run_all(&RigHarness).await;
}

#[tokio::test]
async fn the_gate_is_asked_before_each_model_call_and_told_the_usage_each_call_reported() {
    let model = stub(vec![tool_turn(Some((10, 5))), text_turn("5", Some((20, 1)))]).await;
    let gate = TestGate::new(Some(&model));
    let repo_id = RepoId::generate();
    let runtime = runtime_for(&model.url, repo_id);
    let id = runtime.start(start_for(repo_id, None), gate.clone()).await.unwrap();
    assert_eq!(wait_for(&runtime, &id, finished).await, SessionState::Finished(SessionOutcome::Succeeded));

    assert_eq!(
        *gate.log.lock().unwrap(),
        ["admit run-1:1 round=0 deployment=Some(\"deployment-1\") stub_hits=0", "settle run-1:1", "admit run-1:2 round=1 deployment=Some(\"deployment-1\") stub_hits=1", "settle run-1:2"],
        "asked before each call (the model had received none, then one request) and told after it"
    );
    assert_eq!(gate.settled.lock().unwrap().iter().map(usage_of).collect::<Vec<_>>(), [(Some(10), Some(5)), (Some(20), Some(1))]);
    let events: Vec<RuntimeEvent> = runtime.events(&id, 0).await.unwrap().into_iter().map(|envelope| envelope.event).collect();
    assert!(matches!(events.first(), Some(RuntimeEvent::Started { .. })), "{events:?}");
    assert!(events.iter().any(|event| matches!(event, RuntimeEvent::ToolCall { name, phase } if name == "add" && phase == "finished")), "{events:?}");
    assert!(events.iter().any(|event| matches!(event, RuntimeEvent::ModelOutput { text } if text == "5")), "{events:?}");
    assert!(matches!(events.last(), Some(RuntimeEvent::Terminal { outcome: SessionOutcome::Succeeded })), "{events:?}");
}

#[tokio::test]
async fn a_call_whose_usage_was_not_reported_stays_unknown_and_is_not_zero() {
    let model = stub(vec![tool_turn(Some((10, 5))), text_turn("5", None)]).await;
    let gate = TestGate::new(Some(&model));
    let repo_id = RepoId::generate();
    let runtime = runtime_for(&model.url, repo_id);
    let id = runtime.start(start_for(repo_id, None), gate.clone()).await.unwrap();
    assert_eq!(wait_for(&runtime, &id, finished).await, SessionState::Finished(SessionOutcome::Succeeded));

    let settled = gate.settled.lock().unwrap().clone();
    assert_eq!(settled.iter().map(usage_of).collect::<Vec<_>>(), [(Some(10), Some(5)), (None, None)], "the second call reported nothing: unknown, not (0, 0)");
    let usage: Vec<RuntimeUsage> = runtime
        .events(&id, 0)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|envelope| match envelope.event {
            RuntimeEvent::Usage(usage) => Some(usage),
            _ => None,
        })
        .collect();
    assert_eq!(usage.len(), 2);
    assert!(!usage[0].is_unknown() && usage[1].is_unknown(), "{usage:?}");
}

/// The pause and the resume through the real adapter: a stop requested right after the first call is settled ends the run before the second
/// call, the checkpoint holds the history in the platform's messages, and a new session resumed from it sends the model exactly the request an
/// uninterrupted run sent as its second one.
#[tokio::test]
async fn a_paused_session_resumes_from_its_checkpoint_to_the_request_an_uninterrupted_run_would_have_sent() {
    let repo_id = RepoId::generate();
    // The control: no stop, two calls.
    let control = stub(vec![tool_turn(Some((10, 5))), text_turn("5", Some((20, 1)))]).await;
    let runtime = runtime_for(&control.url, repo_id);
    let id = runtime.start(start_for(repo_id, None), TestGate::new(None)).await.unwrap();
    wait_for(&runtime, &id, finished).await;
    let control_second_request = messages_of(&control.bodies.lock().unwrap()[1]);

    // The run that is paused after its first call.
    let model = stub(vec![tool_turn(Some((10, 5))), text_turn("5", Some((20, 1)))]).await;
    let gate = TestGate::new(Some(&model));
    let runtime = Arc::new(runtime_for(&model.url, repo_id));
    let pause = runtime.clone();
    *gate.after_settle.lock().unwrap() = Some(Box::new(move |settled| {
        if settled == 1 {
            // The first call is settled: the platform asks the session to pause before its next call.
            let session = pause.sessions.lock().unwrap().values().next().cloned().expect("the session exists");
            session.stop.store(1, Ordering::SeqCst);
        }
    }));
    let id = runtime.start(start_for(repo_id, None), gate.clone()).await.unwrap();
    assert_eq!(wait_for(&runtime, &id, |state| *state != SessionState::Running).await, SessionState::Paused);
    assert_eq!(model.bodies.lock().unwrap().len(), 1, "the second call never went out");
    let checkpoint = runtime.checkpoint(&id).await.unwrap();
    assert!(checkpoint.validate().is_ok());
    let roles: Vec<&ModelRole> = checkpoint.messages.iter().map(|message| &message.role).collect();
    assert_eq!(roles, [&ModelRole::User, &ModelRole::Assistant, &ModelRole::Tool], "the history in the platform's messages, ending with the tool result");
    assert_eq!(checkpoint.messages[2].content.as_deref(), Some("5"));
    assert_eq!(gate.log.lock().unwrap().len(), 2, "the gate was not asked about the call that was never made");

    // The resume: a new runtime, a new session, the checkpoint.
    let resumed_model = stub(vec![text_turn("5", Some((20, 1)))]).await;
    let resumed = runtime_for(&resumed_model.url, repo_id);
    let id = resumed.start(start_for(repo_id, Some(checkpoint)), TestGate::new(None)).await.unwrap();
    assert_eq!(wait_for(&resumed, &id, finished).await, SessionState::Finished(SessionOutcome::Succeeded));
    assert_eq!(messages_of(&resumed_model.bodies.lock().unwrap()[0]), control_second_request, "the model is asked what it would have been asked");
}

#[tokio::test]
async fn a_cancelled_session_ends_and_has_no_checkpoint() {
    let repo_id = RepoId::generate();
    let model = stub(vec![tool_turn(Some((10, 5))), text_turn("5", Some((20, 1)))]).await;
    let gate = TestGate::new(Some(&model));
    let runtime = Arc::new(runtime_for(&model.url, repo_id));
    let cancel = runtime.clone();
    *gate.after_settle.lock().unwrap() = Some(Box::new(move |settled| {
        if settled == 1 {
            let session = cancel.sessions.lock().unwrap().values().next().cloned().expect("the session exists");
            session.stop.store(2, Ordering::SeqCst);
        }
    }));
    let id = runtime.start(start_for(repo_id, None), gate).await.unwrap();
    assert_eq!(wait_for(&runtime, &id, |state| *state != SessionState::Running).await, SessionState::Finished(SessionOutcome::Cancelled), "a cancel is terminal");
    assert!(runtime.checkpoint(&id).await.is_err(), "nothing resumes a cancelled session");
    assert_eq!(model.bodies.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn stop_answers_once_the_run_has_stopped() {
    let repo_id = RepoId::generate();
    let model = stub(vec![tool_turn(Some((10, 5))), text_turn("5", Some((20, 1)))]).await;
    let runtime = Arc::new(runtime_for(&model.url, repo_id));
    let id = runtime.start(start_for(repo_id, None), TestGate::new(None)).await.unwrap();
    // Whatever the run is doing, it ends in one of the two states stop is asked for, or it finished first.
    let state = runtime.stop(&id, StopReason::Paused).await.unwrap();
    assert!(matches!(state, SessionState::Paused | SessionState::Finished(_)), "{state:?}");
}

#[tokio::test]
async fn a_call_the_gate_refuses_is_not_made_and_the_session_fails_with_the_reason() {
    let repo_id = RepoId::generate();
    let model = stub(vec![text_turn("never", None)]).await;
    let gate = Arc::new(TestGate { log: Mutex::default(), settled: Mutex::default(), stub_hits: None, deny: true, after_settle: Mutex::new(None) });
    let runtime = runtime_for(&model.url, repo_id);
    let id = runtime.start(start_for(repo_id, None), gate.clone()).await.unwrap();
    let state = wait_for(&runtime, &id, finished).await;
    assert!(matches!(&state, SessionState::Finished(SessionOutcome::Failed { reason }) if reason.contains("refused")), "{state:?}");
    assert!(model.bodies.lock().unwrap().is_empty(), "a refused call never reached the model");
    assert!(gate.settled.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_call_that_dies_in_the_middle_is_settled_as_failed_with_its_usage_unknown() {
    let repo_id = RepoId::generate();
    let model = stub(vec![format!("DROP:{}", chunk(serde_json::json!({"role": "assistant", "content": "par"}), None))]).await;
    let gate = TestGate::new(Some(&model));
    let runtime = runtime_for(&model.url, repo_id);
    let id = runtime.start(start_for(repo_id, None), gate.clone()).await.unwrap();
    let state = wait_for(&runtime, &id, finished).await;
    assert!(matches!(state, SessionState::Finished(SessionOutcome::Failed { .. })), "{state:?}");
    let settled = gate.settled.lock().unwrap().clone();
    assert!(matches!(settled.as_slice(), [ModelCallOutcome::Failed { failure: ModelCallFailure::Transient, .. }]), "{settled:?}");
}

#[tokio::test]
async fn a_session_for_another_run_or_a_tool_the_runtime_lacks_is_refused() {
    let repo_id = RepoId::generate();
    let runtime = runtime_for("http://127.0.0.1:1/v1", repo_id);
    let other_run = SessionStart { run_id: "run-2".into(), ..start_for(repo_id, None) };
    let other_repo = start_for(RepoId::generate(), None);
    let unknown_tool = SessionStart { allowed_tools: vec!["rm".into()], ..start_for(repo_id, None) };
    for refused in [other_run, other_repo, unknown_tool] {
        assert!(runtime.start(refused, TestGate::new(None)).await.is_err());
    }
    let known_tool = SessionStart { allowed_tools: vec!["add".into()], ..start_for(repo_id, None) };
    assert!(runtime.start(known_tool, TestGate::new(None)).await.is_ok(), "a tool the runtime has is allowed");
}

/// The platform's history and Rig's, one into the other and back: what a checkpoint holds survives the trip, call ids and tool names included.
#[test]
fn the_platform_history_survives_the_trip_through_rig_messages() {
    let platform = vec![
        ModelMessage::user("what is 2+3"),
        ModelMessage {
            role: ModelRole::Assistant,
            content: None,
            tool_calls: vec![adapter_contracts::ModelToolCall {
                id: "call_1".into(),
                kind: "function".into(),
                function: adapter_contracts::ModelFunctionCall { name: "add".into(), arguments: "{\"a\":2,\"b\":3}".into() },
            }],
            tool_call_id: None,
        },
        ModelMessage { role: ModelRole::Tool, content: Some("5".into()), tool_calls: Vec::new(), tool_call_id: Some("call_1".into()) },
        ModelMessage { role: ModelRole::Assistant, content: Some("The sum is 5.".into()), tool_calls: Vec::new(), tool_call_id: None },
    ];
    let rig = convert::to_rig(&platform).unwrap();
    assert_eq!(rig.len(), 4);
    assert_eq!(convert::from_rig(&rig), platform);

    let system = vec![ModelMessage { role: ModelRole::System, content: Some("be brief".into()), tool_calls: Vec::new(), tool_call_id: None }];
    assert!(convert::to_rig(&system).is_err(), "a system message is Rig's preamble, not history");
    let orphan = vec![ModelMessage { role: ModelRole::Tool, content: Some("5".into()), tool_calls: Vec::new(), tool_call_id: Some("call_9".into()) }];
    assert!(convert::to_rig(&orphan).unwrap_err().0.contains("call_9"), "a tool result whose call nobody made is refused by name");
}

/// The contract names no framework. The public surface of the contract crate is read, not a copy of it.
#[test]
fn rig_is_named_by_this_crate_and_not_by_the_contract() {
    let contract = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../adapter-contracts/src/agent_runtime.rs")).unwrap();
    let public_part = contract.split("#[cfg(test)]").next().unwrap();
    assert!(!public_part.contains("rig_agent") && !public_part.contains("rig_core"), "a Rig type reached the public contract");
}
