// Throwaway spike (architecture-v2 task 2.5): can rig-agent 0.44.0 sit behind the platform AgentRuntime SPI?
// Three conditions: (1) a hook before every model call that can stop the run and hand back the state,
// (2) unknown usage stays explicit, (3) history lives in platform types.
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use futures::StreamExt;
use rig_agent::agent::{
    CompletionCallAction, CompletionCallEvent, HookContext, ModelTurnAction, ModelTurnFinished, MultiTurnStreamItem,
};
use rig_agent::prelude::*;
use rig_core::providers::openai::{OpenAIConfig, Route};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

// ---------- stub OpenAI-compatible server: records bodies, replies from a script ----------
#[derive(Clone)]
struct Stub { bodies: Arc<Mutex<Vec<serde_json::Value>>>, script: Arc<Mutex<VecDeque<String>>>, url: String }

fn chunk(delta: serde_json::Value, finish: Option<&str>) -> String {
    let v = serde_json::json!({"id":"c","object":"chat.completion.chunk","model":"m",
        "choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
    format!("data: {v}\n\n")
}
fn usage_chunk(p: u64, c: u64) -> String {
    let v = serde_json::json!({"id":"c","object":"chat.completion.chunk","model":"m","choices":[],
        "usage":{"prompt_tokens":p,"completion_tokens":c,"total_tokens":p+c}});
    format!("data: {v}\n\n")
}
fn tool_turn(with_usage: bool) -> String {
    let mut s = chunk(serde_json::json!({"role":"assistant","tool_calls":[{"index":0,"id":"call_1","type":"function",
        "function":{"name":"add","arguments":"{\"a\":2,\"b\":3}"}}]}), None);
    s += &chunk(serde_json::json!({}), Some("tool_calls"));
    if with_usage { s += &usage_chunk(10, 5); }
    s + "data: [DONE]\n\n"
}
fn text_turn(text: &str, with_usage: bool) -> String {
    let mut s = chunk(serde_json::json!({"role":"assistant","content":text}), None);
    s += &chunk(serde_json::json!({}), Some("stop"));
    if with_usage { s += &usage_chunk(20, 1); }
    s + "data: [DONE]\n\n"
}

async fn start_stub(script: Vec<String>) -> Stub {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let stub = Stub { bodies: Default::default(), script: Arc::new(Mutex::new(script.into())), url };
    let s2 = stub.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let s = s2.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let (head_end, len) = loop {
                    let mut tmp = [0u8; 8192];
                    let n = sock.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 { return; }
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..p]).to_lowercase();
                        let len = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse().ok()).unwrap_or(0usize);
                        break (p + 4, len);
                    }
                };
                while buf.len() < head_end + len {
                    let mut tmp = [0u8; 8192];
                    let n = sock.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 { break; }
                    buf.extend_from_slice(&tmp[..n]);
                }
                let body: serde_json::Value = serde_json::from_slice(&buf[head_end..head_end + len]).unwrap_or(serde_json::Value::Null);
                s.bodies.lock().unwrap().push(body);
                let reply = s.script.lock().unwrap().pop_front().unwrap_or_else(|| text_turn("script exhausted", false));
                if let Some(partial) = reply.strip_prefix("DROP:") {
                    // chunked stream that dies mid-way: headers + one chunk, then the socket is closed with no terminator
                    let _ = sock.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n").await;
                    let _ = sock.write_all(format!("{:x}\r\n{}\r\n", partial.len(), partial).as_bytes()).await;
                    let _ = sock.shutdown().await;
                    return;
                }
                let head = format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", reply.len());
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(reply.as_bytes()).await;
            });
        }
    });
    stub
}

// ---------- a tool ----------
struct Add;
#[derive(serde::Deserialize)] struct AddArgs { a: i64, b: i64 }
#[derive(Debug)] struct AddErr;
impl std::fmt::Display for AddErr { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "add failed") } }
impl std::error::Error for AddErr {}
impl rig_core::tool::Tool for Add {
    const NAME: &'static str = "add";
    type Args = AddArgs; type Output = i64; type Error = AddErr;
    fn description(&self) -> String { "add two integers".into() }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({"type":"object","properties":{"a":{"type":"integer"},"b":{"type":"integer"}},"required":["a","b"]})
    }
    async fn call(&self, _c: &mut rig_core::tool::ToolContext, a: AddArgs) -> Result<i64, AddErr> { Ok(a.a + a.b) }
}

// ---------- the platform-side hook: reserve before the call, settle after, optional stop ----------
#[derive(Clone, Default)]
struct Ledger { events: Arc<Mutex<Vec<String>>>, stop_at_turn: Option<usize> }
impl AgentHook for Ledger {
    async fn on_completion_call(&self, _ctx: &HookContext, e: CompletionCallEvent<'_>) -> CompletionCallAction {
        self.events.lock().unwrap().push(format!("reserve turn={} history_len={}", e.turn, e.history.len()));
        if self.stop_at_turn == Some(e.turn) {
            self.events.lock().unwrap().push(format!("STOP turn={}", e.turn));
            return CompletionCallAction::stop("budget exhausted");
        }
        CompletionCallAction::continue_run()
    }
    async fn on_run_settled(&self, _ctx: &HookContext, e: rig_agent::agent::RunSettled<'_>) {
        let how = match e.outcome { rig_agent::agent::SettledOutcome::Response(_) => "response".to_string(), rig_agent::agent::SettledOutcome::Error(m) => format!("error: {}", m.chars().take(160).collect::<String>()) };
        self.events.lock().unwrap().push(format!("run_settled {how} committed_messages={:?}", e.messages.map(|m| m.len())));
    }
    async fn on_model_turn_finished(&self, _ctx: &HookContext, e: ModelTurnFinished<'_>) -> ModelTurnAction {
        self.events.lock().unwrap().push(format!("settle turn={} usage_reported={} usage={:?}", e.turn, e.usage.is_reported(), e.usage));
        ModelTurnAction::continue_run()
    }
}

fn agent_for_model(url: &str, model: &str, hook: Ledger) -> rig_agent::Agent {
    let mut cfg = OpenAIConfig::new("spike-key").with_route(Route::Chat);
    cfg.base_url = url.to_string();
    AgentBuilder::new(cfg.client().completion(model)).preamble("You can use tools.").tool(Add).add_hook(hook).max_tokens(128).temperature(0.0).build()
}

fn agent_for(url: &str, hook: Ledger, history: Vec<rig_core::message::Message>) -> rig_agent::Agent {
    let mut cfg = OpenAIConfig::new("spike-key").with_route(Route::Chat);
    cfg.base_url = url.to_string();
    let model = cfg.client().completion("m");
    let b = AgentBuilder::new(model).preamble("test").tool(Add).add_hook(hook).max_tokens(64);
    let _ = history;
    b.build()
}

struct Outcome { items: Vec<String>, err: Option<String>, cancelled_history: Option<Vec<rig_core::message::Message>>,
                call_usages: Vec<rig_core::completion::Usage>, final_usage: Option<rig_core::completion::Usage>, final_text: Option<String> }

async fn drive(agent: &rig_agent::Agent, prompt: impl Into<rig_core::message::Message> + Send, history: Vec<rig_core::message::Message>) -> Outcome {
    let mut o = Outcome { items: vec![], err: None, cancelled_history: None, call_usages: vec![], final_usage: None, final_text: None };
    let mut s = agent.prompt(prompt).max_turns(5).history(history).stream();
    while let Some(it) = s.next().await {
        match it {
            Ok(MultiTurnStreamItem::StreamAssistantItem(_)) => {}
            Ok(MultiTurnStreamItem::CompletionCall(c)) => o.call_usages.push(c.usage),
            Ok(MultiTurnStreamItem::FinalResponse(r)) => { o.final_usage = Some(r.usage); o.final_text = Some(r.output().chars().take(200).collect()); }
            Ok(other) => o.items.push(format!("{:?}", other).chars().take(120).collect::<String>()),
            Err(rig_agent::run::PromptError::Cancelled { chat_history, reason }) => {
                o.err = Some(format!("Cancelled(reason={reason:?}, history_len={})", chat_history.len()));
                o.cancelled_history = Some(chat_history);
            }
            Err(e) => { o.err = Some(format!("{e:?}").chars().take(300).collect::<String>()); }
        }
    }
    o
}

fn roles(h: &[rig_core::message::Message]) -> Vec<&'static str> {
    h.iter().map(|m| match m { rig_core::message::Message::User { content } if content.iter().any(|c| matches!(c, rig_core::message::UserContent::ToolResult(_))) => "user(tool_result)", rig_core::message::Message::User { .. } => "user", rig_core::message::Message::Assistant(_) => "assistant", _ => "other" }).collect()
}
fn request_messages(body: &serde_json::Value) -> serde_json::Value { body.get("messages").cloned().unwrap_or(serde_json::Value::Null) }

#[tokio::main]
async fn main() {
    if let Some(url) = std::env::args().nth(1) {
        // real endpoint run: the stand's Ollama, no stub
        println!("=== R: real endpoint {url} ===");
        let hook = Ledger::default();
        let agent = agent_for_model(&url, &std::env::var("SPIKE_MODEL").unwrap_or("qwen2.5-coder:7b-instruct".into()), hook.clone());
        let o = drive(&agent, "Use the add tool to compute 2+3, then answer with the number only.", vec![]).await;
        for e in hook.events.lock().unwrap().iter() { println!("hook: {e}"); }
        for it in &o.items { println!("item: {it}"); }
        for (i, u) in o.call_usages.iter().enumerate() { println!("per-call usage[{i}] reported={} in={:?} out={:?}", u.is_reported(), u.input_tokens, u.output_tokens); }
        println!("final usage={:?} err={:?} final_text={:?}", o.final_usage.map(|u| (u.input_tokens, u.output_tokens)), o.err, o.final_text);
        return;
    }
    // ---- A: hook before every model call, stop, resume ----
    println!("=== A1: control, hook allows both calls ===");
    let stub1 = start_stub(vec![tool_turn(true), text_turn("5", true)]).await;
    let hook = Ledger::default();
    let agent = agent_for(&stub1.url, hook.clone(), vec![]);
    let o = drive(&agent, "what is 2+3", vec![]).await;
    println!("outbound requests: {}   err: {:?}", stub1.bodies.lock().unwrap().len(), o.err);
    for e in hook.events.lock().unwrap().iter() { println!("hook: {e}"); }
    let control_second_request = request_messages(&stub1.bodies.lock().unwrap()[1]);

    println!("\n=== A2: hook stops at turn 2 (the post-tool call) ===");
    let stub2 = start_stub(vec![tool_turn(true), text_turn("5", true)]).await;
    let hook = Ledger { stop_at_turn: Some(2), ..Default::default() };
    let agent = agent_for(&stub2.url, hook.clone(), vec![]);
    let o = drive(&agent, "what is 2+3", vec![]).await;
    println!("outbound requests: {} (control sent 2)   err: {:?}", stub2.bodies.lock().unwrap().len(), o.err);
    for e in hook.events.lock().unwrap().iter() { println!("hook: {e}"); }
    let saved = o.cancelled_history.expect("cancelled carries the history");
    println!("history carried by the stop: {:?}", roles(&saved));

    println!("\n=== A3: resume from that history with a fresh run (no rig run state persisted) ===");
    let stub3 = start_stub(vec![text_turn("5", true)]).await;
    let hook = Ledger::default();
    let agent = agent_for(&stub3.url, hook.clone(), vec![]);
    let mut history = saved.clone();
    let prompt = history.pop().expect("last message is the pending prompt");
    let o = drive(&agent, prompt, history).await;
    println!("outbound requests: {}   err: {:?}", stub3.bodies.lock().unwrap().len(), o.err);
    for e in hook.events.lock().unwrap().iter() { println!("hook: {e}"); }
    let resumed_request = request_messages(&stub3.bodies.lock().unwrap()[0]);
    println!("resumed request messages == control's second request messages: {}", resumed_request == control_second_request);
    if resumed_request != control_second_request {
        println!("  control: {control_second_request}\n  resumed: {resumed_request}");
    }

    // ---- B: unknown usage ----
    println!("\n=== B: the provider reports no usage on turn 2 ===");
    let stub4 = start_stub(vec![tool_turn(true), text_turn("5", false)]).await;
    let hook = Ledger::default();
    let agent = agent_for(&stub4.url, hook.clone(), vec![]);
    let o = drive(&agent, "what is 2+3", vec![]).await;
    for e in hook.events.lock().unwrap().iter() { println!("hook: {e}"); }
    for (i, u) in o.call_usages.iter().enumerate() { println!("per-call usage[{i}] reported={} {:?}", u.is_reported(), (u.input_tokens, u.output_tokens)); }
    let f = o.final_usage.unwrap();
    println!("aggregate usage reported={} input={:?} output={:?}  <- compare with the per-call lines", f.is_reported(), f.input_tokens, f.output_tokens);

    // ---- A3b: resume through the platform converter instead of rig's own messages ----
    println!("\n=== A3b: resume from converter-built history (platform JSON -> rig), not rig's own messages ===");
    let platform_json: Vec<serde_json::Value> = saved.iter().map(from_rig).collect();
    let via_converter: Vec<Message> = platform_json.iter().map(to_rig).collect();
    let stub5 = start_stub(vec![text_turn("5", true)]).await;
    let agent = agent_for(&stub5.url, Ledger::default(), vec![]);
    let mut h = via_converter; let pending = h.pop().unwrap();
    let o = drive(&agent, pending, h).await;
    let req = request_messages(&stub5.bodies.lock().unwrap()[0]);
    println!("outbound={} err={:?} request messages == control's second request: {}", stub5.bodies.lock().unwrap().len(), o.err, req == control_second_request);
    if req != control_second_request { println!("  control: {control_second_request}\n  got:     {req}"); }

    // ---- D: the provider call dies mid-stream after the hook reserved ----
    println!("\n=== D: stream drops mid-response (a reserved call that never settles) ===");
    let stub6 = start_stub(vec!["DROP:".to_string() + &chunk(serde_json::json!({"role":"assistant","content":"par"}), None)]).await;
    let hook = Ledger::default();
    let agent = agent_for(&stub6.url, hook.clone(), vec![]);
    let o = drive(&agent, "what is 2+3", vec![]).await;
    println!("outbound={} err={:?}", stub6.bodies.lock().unwrap().len(), o.err);
    for e in hook.events.lock().unwrap().iter() { println!("hook: {e}"); }

    // ---- request body Rig sends ----
    println!("\n=== request body Rig sends on the Chat route (first request of A1) ===");
    let b0 = stub1.bodies.lock().unwrap()[0].clone();
    println!("top-level keys: {:?}", b0.as_object().unwrap().keys().collect::<Vec<_>>());
    println!("max_tokens={:?} max_completion_tokens={:?} stream_options={:?}", b0.get("max_tokens"), b0.get("max_completion_tokens"), b0.get("stream_options"));

    // ---- E: the sans-IO state machine, no hooks, no HTTP ----
    println!("\n=== E: rig_agent::run::AgentRun driven by hand (sans-IO) ===");
    let mut run = rig_agent::run::AgentRun::new("what is 2+3").max_turns(5);
    let step = run.next_step().unwrap();
    println!("first step: {}", format!("{step:?}").chars().take(160).collect::<String>());
    let json = serde_json::to_string(&run).unwrap();
    let keys: Vec<String> = serde_json::from_str::<serde_json::Value>(&json).unwrap().as_object().unwrap().keys().cloned().collect();
    println!("serialized run: {} bytes, keys={:?}", json.len(), keys);
    let mut back: rig_agent::run::AgentRun = serde_json::from_str(&json).unwrap();
    let (e1, e2) = (format!("{:?}", run.next_step().unwrap_err()), format!("{:?}", back.next_step().unwrap_err()));
    println!("the pending state survives serialization (both refuse a second next_step the same way): {}", e1 == e2);
    println!("protocol enforcement: {}", e1.split("reason: ").nth(1).unwrap_or("").chars().take(110).collect::<String>());
    let tampered = json.replacen("\"format\":2", "\"format\":3", 1);
    println!("format 3 envelope: {}", match serde_json::from_str::<rig_agent::run::AgentRun>(&tampered) { Ok(_) => "accepted".to_string(), Err(e) => format!("refused: {e}") });

    // ---- C: history in platform types ----
    println!("\n=== C: platform checkpoint format <-> rig messages ===");
    let platform = serde_json::json!([
        {"role":"user","content":"what is 2+3"},
        {"role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function","function":{"name":"add","arguments":"{\"a\":2,\"b\":3}"}}]},
        {"role":"tool","tool_call_id":"call_1","name":"add","content":"5"},
        {"role":"assistant","content":"The sum is 5."}
    ]);
    let rig: Vec<rig_core::message::Message> = platform.as_array().unwrap().iter().map(to_rig).collect();
    println!("rig roles: {:?}", roles(&rig));
    let back: Vec<serde_json::Value> = rig.iter().map(from_rig).collect();
    println!("roundtrip equal: {}", serde_json::Value::Array(back.clone()) == platform);
    if serde_json::Value::Array(back.clone()) != platform { println!("  got: {}", serde_json::Value::Array(back)); }
    println!("rig's own message JSON (first 2): {}", serde_json::to_string(&rig[..2]).unwrap().chars().take(420).collect::<String>());
    println!("rig AgentRun envelope format (resume across versions is refused by name): RUN_FORMAT={}", rig_agent::run::RUN_FORMAT);
}

use rig_core::message::{AssistantContent, AssistantMessage, CallId, Message, ToolName};
fn to_rig(m: &serde_json::Value) -> Message {
    match m["role"].as_str().unwrap() {
        "user" => Message::user(m["content"].as_str().unwrap()),
        "assistant" => {
            let mut content = vec![];
            if let Some(t) = m["content"].as_str() { content.push(AssistantContent::text(t)); }
            for c in m["tool_calls"].as_array().into_iter().flatten() {
                let args: serde_json::Value = serde_json::from_str(c["function"]["arguments"].as_str().unwrap()).unwrap();
                content.push(AssistantContent::tool_call(c["id"].as_str().unwrap(), ToolName::new(c["function"]["name"].as_str().unwrap()).unwrap(), args));
            }
            Message::Assistant(AssistantMessage::new(content))
        }
        "tool" => Message::tool_result(CallId::from_wire(m["tool_call_id"].as_str().unwrap()), ToolName::new(m["name"].as_str().unwrap()).unwrap(), m["content"].as_str().unwrap()),
        r => panic!("role {r}"),
    }
}
fn from_rig(m: &Message) -> serde_json::Value {
    use rig_core::message::{ToolResultContent, UserContent};
    match m {
        Message::User { content } => {
            if let Some(UserContent::ToolResult(r)) = content.iter().find(|c| matches!(c, UserContent::ToolResult(_))) {
                let text = r.content.iter().map(|c| match c { ToolResultContent::Text(t) => t.text().to_string(), ToolResultContent::Json { value } => value.to_string(), _ => String::new() }).collect::<String>();
                serde_json::json!({"role":"tool","tool_call_id":r.call.wire().to_string(),"name":r.name.as_str(),"content":text})
            } else {
                let text = content.iter().filter_map(|c| match c { UserContent::Text(t) => Some(t.text().to_string()), _ => None }).collect::<String>();
                serde_json::json!({"role":"user","content":text})
            }
        }
        Message::Assistant(a) => {
            let text: String = a.content.iter().filter_map(|c| match c { AssistantContent::Text(t) => Some(t.text().to_string()), _ => None }).collect();
            let calls: Vec<serde_json::Value> = a.tool_calls().map(|c| serde_json::json!({"id":c.id.wire().to_string(),"type":"function","function":{"name":c.function.name.as_str(),"arguments":c.function.arguments_value().to_string()}})).collect();
            if calls.is_empty() { serde_json::json!({"role":"assistant","content":text}) }
            else { serde_json::json!({"role":"assistant","content":if text.is_empty() { serde_json::Value::Null } else { text.into() },"tool_calls":calls}) }
        }
        _ => serde_json::json!({"role":"other"}),
    }
}
