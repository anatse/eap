//! Is this deployment usable by an agent? (`model-provider-admin` task 5.1,
//! REQ-MPA-005.)
//!
//! A `GET /models` that answers proves a server is there, not that a model can
//! drive the agent loop; that was the trap named in the task. So the probe asks
//! the model for what the loop needs: list the models, stream a reply, and
//! **call a tool**, in the mode the deployment declares -- native tool calls for
//! `openai-chat-completions-v1`, JSON in the text for `ollama-json-content-v1`.

use agent_controller_core::openai_stream::{ChatCompletionDecoder, ChatCompletionStream, StreamError};
use serde::Serialize;
use serde_json::{json, Value};
use std::time::Duration;

/// The answer of the deployment budget to a diagnostic request (REQ-PLW-021).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiagnosticReservation {
    /// The request may be sent; the key reports its usage afterwards.
    Admitted(String),
    /// The request is not sent. `code` is one of [`NOT_SENT_CODES`]: `token_budget` (the window cannot take it now) or
    /// `request_too_large` (no window ever can), and `detail` names the reserve and the limit or the remainder.
    Denied { code: &'static str, detail: String },
}

/// The problem codes of a diagnostic whose model request was never sent. Such a result says nothing about the model:
/// it is not stored as a verdict and does not replace an earlier admission of the same configuration.
pub const NOT_SENT_CODES: [&str; 3] = ["token_budget", "request_too_large", "admission_failed"];

/// The code and detail of the first problem when the request was not sent, else `None`.
pub fn not_sent_problem(problems: &[Value]) -> Option<(&str, &str)> {
    let first = problems.first()?;
    let code = first.get("code")?.as_str().filter(|code| NOT_SENT_CODES.contains(code))?;
    Some((code, first.get("detail").and_then(Value::as_str).unwrap_or_default()))
}

#[async_trait::async_trait]
pub trait DiagnosticRequestBudget: Send + Sync {
    /// `Err` is a failure of the admission itself; a refusal is [`DiagnosticReservation::Denied`].
    async fn reserve(&self, origin: &str, reserved_tokens: i64) -> Result<DiagnosticReservation, String>;
    async fn report(&self, request_key: &str, input_tokens: Option<i64>, output_tokens: Option<i64>) -> Result<(), String>;
}

/// The refusal of the Model Gateway's own admission, told apart from an answer of the provider (REQ-MGW-009): the request was not sent, and
/// the result says nothing about the model. `None` for anything else.
pub fn gateway_refusal(status: u16, body: &[u8]) -> Option<(&'static str, String)> {
    let parsed: Value = serde_json::from_slice(body).ok()?;
    let code = parsed.get("code")?.as_str()?;
    let message = parsed.get("message").and_then(Value::as_str).unwrap_or_default();
    match (status, code) {
        (429, "token_budget") => Some(("token_budget", message.to_owned())),
        (422, "request_too_large") => Some(("request_too_large", message.to_owned())),
        (503, "platform_unavailable") => Some(("admission_failed", "diagnostic admission failed: the model gateway could not reach the platform".to_owned())),
        _ => None,
    }
}

fn diagnostic_usage_token(usage: &Option<Value>, names: &[&str]) -> Option<i64> {
    names.iter().find_map(|name| usage.as_ref()?.get(*name)?.as_u64()).and_then(|value| i64::try_from(value).ok())
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Check {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Probe {
    pub ok: bool,
    pub checks: Vec<Check>,
    pub usage_confirmed: bool,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
}

/// A request names a response limit only when the deployment sets one (REQ-PLW-019): the platform adds no limit of its own.
fn set_response_limit(request: &mut Value, max_output_tokens: Option<u32>) {
    if let (Some(limit), Some(fields)) = (max_output_tokens, request.as_object_mut()) {
        fields.insert("max_tokens".into(), Value::from(limit));
    }
}

fn check(name: &'static str, ok: bool, detail: impl Into<String>) -> Check {
    Check { name, ok, detail: detail.into() }
}

fn clip(text: &str) -> String {
    text.chars().take(200).collect()
}

fn safe_provider_error(body: &[u8], api_key: Option<&str>) -> String {
    let raw = String::from_utf8_lossy(body);
    let value: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let message = value.pointer("/error/message").or_else(|| value.pointer("/message"))
        .and_then(Value::as_str).unwrap_or("provider returned an error");
    let code = value.pointer("/error/code").or_else(|| value.get("code")).map(Value::to_string);
    let mut safe = code.map_or_else(|| message.to_owned(), |code| format!("code={code}: {message}"));
    if let Some(key) = api_key.filter(|key| !key.is_empty()) { safe = safe.replace(key, "[redacted]"); }
    clip(&safe)
}

/// The first JSON object in `text` that names the `echo` tool.
fn json_call_in_text(text: &str) -> bool {
    text.match_indices('{').any(|(start, _)| {
        serde_json::Deserializer::from_str(&text[start..])
            .into_iter::<Value>()
            .next()
            .and_then(Result::ok)
            .is_some_and(|value| {
                let name = value.get("name").or_else(|| value.get("function")).and_then(Value::as_str);
                name == Some("echo") && value.get("arguments").is_some()
            })
    })
}

/// What a streamed reply held: chunks seen, the text, and whether a native
/// `echo` tool call arrived.
struct Streamed {
    chunks: usize,
    content: String,
    native_call: bool,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
}

fn read_stream(body: &[u8]) -> Result<Streamed, StreamError> {
    let mut decoder = ChatCompletionDecoder::new();
    decoder.push(body)?;
    Ok(streamed(decoder.finish()?))
}

fn streamed(decoded: ChatCompletionStream) -> Streamed {
    let usage = decoded.usage.as_ref();
    let tokens = |names: &[&str]| names.iter().find_map(|name| usage?.get(*name)?.as_u64()).and_then(|value| i64::try_from(value).ok());
    Streamed {
        // Usage-only events are not evidence that chat choices streamed.
        chunks: decoded.choice_count,
        content: decoded.content,
        native_call: decoded.tool_calls.iter().any(|call| call.name == "echo"),
        input_tokens: tokens(&["prompt_tokens", "input_tokens"]),
        output_tokens: tokens(&["completion_tokens", "output_tokens"]),
    }
}

#[cfg(test)]
// Test fixtures deliberately assert by panicking and index their known response shape.
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
pub async fn probe(base_url: &str, api_key: Option<&str>, model_id: &str, compatibility_profile: &str, timeout: Duration) -> Probe {
    probe_with_budget(base_url, api_key, model_id, compatibility_profile, None, timeout, None).await
}

// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
pub async fn probe_with_budget(base_url: &str, api_key: Option<&str>, model_id: &str, compatibility_profile: &str, max_output_tokens: Option<u32>, timeout: Duration, budget: Option<&dyn DiagnosticRequestBudget>) -> Probe {
    let mut checks = Vec::new();
    let client = match reqwest::Client::builder().timeout(timeout).build() {
        Ok(client) => client,
        Err(error) => return Probe { ok: false, checks: vec![check("client", false, error.to_string())], usage_confirmed: false, input_tokens: None, output_tokens: None },
    };
    let base = base_url.trim_end_matches('/');
    let with_key = |request: reqwest::RequestBuilder| match api_key {
        Some(key) => request.bearer_auth(key),
        None => request,
    };

    // 1. The server lists the model.
    let listed = with_key(client.get(format!("{base}/models"))).send().await;
    match listed {
        Ok(response) if response.status().is_success() => {
            let body: Value = response.json().await.unwrap_or(Value::Null);
            let names: Vec<String> = body["data"].as_array().into_iter().chain(body["models"].as_array()).flatten().filter_map(|m| m["id"].as_str().or_else(|| m["name"].as_str()).map(str::to_owned)).collect();
            // Google AI Studio names every model `models/<id>` in its list and takes the bare id in a chat request.
            let found = names.iter().any(|n| n == model_id || n.strip_prefix("models/") == Some(model_id));
            checks.push(check("model_listed", found, if found { format!("{model_id} is listed") } else { format!("{model_id} is not among the {} models the server lists", names.len()) }));
        }
        Ok(response) => {
            checks.push(check("model_listed", false, format!("GET /models answered HTTP {}", response.status().as_u16())));
        }
        Err(error) => {
            checks.push(check("model_listed", false, format!("the server could not be reached: {}", clip(&error.to_string()))));
            checks.push(check("streaming", false, "skipped: the server could not be reached"));
            checks.push(check("tool_call", false, "skipped: the server could not be reached"));
            return Probe { ok: false, checks, usage_confirmed: false, input_tokens: None, output_tokens: None };
        }
    }

    // 2 and 3. Ask for a tool call and stream the answer.
    let system = if compatibility_profile == "ollama-json-content-v1" {
        "You call tools. To call a tool, reply with only one JSON object and nothing else, shaped like {\"name\":\"echo\",\"arguments\":{\"text\":\"ping\"}}."
    } else {
        "You call tools when asked."
    };
    let mut request = json!({
        "model": model_id,
        "stream": true,
        "temperature": 0,
        "stream_options": {"include_usage": true},
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": "Call the tool echo with the text ping."}
        ],
        "tools": [{"type": "function", "function": {"name": "echo", "description": "Returns its text argument.", "parameters": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}}}]
    });
    set_response_limit(&mut request, max_output_tokens);
    let request_key = if let Some(budget) = budget {
        let estimate = i64::try_from(serde_json::to_vec(&request).map_or(0, |body| body.len()).div_ceil(4)).unwrap_or(i64::MAX);
        match budget.reserve("model_verification", estimate.saturating_add(i64::from(max_output_tokens.unwrap_or_default()))).await {
            Ok(DiagnosticReservation::Admitted(key)) => Some(key),
            Ok(DiagnosticReservation::Denied { code, detail }) => { checks.push(check(code, false, detail)); return Probe { ok: false, checks, usage_confirmed: false, input_tokens: None, output_tokens: None }; }
            Err(error) => { checks.push(check("admission_failed", false, format!("diagnostic admission failed: {error}"))); return Probe { ok: false, checks, usage_confirmed: false, input_tokens: None, output_tokens: None }; }
        }
    } else { None };
    let mut input_tokens = None;
    let mut output_tokens = None;
    match with_key(client.post(format!("{base}/chat/completions"))).json(&request).send().await {
        Ok(response) if response.status().is_success() => {
            let streaming_header = response.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("event-stream"));
            match response.bytes().await {
                Ok(body) => {
                    let streamed = match read_stream(&body) {
                        Ok(streamed) => streamed,
                        Err(error) => {
                            checks.push(check("streaming", false, format!("the streamed response was invalid: {error}")));
                            checks.push(check("tool_call", false, "skipped: the streamed response was invalid"));
                            if let (Some(budget), Some(key)) = (budget, request_key.as_deref()) { let _ = budget.report(key, None, None).await; }
                            return Probe { ok: false, checks, usage_confirmed: false, input_tokens: None, output_tokens: None };
                        }
                    };
                    input_tokens = streamed.input_tokens;
                    output_tokens = streamed.output_tokens;
                    checks.push(check("streaming", streamed.chunks > 0, if streamed.chunks > 0 { format!("{} chunks{}", streamed.chunks, if streaming_header { "" } else { " (without an event-stream content type)" }) } else { "the reply was not a stream of chat chunks".to_owned() }));
                    let called = if compatibility_profile == "ollama-json-content-v1" { json_call_in_text(&streamed.content) || streamed.native_call } else { streamed.native_call };
                    let detail = if called { "the model called the tool".to_owned() } else { format!("the model did not call the tool; it said: {}", clip(&streamed.content)) };
                    checks.push(check("tool_call", called, detail));
                }
                Err(error) => {
                    checks.push(check("streaming", false, format!("the reply could not be read: {}", clip(&error.to_string()))));
                    checks.push(check("tool_call", false, "skipped: no reply"));
                }
            }
        }
        Ok(response) => {
            let status = response.status().as_u16();
            let text = response.text().await.unwrap_or_default();
            if let Some((code, detail)) = gateway_refusal(status, text.as_bytes()) {
                checks.push(check(code, false, detail));
                return Probe { ok: false, checks, usage_confirmed: false, input_tokens: None, output_tokens: None };
            }
            checks.push(check("streaming", false, format!("chat completions answered HTTP {status}: {}", clip(&text))));
            checks.push(check("tool_call", false, "skipped: the request was refused"));
        }
        Err(error) => {
            checks.push(check("streaming", false, format!("chat completions failed: {}", clip(&error.to_string()))));
            checks.push(check("tool_call", false, "skipped: no reply"));
        }
    }
    let usage_confirmed = input_tokens.is_some() && output_tokens.is_some();
    if let (Some(budget), Some(key)) = (budget, request_key.as_deref())
        && let Err(error) = budget.report(key, input_tokens, output_tokens).await {
            checks.push(check("usage_report", false, format!("usage report failed: {error}")));
            return Probe { ok: false, checks, usage_confirmed: false, input_tokens: None, output_tokens: None };
        }
    Probe { ok: checks.iter().all(|c| c.ok), checks, usage_confirmed, input_tokens, output_tokens }
}

/// Can this deployment write a proposal? (`agent-authored-proposal`, REQ-AAP-008.)
///
/// A model that lists, streams and calls a toy tool is not thereby a model that can write an
/// OpenSpec change. So it is given a fixed conversation, ids the platform would have issued and
/// one file it would have read, and asked for one `submit_proposal` call; what it sends is held
/// to exactly what a real submission is held to (`spec::check_proposal` and `check_sources`).
/// Nothing is written anywhere: the probe is a question to the endpoint and a check of the answer.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ProposalProbe {
    pub ok: bool,
    /// The endpoint was temporarily unable to serve a request; this is not evidence that the model is incapable.
    pub temporarily_unavailable: bool,
    /// Why it is not ok: platform problem codes, with safe diagnostics only.
    pub problems: Vec<Value>,
    /// Bounded, ephemeral model output. The admission API may return it to the
    /// caller, but the catalog persists only `problems` and never this field.
    pub diagnostic: Option<ModelDiagnostic>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ModelDiagnostic {
    pub rounds: u32,
    pub finish_reason: Option<String>,
    pub response_text: String,
    pub tool_calls: Vec<ModelToolCallDiagnostic>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provider_rounds: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ModelToolCallDiagnostic {
    pub name: String,
    pub argument_keys: Vec<String>,
    pub argument_bytes: usize,
}

const FIXTURE_IDS: [&str; 2] = ["REQ-FIX-001", "REQ-FIX-002"];
const FIXTURE_FILE: &str = "fixture/notes.md";
const FIXTURE_REQUEST: &str = "Хочу, чтобы под каждым ответом explorer'а на странице разговора было видно, какая модель его дала. Модель должна браться из самого запуска, а не подставляться вручную.";

fn fixture_prompt() -> String {
    format!(
        "Write the OpenSpec change for this request by calling submit_proposal once.\n\nmessage:1 human: {FIXTURE_REQUEST}\n\nYou have read the file {FIXTURE_FILE}: the answer page shows the sources of an answer and whether it is grounded, and nothing about the model.\n\nThe platform issued these requirement ids; use them and no others: {}. \
         Every requirement is `### Requirement: <name>`, then `<!-- id: REQ-… -->`, then a sentence with MUST, then a line `Источник: message:1, file:{FIXTURE_FILE}`, then `#### Scenario: <name>` with `- **WHEN** …` and `- **THEN** …`. \
         tasks has `## 1. <section>` and lines like `- [ ] 1.1 Показать модель под ответом (Sonnet; REQ-FIX-001; доказательство: живой прогон показывает модель; ловушка: модель подставлена вручную)`: every task names its requirement, its proof and its trap. \
         Arguments: slug, title, intent, proposal, design, tasks, specs (a list of {{capability, content}}). \
         `slug` and every `capability` are directory names: lowercase latin letters, digits and `-` only, no spaces (for example `model-display`). ",
        FIXTURE_IDS.join(", ")
    )
}

// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
fn fixture_tools() -> Vec<Value> {
    let mut tools: Vec<Value> = agentgw::AgentGateway::registered_tool_names()
        .into_iter()
        .filter(|tool| agent_controller_core::propose::tool_allowed(&format!("mcp__{}", tool.name)))
        .map(|tool| {
            let name = format!("mcp__{}", tool.name);
            agent_controller_core::propose::compact_tool(
                &name,
                tool.description.as_deref(),
                &tool.input_schema,
                &["repo_id", "session_id", "agent_run_id", "client_event_id", "repository_change_id", "agent_task_id", "system_id"],
            )
        })
        .collect();
    tools.sort_by_key(|tool| tool["function"]["name"].as_str().unwrap_or("").to_owned());
    tools
}

#[derive(Debug, Clone)]
struct ProposalToolCall { id: String, name: String, arguments: Value }

#[derive(Default)]
struct ProposalCallDiagnostics {
    finish_reason: Option<String>,
    tool_names: Vec<String>,
    argument_sizes: Vec<usize>,
    refusal: bool,
    response_text: String,
    tool_call_previews: Vec<ModelToolCallDiagnostic>,
    frames: usize,
    choices: usize,
    delta_fields: std::collections::BTreeSet<String>,
    reasoning_chars: usize,
    tool_call_fragments: usize,
    usage: Option<Value>,
}

fn streamed_turn(body: &[u8], json_mode: bool) -> Result<(Vec<ProposalToolCall>, ProposalCallDiagnostics), StreamError> {
    let mut decoder = ChatCompletionDecoder::new();
    decoder.push(body)?;
    let decoded = decoder.finish()?;
    let content = decoded.content;
    let mut diagnostics = ProposalCallDiagnostics {
        finish_reason: decoded.finish_reason,
        refusal: decoded.refusal,
        response_text: content.chars().take(4000).collect(),
        frames: decoded.frame_count,
        choices: decoded.choice_count,
        delta_fields: decoded.delta_fields,
        reasoning_chars: decoded.reasoning_chars,
        tool_call_fragments: decoded.tool_call_fragments,
        usage: decoded.usage,
        ..ProposalCallDiagnostics::default()
    };
    let mut parsed = Vec::new();
    for call in decoded.tool_calls {
        if !diagnostics.tool_names.contains(&call.name) { diagnostics.tool_names.push(call.name.clone()); }
        let argument_size = call.structured_arguments.as_ref().map_or(call.arguments_text.len(), |value| value.to_string().len());
        diagnostics.argument_sizes.push(argument_size);
        let arguments = match call.structured_arguments {
            Some(value) => value,
            None => serde_json::from_str::<Value>(&call.arguments_text).map_err(|_| StreamError::InvalidToolArguments { index: call.index })?,
        };
        if diagnostics.tool_call_previews.len() < 4 {
            let argument_keys = arguments
                .as_object()
                .into_iter()
                .flat_map(|object| object.keys())
                .take(32)
                .map(|key| key.chars().take(80).collect())
                .collect();
            diagnostics.tool_call_previews.push(ModelToolCallDiagnostic {
                name: call.name.chars().take(100).collect(),
                argument_keys,
                argument_bytes: arguments.to_string().len(),
            });
        }
        parsed.push(ProposalToolCall { id: call.id, name: call.name, arguments });
    }
    if json_mode && parsed.is_empty()
        && let Some(value) = content.match_indices('{').find_map(|(start, _)| serde_json::from_str::<Value>(&content[start..]).ok()) {
            let name = value.get("name").or_else(|| value.get("function")).and_then(Value::as_str).unwrap_or("");
            let arguments = value.get("arguments").cloned().unwrap_or(Value::Null);
            let arguments = arguments.as_str().and_then(|s| serde_json::from_str(s).ok()).unwrap_or(arguments);
            if !name.is_empty() { parsed.push(ProposalToolCall { id: "json-content-call".into(), name: name.into(), arguments }); }
        }
    Ok((parsed, diagnostics))
}

/// What a proposal the model wrote is held to: the same checks as a real submission, against the fixture.
fn hold_to_the_fixture(arguments: &Value) -> Vec<Value> {
    let text = |key: &str| arguments[key].as_str().unwrap_or("").to_owned();
    let specs: Vec<(String, String)> = arguments["specs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|file| (file["capability"].as_str().unwrap_or("").to_owned(), file["content"].as_str().unwrap_or("").to_owned()))
        .collect();
    let spec_refs: Vec<(&str, &str)> = specs.iter().map(|(capability, content)| (capability.as_str(), content.as_str())).collect();
    let (intent, proposal, design, tasks) = (text("intent"), text("proposal"), text("design"), text("tasks"));
    let files = spec::ProposalFiles { intent: &intent, proposal: &proposal, design: &design, tasks: &tasks, specs: &spec_refs, change: "" };
    let ledger = spec::SourceLedger { message_sequences: [1].into_iter().collect(), seen: [format!("file:{FIXTURE_FILE}")].into_iter().collect() };
    let mut problems = spec::check_proposal(&files, &spec::RequirementCatalog::issued_only(&|id| FIXTURE_IDS.contains(&id)));
    problems.extend(spec::check_sources(&files, &ledger));
    problems.into_iter().map(|p| json!({"code": p.code, "subject": p.subject, "detail": p.detail})).collect()
}

fn record_safe_round_diagnostic(problems: &mut [Value], rounds: u32, finish_reason: Option<&str>) {
    if let Some(problem) = problems.last_mut() {
        let detail = problem["detail"].as_str().unwrap_or("");
        let reason = finish_reason.unwrap_or("unknown");
        problem["detail"] = json!(format!("{detail}; dry-run diagnostic: rounds={rounds}, finish_reason={reason}"));
    }
}

fn fixture_tool_result(name: &str, arguments: &Value) -> Value {
    match name.strip_prefix("mcp__").unwrap_or(name) {
        "get_working_agreement" => json!({"has_agreement":true,"context":"Write repository artifacts in Russian prose. Use the repository's declared requirements and cite the supplied conversation and files."}),
        "semantic_search_files" | "semantic_search_specifications" | "semantic_search_architecture" => json!({"results":[{"path":FIXTURE_FILE,"snippet":"The answer page shows sources and whether the answer is grounded; it does not display which model produced the answer."}]}),
        "get_file_content" => json!({"path":FIXTURE_FILE,"content":"The answer page shows the sources of an answer and whether it is grounded, and nothing about the model."}),
        "get_requirement" => json!({"error":"The fixed admission fixture contains no existing requirement with that key."}),
        "find_code_references" => json!({"results":[]}),
        "allocate_requirement_ids" => {
            let all_ids = FIXTURE_IDS.map(str::to_owned);
            let ids: Vec<_> = all_ids.into_iter().take(arguments["count"].as_u64().unwrap_or(2).clamp(1,2) as usize).collect();
            json!({"ids":ids})
        }
        _ => json!({"error":"This tool is not available in the safe admission fixture."}),
    }
}

/// The result of asking a model for the fixture proposal several times.
#[derive(Debug)]
pub struct RepeatedProposalProbe {
    /// Every one of the `required` checks was a valid proposal.
    pub ok: bool,
    pub required: u32,
    pub passed: u32,
    pub temporarily_unavailable: bool,
    /// The problems of the first check that failed; empty when all passed.
    pub problems: Vec<Value>,
    pub diagnostic: Option<ModelDiagnostic>,
}

/// One valid proposal proves little about a small model: it may write one every second time. The
/// model is asked `required` times and is admitted only when every answer was valid. It stops at
/// the first failure, so a slow model that cannot do it is not asked again for nothing.
#[cfg(test)]
// Test fixtures deliberately assert by panicking and index their known response shape.
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
pub async fn probe_proposal_repeated(base_url: &str, api_key: Option<&str>, model_id: &str, compatibility_profile: &str, notes: Option<&str>, required: u32, timeout: Duration) -> RepeatedProposalProbe {
    probe_proposal_repeated_with_budget(base_url, api_key, model_id, compatibility_profile, notes, required, None, timeout, None).await
}

// Existing transaction composition keeps scope, version and actor parameters explicit.
#[allow(clippy::too_many_arguments)]
pub async fn probe_proposal_repeated_with_budget(base_url: &str, api_key: Option<&str>, model_id: &str, compatibility_profile: &str, notes: Option<&str>, required: u32, max_output_tokens: Option<u32>, timeout: Duration, budget: Option<&dyn DiagnosticRequestBudget>) -> RepeatedProposalProbe {
    let required = required.max(1);
    let mut passed = 0;
    for _ in 0..required {
        let attempt = probe_proposal_with_budget(base_url, api_key, model_id, compatibility_profile, notes, max_output_tokens, timeout, budget).await;
        if !attempt.ok {
            return RepeatedProposalProbe { ok: false, required, passed, temporarily_unavailable: attempt.temporarily_unavailable, problems: attempt.problems, diagnostic: attempt.diagnostic };
        }
        passed += 1;
    }
    RepeatedProposalProbe { ok: true, required, passed, temporarily_unavailable: false, problems: Vec::new(), diagnostic: None }
}

/// `notes` are the administrator's notes for this deployment (`skills.notes`), given to the model
/// exactly as the propose worker gives them: how a model is coaxed is a setting, not a build.
#[cfg(test)]
// Test fixtures deliberately assert by panicking and index their known response shape.
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
pub async fn probe_proposal(base_url: &str, api_key: Option<&str>, model_id: &str, compatibility_profile: &str, notes: Option<&str>, timeout: Duration) -> ProposalProbe {
    probe_proposal_with_budget(base_url, api_key, model_id, compatibility_profile, notes, None, timeout, None).await
}

// Existing transaction composition keeps scope, version and actor parameters explicit.
#[allow(clippy::too_many_arguments)]
// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
pub async fn probe_proposal_with_budget(base_url: &str, api_key: Option<&str>, model_id: &str, compatibility_profile: &str, notes: Option<&str>, max_output_tokens: Option<u32>, timeout: Duration, budget: Option<&dyn DiagnosticRequestBudget>) -> ProposalProbe {
    let not_admitted = |code: &str, detail: String| ProposalProbe { ok: false, temporarily_unavailable: false, problems: vec![json!({"code": code, "subject": "", "detail": detail})], diagnostic: None };
    let client = match reqwest::Client::builder().timeout(timeout).build() {
        Ok(client) => client,
        Err(error) => return not_admitted("endpoint_unreachable", clip(&error.to_string())),
    };
    let json_mode = compatibility_profile == "ollama-json-content-v1";
    let tools = fixture_tools();
    let offered: Vec<String> = tools.iter().filter_map(|tool| tool["function"]["name"].as_str().map(str::to_owned)).collect();
    let tool_specs: std::collections::BTreeMap<String, agent_controller_core::propose::ToolSpec> = tools.iter()
        .filter_map(|tool| Some((tool["function"]["name"].as_str()?.to_owned(), agent_controller_core::propose::ToolSpec::from_compact_tool(tool))))
        .collect();
    let mut propose_loop = agent_controller_core::propose::ProposeLoop::new(
        agent_controller_core::propose::system_prompt(notes, json_mode), fixture_prompt());
    let mut last_diagnostics = ProposalCallDiagnostics::default();
    let mut transcript_text = String::new();
    let mut transcript_calls = Vec::new();
    let mut provider_rounds = Vec::new();
    let mut last_proposal_problems = Vec::new();
    while let Some(round) = propose_loop.begin_turn() {
        let mut request = json!({"model":model_id,"stream":true,"stream_options":{"include_usage":true},"temperature":0,"messages":propose_loop.messages(),"tools":tools});
        set_response_limit(&mut request, max_output_tokens);
        if let Some(tool_choice) = agent_controller_core::propose::tool_choice(json_mode) { request["tool_choice"] = tool_choice; }
        let mut received = None;
        let mut successful_request_key = None;
        for attempt in 0..3 {
            let request_key = if let Some(budget) = budget {
                let estimate = i64::try_from(serde_json::to_vec(&request).map_or(0, |body| body.len()).div_ceil(4)).unwrap_or(i64::MAX);
                match budget.reserve("propose_verification", estimate.saturating_add(i64::from(max_output_tokens.unwrap_or_default()))).await {
                    Ok(DiagnosticReservation::Admitted(key)) => Some(key),
                    Ok(DiagnosticReservation::Denied { code, detail }) => return not_admitted(code, detail),
                    Err(error) => return not_admitted("admission_failed", format!("diagnostic admission failed: {error}")),
                }
            } else { None };
            let mut builder = client.post(format!("{}/chat/completions", base_url.trim_end_matches('/'))).json(&request);
            if let Some(key) = api_key { builder = builder.bearer_auth(key); }
            let current = match builder.send().await {
                Ok(response) => response,
                Err(error) => {
                    if let (Some(budget), Some(key)) = (budget, request_key.as_deref()) { let _ = budget.report(key, None, None).await; }
                    return not_admitted("endpoint_unreachable", format!("the endpoint could not be reached: {}", clip(&error.to_string())));
                }
            };
            if current.status().is_success() { received = Some(current); successful_request_key = request_key; break; }
            if let (Some(budget), Some(key)) = (budget, request_key.as_deref())
                && let Err(error) = budget.report(key, None, None).await { return not_admitted("usage_report", format!("could not record diagnostic usage: {error}")); }
            let status = current.status();
            let generation_id = current.headers().get("x-generation-id").and_then(|value| value.to_str().ok()).map(|value| value.chars().take(160).collect::<String>());
            let retry_after = current.headers().get(reqwest::header::RETRY_AFTER).and_then(|value| value.to_str().ok()).and_then(|value| value.parse::<u64>().ok());
            let error_body = current.bytes().await.unwrap_or_default();
            if let Some((code, detail)) = gateway_refusal(status.as_u16(), &error_body) { return not_admitted(code, detail); }
            let error_detail = safe_provider_error(&error_body, api_key);
            provider_rounds.push(json!({"round":round,"attempt":attempt + 1,"http_status":status.as_u16(),"generation_id":generation_id,"provider_error":error_detail}));
            if !matches!(status.as_u16(), 408 | 429 | 502 | 503 | 504) {
                let mut failure = not_admitted("endpoint_refused", format!("POST /chat/completions answered HTTP {}: {error_detail}", status.as_u16()));
                failure.diagnostic = Some(ModelDiagnostic { rounds:propose_loop.rounds() as u32, finish_reason:None, response_text:String::new(), tool_calls:Vec::new(), provider_rounds });
                return failure;
            }
            if attempt == 2 {
                let detail = format!("provider temporarily unavailable (HTTP {} after 3 attempts): {error_detail}", status.as_u16());
                return ProposalProbe { ok:false, temporarily_unavailable:true, problems:vec![json!({"code":"temporarily_unavailable","subject":"","detail":detail})], diagnostic:Some(ModelDiagnostic { rounds:propose_loop.rounds() as u32, finish_reason:None, response_text:String::new(), tool_calls:Vec::new(), provider_rounds }) };
            }
            tokio::time::sleep(Duration::from_secs(retry_after.unwrap_or((attempt as u64).div_ceil(2)).min(2))).await;
        }
        let Some(response) = received else { return not_admitted("endpoint_refused", "provider request did not return a response".into()); };
        let generation_id = response.headers().get("x-generation-id").and_then(|value| value.to_str().ok()).map(|value| value.chars().take(160).collect::<String>());
        let provider_status = response.status().as_u16();
        let body = match response.bytes().await {
            Ok(body) => body,
            Err(error) => {
                if let (Some(budget), Some(key)) = (budget, successful_request_key.as_deref()) { let _ = budget.report(key, None, None).await; }
                return not_admitted("endpoint_unreachable", format!("provider stream could not be read: {}", clip(&error.to_string())));
            }
        };
        let (mut calls, diagnostics) = match streamed_turn(&body, json_mode) {
            Ok(result) => result,
            Err(error) => {
                if let (Some(budget), Some(key)) = (budget, successful_request_key.as_deref()) { let _ = budget.report(key, None, None).await; }
                let mut error_text = error.to_string();
                if let Some(key) = api_key.filter(|key| !key.is_empty()) { error_text = error_text.replace(key, "[redacted]"); }
                provider_rounds.push(json!({"round":round,"http_status":provider_status,"generation_id":generation_id,"stream_error":error_text}));
                let diagnostic = Some(ModelDiagnostic { rounds:propose_loop.rounds() as u32, finish_reason:matches!(error, StreamError::TruncatedToolArguments { .. }).then(|| "length".to_owned()), response_text:transcript_text, tool_calls:transcript_calls, provider_rounds });
                let (code, detail, temporarily_unavailable) = match error {
                    StreamError::ProviderError { code:Some(ref code) } if matches!(code.as_str(), "408" | "429" | "502" | "503" | "504") => ("temporarily_unavailable", "provider emitted a transient in-stream error".to_owned(), true),
                    StreamError::ProviderError { code:Some(ref code) } if code == "402" => ("endpoint_refused", "provider emitted an in-stream payment/credit error (HTTP 402)".to_owned(), false),
                    StreamError::TruncatedToolArguments { .. } => ("response_truncated", format!("the provider stopped the response at its output limit (finish_reason=length) before the tool call was complete; raise the deployment's maximum response tokens: {error_text}"), false),
                    _ => ("invalid_model_stream", format!("provider returned an invalid chat stream: {error_text}"), false),
                };
                return ProposalProbe { ok:false, temporarily_unavailable, problems:vec![json!({"code":code,"subject":"","detail":detail})], diagnostic };
            }
        };
        if let (Some(budget), Some(key)) = (budget, successful_request_key.as_deref()) {
            let input = diagnostic_usage_token(&diagnostics.usage, &["prompt_tokens", "input_tokens"]);
            let output = diagnostic_usage_token(&diagnostics.usage, &["completion_tokens", "output_tokens"]);
            if let Err(error) = budget.report(key, input, output).await { return not_admitted("usage_report", format!("could not record diagnostic usage: {error}")); }
        }
        provider_rounds.push(json!({"round":round,"http_status":provider_status,"generation_id":generation_id,"finish_reason":diagnostics.finish_reason,"usage":diagnostics.usage,"stream":{"frames":diagnostics.frames,"choices":diagnostics.choices,"delta_fields":diagnostics.delta_fields,"reasoning_chars":diagnostics.reasoning_chars,"tool_call_fragments":diagnostics.tool_call_fragments}}));
        if transcript_text.len() < 8000 {
            let heading = format!("Round {round} (finish_reason: {}):\n", diagnostics.finish_reason.as_deref().unwrap_or("unknown"));
            transcript_text.push_str(&heading.chars().take(8000 - transcript_text.len()).collect::<String>());
            if transcript_text.len() < 8000 {
                transcript_text.push_str(&diagnostics.response_text.chars().take(8000 - transcript_text.len()).collect::<String>());
                if transcript_text.len() < 8000 { transcript_text.push('\n'); }
            }
        }
        for preview in &diagnostics.tool_call_previews {
            if transcript_calls.len() >= 10 { break; }
            transcript_calls.push(preview.clone());
        }
        last_diagnostics = diagnostics;
        if calls.is_empty() {
            if !propose_loop.nudge_after_text(&last_diagnostics.response_text) { break; }
            continue;
        }
        let assistant_calls: Vec<Value> = calls.iter().map(|call| json!({"id":call.id,"type":"function","function":{"name":call.name,"arguments":call.arguments.to_string()}})).collect();
        propose_loop.append_assistant_calls((!last_diagnostics.response_text.is_empty()).then_some(last_diagnostics.response_text.as_str()), assistant_calls);
        for call in calls.drain(..) {
            let Some(name) = agent_controller_core::propose::canonical_tool_name(&call.name, &offered).map(str::to_owned) else {
                let err = format!("tool {} is not in the offered propose tool set", call.name);
                propose_loop.append_tool_result(&call.id, &call.name, json!({"error":err}).to_string());
                continue;
            };
            let Some(tool_spec) = tool_specs.get(&name) else {
                propose_loop.append_tool_result(&call.id, &name, json!({"error":"offered tool has no argument specification"}).to_string());
                continue;
            };
            let arguments = match agent_controller_core::propose::prepare_tool_arguments(tool_spec, &call.arguments) {
                Ok(arguments) => arguments,
                Err(error) => {
                    propose_loop.append_tool_result(&call.id, &name, json!({"error":error}).to_string());
                    continue;
                }
            };
            if name == "mcp__submit_proposal" {
                let problems = hold_to_the_fixture(&arguments);
                if problems.is_empty() { return ProposalProbe { ok:true, temporarily_unavailable:false, problems:vec![], diagnostic:None }; }
                last_proposal_problems = problems.clone();
                let feedback = json!({"outcome":"repair","problems":problems});
                propose_loop.append_tool_result(&call.id, &name, feedback.to_string());
            } else if name == "mcp__request_proposal_input" {
                return not_admitted("proposal_input_requested", "the model requested more conversation input instead of writing a proposal".into());
            } else {
                let output = fixture_tool_result(&name, &arguments);
                propose_loop.append_tool_result(&call.id, &name, output.to_string());
            }
        }
    }
    if !last_proposal_problems.is_empty() {
        record_safe_round_diagnostic(&mut last_proposal_problems, propose_loop.rounds() as u32, last_diagnostics.finish_reason.as_deref());
        return ProposalProbe { ok:false, temporarily_unavailable:false, problems:last_proposal_problems, diagnostic:Some(ModelDiagnostic { rounds:propose_loop.rounds() as u32, finish_reason:last_diagnostics.finish_reason, response_text:transcript_text, tool_calls:transcript_calls, provider_rounds }) };
    }
    let diagnostic = Some(ModelDiagnostic { rounds:propose_loop.rounds() as u32, finish_reason:last_diagnostics.finish_reason.clone(), response_text:transcript_text, tool_calls:transcript_calls, provider_rounds });
    let detail = json!({"rounds":propose_loop.rounds(),"finish_reason":last_diagnostics.finish_reason,"tool_names":last_diagnostics.tool_names,"argument_sizes":last_diagnostics.argument_sizes,"refusal":last_diagnostics.refusal,"stream":{"frames":last_diagnostics.frames,"choices":last_diagnostics.choices,"delta_fields":last_diagnostics.delta_fields,"reasoning_chars":last_diagnostics.reasoning_chars,"tool_call_fragments":last_diagnostics.tool_call_fragments}}).to_string();
    let mut result = not_admitted("no_submit_call", format!("the model did not submit a valid proposal within the shared propose harness; safe response metadata: {detail}"));
    result.diagnostic = diagnostic;
    result
}

// ---- coding admission (agent-coding-iteration REQ-ACI-024) ----------------

/// The result of asking a model to make one `workspace__edit_file` call
/// against a fixture file. Nothing is written anywhere: the same
/// question-and-check shape as [`ProposalProbe`], for the `coding` role.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CodingProbe {
    pub ok: bool,
    pub temporarily_unavailable: bool,
    pub problems: Vec<Value>,
    pub diagnostic: Option<ModelDiagnostic>,
}

const CODING_FIXTURE_PATH: &str = "fixture/greeting.rs";
const CODING_FIXTURE_CONTENT: &str = "fn greet() -> &'static str {\n    \"hello\"\n}\n";

fn coding_fixture_prompt() -> String {
    format!(
        "The file {CODING_FIXTURE_PATH} contains exactly:\n\n{CODING_FIXTURE_CONTENT}\n\nChange the greeted word from \"hello\" to \"hi\" by calling workspace__edit_file exactly once. \
         old_string must be an exact substring of the file above, occurring exactly once, that changes when the word changes; new_string is what replaces it. \
         Do not reproduce the whole file: name only the substring you are changing."
    )
}

fn coding_fixture_tools() -> Vec<Value> {
    vec![json!({
        "type": "function",
        "function": {
            "name": "workspace__edit_file",
            "description": "Change one exact, unique occurrence of old_string to new_string in a file inside the ephemeral checkout, without reproducing the rest of the file. Fails if old_string occurs zero or more than one time.",
            "parameters": {
                "type": "object",
                "required": ["path", "old_string", "new_string"],
                "properties": {
                    "path": {"type": "string"},
                    "old_string": {"type": "string"},
                    "new_string": {"type": "string"}
                }
            }
        }
    })]
}

/// What an edit the model made is held to: the same unambiguity contract the
/// real `workspace__edit_file` tool enforces (`apps/agent-controller::worker`,
/// REQ-ACI-012), against the fixture file above, not a live checkout.
fn hold_to_the_coding_fixture(arguments: &Value) -> Vec<Value> {
    let mut problems = Vec::new();
    let path = arguments["path"].as_str().unwrap_or("");
    let old_string = arguments["old_string"].as_str().unwrap_or("");
    let new_string = arguments["new_string"].as_str().unwrap_or("");
    if path != CODING_FIXTURE_PATH {
        problems.push(json!({"code":"wrong_path","subject":"path","detail":format!("edited {path:?}, the fixture file is {CODING_FIXTURE_PATH:?}")}));
    }
    if old_string.is_empty() {
        problems.push(json!({"code":"empty_old_string","subject":"old_string","detail":"old_string must not be empty"}));
    } else {
        let occurrences = CODING_FIXTURE_CONTENT.matches(old_string).count();
        if occurrences != 1 {
            problems.push(json!({"code":"ambiguous_old_string","subject":"old_string","detail":format!("old_string occurs {occurrences} time(s) in the fixture file; it must occur exactly once")}));
        }
    }
    if new_string.is_empty() || new_string == old_string {
        problems.push(json!({"code":"no_real_change","subject":"new_string","detail":"new_string must differ from old_string and must not be empty"}));
    }
    problems
}

/// One question to the endpoint: can this model make a single, correctly-scoped
/// `workspace__edit_file` call? A server that only answers `GET /models` is not
/// a model that can drive the coding loop -- the same trap `probe` (task 5.1)
/// already names for the general case, here held to the coding tool's own
/// unambiguity contract rather than a generic tool call.
#[cfg(test)]
// Test fixtures deliberately assert by panicking and index their known response shape.
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
pub async fn probe_coding(base_url: &str, api_key: Option<&str>, model_id: &str, compatibility_profile: &str, timeout: Duration) -> CodingProbe {
    probe_coding_with_budget(base_url, api_key, model_id, compatibility_profile, None, timeout, None).await
}

// JSON Value reads return Null for absent keys; writes use constructed or validated objects.
#[allow(clippy::indexing_slicing)]
pub async fn probe_coding_with_budget(base_url: &str, api_key: Option<&str>, model_id: &str, compatibility_profile: &str, max_output_tokens: Option<u32>, timeout: Duration, budget: Option<&dyn DiagnosticRequestBudget>) -> CodingProbe {
    let not_admitted = |code: &str, detail: String| CodingProbe { ok: false, temporarily_unavailable: false, problems: vec![json!({"code": code, "subject": "", "detail": detail})], diagnostic: None };
    let client = match reqwest::Client::builder().timeout(timeout).build() {
        Ok(client) => client,
        Err(error) => return not_admitted("endpoint_unreachable", clip(&error.to_string())),
    };
    let json_mode = compatibility_profile == "ollama-json-content-v1";
    let tools = coding_fixture_tools();
    let messages = json!([{"role":"user","content":coding_fixture_prompt()}]);
    let mut request = json!({"model":model_id,"stream":true,"stream_options":{"include_usage":true},"temperature":0,"messages":messages,"tools":tools});
    set_response_limit(&mut request, max_output_tokens);
    if let Some(tool_choice) = agent_controller_core::propose::tool_choice(json_mode) { request["tool_choice"] = tool_choice; }
    let mut provider_rounds = Vec::new();
    let mut received = None;
    let mut successful_request_key = None;
    for attempt in 0..3 {
        let request_key = if let Some(budget) = budget {
            let estimate = i64::try_from(serde_json::to_vec(&request).map_or(0, |body| body.len()).div_ceil(4)).unwrap_or(i64::MAX);
            match budget.reserve("coding_verification", estimate.saturating_add(i64::from(max_output_tokens.unwrap_or_default()))).await {
                Ok(DiagnosticReservation::Admitted(key)) => Some(key),
                Ok(DiagnosticReservation::Denied { code, detail }) => return not_admitted(code, detail),
                Err(error) => return not_admitted("admission_failed", format!("diagnostic admission failed: {error}")),
            }
        } else { None };
        let mut builder = client.post(format!("{}/chat/completions", base_url.trim_end_matches('/'))).json(&request);
        if let Some(key) = api_key { builder = builder.bearer_auth(key); }
        let current = match builder.send().await {
            Ok(response) => response,
            Err(error) => {
                if let (Some(budget), Some(key)) = (budget, request_key.as_deref()) { let _ = budget.report(key, None, None).await; }
                return not_admitted("endpoint_unreachable", format!("the endpoint could not be reached: {}", clip(&error.to_string())));
            }
        };
        if current.status().is_success() { received = Some(current); successful_request_key = request_key; break; }
        if let (Some(budget), Some(key)) = (budget, request_key.as_deref())
            && let Err(error) = budget.report(key, None, None).await { return not_admitted("usage_report", format!("could not record diagnostic usage: {error}")); }
        let status = current.status();
        let error_body = current.bytes().await.unwrap_or_default();
        if let Some((code, detail)) = gateway_refusal(status.as_u16(), &error_body) { return not_admitted(code, detail); }
        let error_detail = safe_provider_error(&error_body, api_key);
        provider_rounds.push(json!({"attempt":attempt + 1,"http_status":status.as_u16(),"provider_error":error_detail}));
        if !matches!(status.as_u16(), 408 | 429 | 502 | 503 | 504) {
            let mut failure = not_admitted("endpoint_refused", format!("POST /chat/completions answered HTTP {}: {error_detail}", status.as_u16()));
            failure.diagnostic = Some(ModelDiagnostic { rounds: 1, finish_reason: None, response_text: String::new(), tool_calls: Vec::new(), provider_rounds });
            return failure;
        }
        if attempt == 2 {
            let detail = format!("provider temporarily unavailable (HTTP {} after 3 attempts): {error_detail}", status.as_u16());
            return CodingProbe { ok: false, temporarily_unavailable: true, problems: vec![json!({"code":"temporarily_unavailable","subject":"","detail":detail})], diagnostic: Some(ModelDiagnostic { rounds: 1, finish_reason: None, response_text: String::new(), tool_calls: Vec::new(), provider_rounds }) };
        }
        tokio::time::sleep(Duration::from_secs((attempt as u64).div_ceil(2)).min(Duration::from_secs(2))).await;
    }
    let Some(response) = received else { return not_admitted("endpoint_refused", "provider request did not return a response".into()); };
    let provider_status = response.status().as_u16();
    let body = match response.bytes().await {
        Ok(body) => body,
        Err(error) => {
            if let (Some(budget), Some(key)) = (budget, successful_request_key.as_deref()) { let _ = budget.report(key, None, None).await; }
            return not_admitted("endpoint_unreachable", format!("provider stream could not be read: {}", clip(&error.to_string())));
        }
    };
    let (calls, diagnostics) = match streamed_turn(&body, json_mode) {
        Ok(result) => result,
        Err(error) => {
            if let (Some(budget), Some(key)) = (budget, successful_request_key.as_deref()) { let _ = budget.report(key, None, None).await; }
            let mut error_text = error.to_string();
            if let Some(key) = api_key.filter(|key| !key.is_empty()) { error_text = error_text.replace(key, "[redacted]"); }
            provider_rounds.push(json!({"http_status":provider_status,"stream_error":error_text}));
            let truncated = matches!(error, StreamError::TruncatedToolArguments { .. });
            let diagnostic = Some(ModelDiagnostic { rounds: 1, finish_reason: truncated.then(|| "length".to_owned()), response_text: String::new(), tool_calls: Vec::new(), provider_rounds });
            let (code, detail) = if truncated {
                ("response_truncated", format!("the provider stopped the response at its output limit (finish_reason=length) before the tool call was complete; raise the deployment's maximum response tokens: {error_text}"))
            } else {
                ("invalid_model_stream", format!("provider returned an invalid chat stream: {error_text}"))
            };
            return CodingProbe { ok: false, temporarily_unavailable: false, problems: vec![json!({"code":code,"subject":"","detail":detail})], diagnostic };
        }
    };
    if let (Some(budget), Some(key)) = (budget, successful_request_key.as_deref()) {
        let input = diagnostic_usage_token(&diagnostics.usage, &["prompt_tokens", "input_tokens"]);
        let output = diagnostic_usage_token(&diagnostics.usage, &["completion_tokens", "output_tokens"]);
        if let Err(error) = budget.report(key, input, output).await { return not_admitted("usage_report", format!("could not record diagnostic usage: {error}")); }
    }
    let tool_call_previews: Vec<ModelToolCallDiagnostic> = diagnostics.tool_call_previews.clone();
    let response_text = diagnostics.response_text.clone();
    let finish_reason = diagnostics.finish_reason.clone();
    let diagnostic = Some(ModelDiagnostic { rounds: 1, finish_reason: finish_reason.clone(), response_text: response_text.clone(), tool_calls: tool_call_previews, provider_rounds });
    let Some(call) = calls.into_iter().find(|call| call.name.trim_start_matches("mcp__") == "workspace__edit_file") else {
        let mut result = not_admitted("no_edit_call", format!("the model did not call workspace__edit_file; finish_reason={}, response: {}", finish_reason.as_deref().unwrap_or("unknown"), clip(&response_text)));
        result.diagnostic = diagnostic;
        return result;
    };
    let problems = hold_to_the_coding_fixture(&call.arguments);
    if problems.is_empty() {
        return CodingProbe { ok: true, temporarily_unavailable: false, problems: Vec::new(), diagnostic };
    }
    CodingProbe { ok: false, temporarily_unavailable: false, problems, diagnostic }
}

/// The result of asking a model for the fixture edit several times. Mirrors
/// [`probe_proposal_repeated`]: one valid edit proves little, so the model is
/// asked `required` times and admitted only when every answer was valid.
#[derive(Debug)]
pub struct RepeatedCodingProbe {
    pub ok: bool,
    pub required: u32,
    pub passed: u32,
    pub temporarily_unavailable: bool,
    pub problems: Vec<Value>,
    pub diagnostic: Option<ModelDiagnostic>,
}

#[cfg(test)]
// Test fixtures deliberately assert by panicking and index their known response shape.
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
pub async fn probe_coding_repeated(base_url: &str, api_key: Option<&str>, model_id: &str, compatibility_profile: &str, required: u32, timeout: Duration) -> RepeatedCodingProbe {
    probe_coding_repeated_with_budget(base_url, api_key, model_id, compatibility_profile, required, None, timeout, None).await
}

// Existing transaction composition keeps scope, version and actor parameters explicit.
#[allow(clippy::too_many_arguments)]
pub async fn probe_coding_repeated_with_budget(base_url: &str, api_key: Option<&str>, model_id: &str, compatibility_profile: &str, required: u32, max_output_tokens: Option<u32>, timeout: Duration, budget: Option<&dyn DiagnosticRequestBudget>) -> RepeatedCodingProbe {
    let required = required.max(1);
    let mut passed = 0;
    for _ in 0..required {
        let attempt = probe_coding_with_budget(base_url, api_key, model_id, compatibility_profile, max_output_tokens, timeout, budget).await;
        if !attempt.ok {
            return RepeatedCodingProbe { ok: false, required, passed, temporarily_unavailable: attempt.temporarily_unavailable, problems: attempt.problems, diagnostic: attempt.diagnostic };
        }
        passed += 1;
    }
    RepeatedCodingProbe { ok: true, required, passed, temporarily_unavailable: false, problems: Vec::new(), diagnostic: None }
}

#[cfg(test)]
// Test fixtures deliberately assert by panicking and index their known response shape.
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
pub(crate) mod tests {
    type DiagnosticUsageReport = (String, Option<i64>, Option<i64>);
    use super::*;
    use axum::{extract::State, http::StatusCode, response::IntoResponse, routing::{get, post}, Router};
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    struct Behaviour {
        models: Value,
        /// The body of the streamed reply, `None` for a plain JSON (non-streaming) reply.
        sse: Option<String>,
        chat_status: u16,
        seen_auth: Arc<Mutex<Vec<String>>>,
        /// The bodies the chat endpoint received.
        seen_bodies: Arc<Mutex<Vec<Value>>>,
    }

    fn chunk(delta: Value) -> String {
        format!("data: {}\n\n", json!({"choices": [{"delta": delta}]}))
    }

    fn sse(chunks: &[Value]) -> String {
        let mut body: String = chunks.iter().map(|d| chunk(d.clone())).collect();
        body.push_str("data: [DONE]\n\n");
        body
    }

    async fn serve(behaviour: Behaviour) -> String {
        async fn models(State(b): State<Behaviour>, headers: axum::http::HeaderMap) -> impl IntoResponse {
            b.seen_auth.lock().unwrap().push(headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("").to_owned());
            axum::Json(b.models.clone())
        }
        async fn chat(State(b): State<Behaviour>, axum::Json(body): axum::Json<Value>) -> impl IntoResponse {
            b.seen_bodies.lock().unwrap().push(body);
            if b.chat_status != 200 {
                return (StatusCode::from_u16(b.chat_status).unwrap(), "no thanks").into_response();
            }
            match &b.sse {
                Some(body) => ([("content-type", "text/event-stream")], body.clone()).into_response(),
                None => axum::Json(json!({"choices": [{"message": {"content": "ping"}}]})).into_response(),
            }
        }
        let app = Router::new().route("/v1/models", get(models)).route("/v1/chat/completions", post(chat)).with_state(behaviour);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://127.0.0.1:{port}/v1")
    }

    fn behaviour(models: &[&str], sse_body: Option<String>) -> Behaviour {
        Behaviour { models: json!({"data": models.iter().map(|m| json!({"id": m})).collect::<Vec<_>>()}), sse: sse_body, chat_status: 200, seen_auth: Arc::new(Mutex::new(Vec::new())), seen_bodies: Arc::new(Mutex::new(Vec::new())) }
    }

    fn failed(probe: &Probe, name: &str) -> bool {
        probe.checks.iter().any(|c| c.name == name && !c.ok)
    }

    const T: Duration = Duration::from_secs(5);

    #[derive(Default)]
    struct RecordingBudget {
        reserved: Mutex<Vec<i64>>,
        reports: Mutex<Vec<DiagnosticUsageReport>>,
        next_key: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl DiagnosticRequestBudget for RecordingBudget {
        async fn reserve(&self, _origin: &str, reserved_tokens: i64) -> Result<DiagnosticReservation, String> {
            let index = self.next_key.load(std::sync::atomic::Ordering::SeqCst);
            if self.reports.lock().unwrap().len() != index { return Err("previous diagnostic usage was not reported before the next POST".into()); }
            self.reserved.lock().unwrap().push(reserved_tokens);
            let index = self.next_key.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(DiagnosticReservation::Admitted(format!("diagnostic-test-key-{index}")))
        }
        async fn report(&self, key: &str, input_tokens: Option<i64>, output_tokens: Option<i64>) -> Result<(), String> {
            self.reports.lock().unwrap().push((key.to_owned(), input_tokens, output_tokens));
            Ok(())
        }
    }

    #[tokio::test]
    async fn verification_reserves_cap_and_records_complete_or_partial_stream_usage() {
        let call = json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call-echo","function":{"name":"echo","arguments":json!({"text":"ping"}).to_string()}}]}}]});
        let usage = json!({"choices":[],"usage":{"prompt_tokens":13,"completion_tokens":0}});
        let body = format!("data: {call}\n\ndata: {usage}\n\ndata: [DONE]\n\n");
        let behaviour = behaviour(&["m"], Some(body));
        let seen_bodies = behaviour.seen_bodies.clone();
        let url = serve(behaviour).await;
        let budget = RecordingBudget::default();
        let result = probe_with_budget(&url, None, "m", "openai-chat-completions-v1", Some(77), T, Some(&budget)).await;
        assert!(result.ok, "{result:?}");
        assert!(result.usage_confirmed);
        assert_eq!((result.input_tokens, result.output_tokens), (Some(13), Some(0)));
        assert_eq!(budget.reports.lock().unwrap().as_slice(), &[("diagnostic-test-key-0".into(), Some(13), Some(0))]);
        assert_eq!(budget.reserved.lock().unwrap().len(), 1);
        let sent = &seen_bodies.lock().unwrap()[0];
        assert_eq!(sent["max_tokens"], 77);
        assert_eq!(sent["stream_options"]["include_usage"], true);
    }

    #[tokio::test]
    async fn proposal_admission_reserves_each_post_and_reports_each_usage_before_continuing() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
        let app = {
            let (calls, bodies) = (calls.clone(), bodies.clone());
            Router::new().route("/v1/chat/completions", post(move |axum::Json(body): axum::Json<Value>| {
                let (calls, bodies) = (calls.clone(), bodies.clone());
                async move {
                    bodies.lock().unwrap().push(body);
                    let reply = if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                        sse(&[json!({"content":"I will draft this change."})])
                    } else { native_call(&valid_arguments()) };
                    let usage = format!("data: {}\n\n", json!({"choices":[],"usage":{"prompt_tokens":2,"completion_tokens":3}}));
                    let body = reply.replace("data: [DONE]\n\n", &format!("{usage}data: [DONE]\n\n"));
                    ([("content-type", "text/event-stream")], body)
                }
            }))
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://127.0.0.1:{}/v1", listener.local_addr().unwrap().port());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let budget = RecordingBudget::default();
        let result = probe_proposal_with_budget(&url, None, "m", "openai-chat-completions-v1", None, Some(41), T, Some(&budget)).await;
        assert!(result.ok, "{result:?}");
        assert_eq!(calls.load(Ordering::SeqCst), 2, "the second POST only follows the first usage report");
        assert_eq!(budget.reserved.lock().unwrap().len(), 2);
        assert_eq!(budget.reports.lock().unwrap().as_slice(), &[
            ("diagnostic-test-key-0".into(), Some(2), Some(3)),
            ("diagnostic-test-key-1".into(), Some(2), Some(3)),
        ]);
        assert!(bodies.lock().unwrap().iter().all(|body| body["max_tokens"] == 41));
    }

    #[test]
    fn provider_error_diagnostic_is_bounded_and_redacts_the_configured_key() {
        let detail = safe_provider_error(
            br#"{"error":{"code":402,"message":"credit unavailable for sk-secret"}}"#,
            Some("sk-secret"),
        );
        assert_eq!(detail, "code=402: credit unavailable for [redacted]");
    }

    #[tokio::test]
    async fn a_model_that_calls_the_tool_natively_passes_in_native_mode() {
        let native = sse(&[json!({"tool_calls": [{"index": 0, "id":"call-echo", "function": {"name": "echo", "arguments": "{\"text\":\"ping\"}"}}]})]);
        let url = serve(behaviour(&["m"], Some(native))).await;
        let result = probe(&url, None, "m", "openai-chat-completions-v1", T).await;
        assert!(result.ok, "{result:?}");
        assert_eq!(result.checks.iter().map(|c| c.name).collect::<Vec<_>>(), vec!["model_listed", "streaming", "tool_call"]);
    }

    #[tokio::test]
    async fn a_model_that_writes_the_call_as_json_passes_in_json_mode_and_not_in_native_mode() {
        let text = sse(&[json!({"content": "{\"name\":\"echo\","}), json!({"content": "\"arguments\":{\"text\":\"ping\"}}"})]);
        let url = serve(behaviour(&["m"], Some(text))).await;
        assert!(probe(&url, None, "m", "ollama-json-content-v1", T).await.ok);
        let native = probe(&url, None, "m", "openai-chat-completions-v1", T).await;
        assert!(!native.ok && failed(&native, "tool_call"), "a JSON call in the text is not a native tool call: {native:?}");
    }

    /// Google AI Studio lists `models/gemini-...` and takes `gemini-...` in a chat request: the listed model is found
    /// by its bare id, and a different listed model whose name merely starts the same is not it.
    #[tokio::test]
    async fn a_model_listed_with_the_models_prefix_is_found_by_its_bare_id_and_only_by_it() {
        let native = sse(&[json!({"tool_calls": [{"index": 0, "id":"call-echo", "function": {"name": "echo", "arguments": "{\"text\":\"ping\"}"}}]})]);
        let listed = serve(behaviour(&["models/gemini-3.8-flash", "models/gemini-3.8-flash-lite"], Some(native.clone()))).await;
        let found = probe(&listed, None, "gemini-3.8-flash", "openai-chat-completions-v1", T).await;
        assert!(found.ok && !failed(&found, "model_listed"), "{found:?}");

        let other = serve(behaviour(&["models/gemini-3.8-flash-lite", "models/other"], Some(native))).await;
        let missing = probe(&other, None, "gemini-3.8-flash", "openai-chat-completions-v1", T).await;
        assert!(failed(&missing, "model_listed"), "a longer name that starts the same is another model: {missing:?}");
    }

    /// The trap of this task: a server that answers `GET /models` is not a model that can drive the loop.
    #[tokio::test]
    async fn a_model_that_only_chats_fails_the_tool_check_although_the_server_lists_it() {
        let chatty = sse(&[json!({"content": "Sure! ping"})]);
        let url = serve(behaviour(&["m"], Some(chatty))).await;
        let result = probe(&url, None, "m", "ollama-json-content-v1", T).await;
        assert!(!result.ok);
        assert!(!failed(&result, "model_listed") && !failed(&result, "streaming"), "the model is listed and streams: {result:?}");
        let tool = result.checks.iter().find(|c| c.name == "tool_call").unwrap();
        assert!(!tool.ok && tool.detail.contains("Sure! ping"), "the reason must show what the model said: {tool:?}");
    }

    #[tokio::test]
    async fn a_model_the_server_does_not_list_fails() {
        let native = sse(&[json!({"tool_calls": [{"function": {"name": "echo"}}]})]);
        let url = serve(behaviour(&["other"], Some(native))).await;
        let result = probe(&url, None, "m", "openai-chat-completions-v1", T).await;
        assert!(failed(&result, "model_listed"), "{result:?}");
        assert!(!result.ok);
    }

    #[tokio::test]
    async fn a_reply_that_is_not_a_stream_fails_the_streaming_check() {
        let url = serve(behaviour(&["m"], None)).await;
        let result = probe(&url, None, "m", "ollama-json-content-v1", T).await;
        assert!(failed(&result, "streaming"), "{result:?}");
    }

    #[tokio::test]
    async fn a_refused_chat_request_and_an_unreachable_server_fail_with_a_reason() {
        let mut refusing = behaviour(&["m"], None);
        refusing.chat_status = 401;
        let url = serve(refusing).await;
        let refused = probe(&url, None, "m", "ollama-json-content-v1", T).await;
        assert!(!refused.ok && refused.checks.iter().any(|c| c.detail.contains("401")), "{refused:?}");
        let gone = probe("http://127.0.0.1:1/v1", None, "m", "ollama-json-content-v1", T).await;
        assert!(!gone.ok && gone.checks[0].detail.contains("could not be reached"), "{gone:?}");
        assert_eq!(gone.checks.len(), 3, "every check is reported, the later ones as skipped");
    }

    #[tokio::test]
    async fn the_key_is_sent_as_a_bearer_token_and_never_appears_in_the_result() {
        let native = sse(&[json!({"tool_calls": [{"function": {"name": "echo"}}]})]);
        let b = behaviour(&["m"], Some(native));
        let seen = b.seen_auth.clone();
        let url = serve(b).await;
        let result = probe(&url, Some("sk-verify-secret"), "m", "openai-chat-completions-v1", T).await;
        assert_eq!(seen.lock().unwrap().as_slice(), ["Bearer sk-verify-secret"]);
        assert!(!serde_json::to_string(&result).unwrap().contains("sk-verify-secret"));
    }

    // ---- the scripted limit provider (demo/mock-limit-provider.py, model-limit-continuation 6.1) ----

    /// The stand's stand-in model must get through the catalog's own admission probes, or no deployment can be pointed at
    /// it. This starts the real script (the artifact, not a copy of its answers) and runs the real probes against it.
    /// Needs `python3`; a host without it fails here, loudly, rather than passing on nothing.
    #[tokio::test]
    // Test fixtures deliberately assert by panicking and index their known response shape.
    #[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
    async fn the_scripted_limit_provider_passes_the_catalogs_probes() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../demo/mock-limit-provider.py");
        let mut child = std::process::Command::new("python3")
            .args([script, "--host", "127.0.0.1", "--port", &port.to_string(), "--plan-file", "a.rs", "--plan-symbol", "a"])
            .stdout(std::process::Stdio::null()).spawn().expect("python3 starts the scripted provider");
        let url = format!("http://127.0.0.1:{port}");
        for _ in 0..50 {
            if reqwest::get(format!("{url}/models")).await.is_ok() { break; }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let general = probe(&url, None, "mock-model", "openai-chat-completions-v1", Duration::from_secs(10)).await;
        let proposal = probe_proposal_repeated(&url, None, "mock-model", "openai-chat-completions-v1", None, 2, Duration::from_secs(10)).await;
        let coding = probe_coding_repeated(&url, None, "mock-model", "openai-chat-completions-v1", 2, Duration::from_secs(10)).await;
        let _ = child.kill();
        let _ = child.wait();
        assert!(general.ok, "{:?}", general.checks);
        assert!(proposal.ok, "propose admission: {:?}", proposal.problems);
        assert!(coding.ok, "coding admission: {:?}", coding.problems);
    }

    // ---- proposal probe ----------------------------------------------------

    pub(crate) fn valid_arguments() -> Value {
        let spec = format!("## ADDED Requirements\n\n### Requirement: Модель видна под ответом\n<!-- id: REQ-FIX-001 -->\nСтраница разговора MUST показывать модель, которой дан ответ.\nИсточник: message:1, file:{FIXTURE_FILE}\n\n#### Scenario: Ответ с моделью\n- **WHEN** explorer ответил\n- **THEN** под ответом видна модель\n");
        let tasks = "## 1. Реализация\n\n- [ ] 1.1 Показать модель под ответом explorer'а на странице разговора (Sonnet; REQ-FIX-001; доказательство: живой прогон показывает модель ответа; ловушка: страница берёт модель из настроек, а не из запуска)\n";
        json!({"slug": "show-model", "title": "Показывать модель ответа", "intent": "# Модель ответа\nЧеловек просит видеть модель.\n", "proposal": "# Почему\nНе видно, какая модель ответила.\n", "design": "# Дизайн\nСобытие ответа несёт модель.\n", "tasks": tasks, "specs": [{"capability": "model-display", "content": spec}]})
    }

    pub(crate) fn native_call(arguments: &Value) -> String {
        sse(&[json!({"tool_calls": [{"index": 0, "id":"call-proposal", "function": {"name": "submit_proposal", "arguments": arguments.to_string()}}]})])
    }

    /// REQ-MGW-009: only the gateway's own refusals of admission are told apart; the provider's 429 and anything else stay what they were.
    #[test]
    fn only_the_gateways_admission_refusals_are_told_apart_from_the_providers_answers() {
        let body = |code: &str| json!({"code": code, "message": "the request needs 600 tokens"}).to_string().into_bytes();
        assert_eq!(gateway_refusal(429, &body("token_budget")), Some(("token_budget", "the request needs 600 tokens".to_owned())));
        assert_eq!(gateway_refusal(422, &body("request_too_large")), Some(("request_too_large", "the request needs 600 tokens".to_owned())));
        let platform = gateway_refusal(503, &body("platform_unavailable")).expect("the gateway cannot reach the platform");
        assert_eq!(platform.0, "admission_failed");
        // A code on the wrong status, a provider's own rate limit and a body that is no JSON are the provider's.
        assert_eq!(gateway_refusal(500, &body("token_budget")), None);
        assert_eq!(gateway_refusal(429, &body("rate_limit_exceeded")), None);
        assert_eq!(gateway_refusal(429, br#"{"error":{"message":"slow down","type":"rate_limit"}}"#), None);
        assert_eq!(gateway_refusal(429, b"Too Many Requests"), None);
        assert_eq!(gateway_refusal(503, &body("token_budget")), None);
    }

    fn codes(probe: &ProposalProbe) -> Vec<String> {
        probe.problems.iter().filter_map(|p| p["code"].as_str().map(str::to_owned)).collect()
    }

    /// The check must ask what the real worker asks: the same naming rule, or a model is refused
    /// for a rule it was never told (live stand 2026-09-25: capability "model retrieval").
    #[test]
    fn the_fixture_prompt_states_the_naming_rule_of_slug_and_capability() {
        let prompt = fixture_prompt();
        assert!(prompt.contains("lowercase") && prompt.contains("no spaces") && prompt.contains("model-display"), "{prompt}");
    }

    #[test]
    // JSON Value reads return Null for absent keys; writes use constructed or validated objects.
    #[allow(clippy::indexing_slicing)]
    fn the_admission_offers_the_registered_propose_tools_not_a_handwritten_submit_only_schema() {
        let tools = fixture_tools();
        let names: Vec<_> = tools.iter().filter_map(|tool| tool["function"]["name"].as_str()).collect();
        for required in ["mcp__get_working_agreement", "mcp__semantic_search_files", "mcp__get_file_content", "mcp__allocate_requirement_ids", "mcp__submit_proposal"] {
            assert!(names.contains(&required), "missing production propose tool {required}: {names:?}");
        }
        assert_eq!(names.len(), agentgw::AgentGateway::registered_tool_names().into_iter().filter(|tool| agent_controller_core::propose::tool_allowed(&format!("mcp__{}", tool.name))).count());
    }

    #[tokio::test]
    async fn plain_text_gets_the_production_nudge_and_the_same_harness_continues() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
        let app = {
            let calls = calls.clone();
            let bodies = bodies.clone();
            Router::new().route("/v1/chat/completions", post(move |axum::Json(body): axum::Json<Value>| {
                let calls = calls.clone();
                let bodies = bodies.clone();
                async move {
                    bodies.lock().unwrap().push(body);
                    let response = if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                        sse(&[json!({"content":"I will draft the proposal now."})])
                    } else {
                        native_call(&valid_arguments())
                    };
                    ([ ("content-type", "text/event-stream") ], response)
                }
            }))
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://127.0.0.1:{}/v1", listener.local_addr().unwrap().port());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let result = probe_proposal(&url, None, "m", "openai-chat-completions-v1", None, T).await;
        assert!(result.ok, "{result:?}");
        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 2);
        assert!(bodies[1]["messages"].as_array().unwrap().iter().any(|message| message["role"] == "user" && message["content"].as_str().is_some_and(|text| text == agent_controller_core::propose::no_tool_nudge(None))));
        assert_eq!(bodies[0]["tools"], bodies[1]["tools"]);
        assert_eq!(bodies[0]["tool_choice"], "required");
    }

    /// Tuning a model is editing the deployment's notes: they reach the probe's system message,
    /// and without notes nothing is added.
    #[tokio::test]
    async fn the_deployments_notes_reach_the_model_in_the_check_and_nothing_is_added_without_them() {
        let behaviour = behaviour(&["m"], Some(native_call(&valid_arguments())));
        let bodies = behaviour.seen_bodies.clone();
        let url = serve(behaviour).await;
        probe_proposal(&url, None, "m", "openai-chat-completions-v1", Some("End every task with a trap."), T).await;
        probe_proposal(&url, None, "m", "openai-chat-completions-v1", None, T).await;
        let systems: Vec<String> = bodies.lock().unwrap().iter().map(|b| b["messages"][0]["content"].as_str().unwrap().to_owned()).collect();
        assert!(systems[0].ends_with("Notes for this model from its administrator:\nEnd every task with a trap."), "{}", systems[0]);
        assert!(!systems[1].contains("Notes for this model"), "{}", systems[1]);
        assert!(bodies.lock().unwrap().iter().all(|body| body["tool_choice"] == "required"));
    }

    /// A model that writes a valid proposal once and a bad one the next time is not admitted, and it
    /// is not asked again after the failure. (Live stand 2026-09-25: admitted, then refused.)
    #[tokio::test]
    async fn a_model_that_is_valid_once_and_not_the_next_time_is_not_admitted() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let asked = Arc::new(AtomicUsize::new(0));
        let app = {
            let asked = asked.clone();
            Router::new().route("/v1/chat/completions", post(move || {
                let asked = asked.clone();
                async move {
                    let body = if asked.fetch_add(1, Ordering::SeqCst) == 0 { native_call(&valid_arguments()) } else { sse(&[json!({"content": "I will think about it."})]) };
                    ([("content-type", "text/event-stream")], body)
                }
            }))
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://127.0.0.1:{}/v1", listener.local_addr().unwrap().port());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let result = probe_proposal_repeated(&url, None, "m", "openai-chat-completions-v1", None, 3, T).await;
        assert!(!result.ok);
        assert_eq!((result.passed, result.required), (1, 3));
        assert_eq!(codes(&ProposalProbe { ok: false, temporarily_unavailable: false, problems: result.problems, diagnostic: None }), vec!["no_submit_call".to_string()]);
        assert_eq!(asked.load(Ordering::SeqCst), 3, "the second admission attempt gets its production nudge before failing");
    }

    #[tokio::test]
    async fn a_model_that_is_valid_every_time_is_admitted_after_all_the_required_checks() {
        let url = serve(behaviour(&["m"], Some(native_call(&valid_arguments())))).await;
        let result = probe_proposal_repeated(&url, None, "m", "openai-chat-completions-v1", None, 3, T).await;
        assert!(result.ok && result.problems.is_empty(), "{result:?}");
        assert_eq!((result.passed, result.required), (3, 3));
        assert_eq!(probe_proposal_repeated(&url, None, "m", "openai-chat-completions-v1", None, 0, T).await.required, 1, "at least one check");
    }

    #[tokio::test]
    async fn a_model_that_writes_a_valid_proposal_for_the_fixture_is_admitted() {
        let url = serve(behaviour(&["m"], Some(native_call(&valid_arguments())))).await;
        let result = probe_proposal(&url, None, "m", "openai-chat-completions-v1", None, T).await;
        assert!(result.ok, "{result:?}");
        assert!(result.problems.is_empty());
    }

    #[tokio::test]
    async fn a_transient_rate_limit_is_retried_and_object_arguments_are_accepted() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let app = {
            let calls = calls.clone();
            Router::new().route("/v1/chat/completions", post(move || {
                let calls = calls.clone();
                async move {
                    if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                        (StatusCode::TOO_MANY_REQUESTS, "busy").into_response()
                    } else {
                        let frame = json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call-proposal","function":{"name":"submit_proposal","arguments":valid_arguments()}}]}}]});
                        ([("content-type", "text/event-stream")], format!("data: {frame}\n\ndata: [DONE]\n\n")).into_response()
                    }
                }
            }))
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://127.0.0.1:{}/v1", listener.local_addr().unwrap().port());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let result = probe_proposal(&url, None, "m", "openai-chat-completions-v1", None, T).await;
        assert!(result.ok, "{result:?}");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    /// The trap of task 3.2: a model that lists and chats is not a model that can write a proposal.
    #[tokio::test]
    async fn no_submit_diagnostic_contains_metadata_but_never_model_prose() {
        let url = serve(behaviour(&["m"], Some(sse(&[json!({"content": "Sure! Here is a plan: first, add a field."})])))).await;
        let result = probe_proposal(&url, None, "m", "openai-chat-completions-v1", None, T).await;
        assert!(!result.ok);
        assert_eq!(codes(&result), vec!["no_submit_call".to_string()]);
        let detail = result.problems[0]["detail"].as_str().unwrap();
        assert!(detail.contains("finish_reason") && detail.contains("tool_names") && detail.contains("argument_sizes"), "{result:?}");
        assert!(!detail.contains("Here is a plan"), "model prose must not be exposed: {result:?}");
        let diagnostic = result.diagnostic.as_ref().unwrap();
        assert!(diagnostic.rounds >= 2, "the production nudge should create a second model turn: {diagnostic:?}");
        assert!(diagnostic.response_text.contains("Here is a plan"), "the immediate diagnostic should show model output: {diagnostic:?}");
    }

    #[tokio::test]
    async fn no_submit_diagnostic_reports_only_safe_stream_metadata() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"refusal\":\"private refusal text\",\"tool_calls\":[{\"index\":0,\"id\":\"call-other\",\"function\":{\"name\":\"other_tool\",\"arguments\":\"{\\\"secret\\\":\\\"SECRET ARGUMENTS\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n"
        ).to_owned();
        let url = serve(behaviour(&["m"], Some(body))).await;
        let result = probe_proposal(&url, None, "m", "openai-chat-completions-v1", None, T).await;
        let detail = result.problems[0]["detail"].as_str().unwrap();
        assert!(detail.contains("tool_calls") && detail.contains("other_tool") && detail.contains("argument_sizes") && detail.contains("true"), "{detail}");
        assert!(!detail.contains("private refusal text") && !detail.contains("SECRET ARGUMENTS"), "sensitive model output leaked: {detail}");
        let tool_call_diagnostic = result
            .diagnostic
            .as_ref()
            .and_then(|diagnostic| serde_json::to_string(&diagnostic.tool_calls).ok());
        assert!(tool_call_diagnostic.as_deref().is_some_and(|text| text.contains("other_tool")), "tool name should be visible: {tool_call_diagnostic:?}");
        assert!(tool_call_diagnostic.as_deref().is_some_and(|text| text.contains("secret") && text.contains("argument_bytes")), "argument shape should remain visible: {tool_call_diagnostic:?}");
        assert!(tool_call_diagnostic.as_deref().is_some_and(|text| !text.contains("SECRET ARGUMENTS")), "tool argument values must not be returned: {tool_call_diagnostic:?}");
    }

    #[tokio::test]
    async fn no_submit_diagnostic_preserves_length_finish_reason_and_partial_text() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"The model began a proposal but ran out of tokens\"},\"finish_reason\":\"length\"}]}\n\n",
            "data: [DONE]\n\n"
        )
        .to_owned();
        let url = serve(behaviour(&["m"], Some(body))).await;
        let result = probe_proposal(&url, None, "m", "openai-chat-completions-v1", None, T).await;
        let diagnostic = result.diagnostic.as_ref();
        assert!(diagnostic.is_some_and(|value| value.finish_reason.as_deref() == Some("length")), "length completion must be visible: {diagnostic:?}");
        assert!(diagnostic.is_some_and(|value| value.response_text.contains("ran out of tokens")), "partial output must be visible: {diagnostic:?}");
    }

    /// REQ-PLW-021: a tool call the provider cut off at its output limit is `response_truncated`, told apart from arguments that are
    /// invalid for no stated reason; both are the model's answer, and neither is mistaken for a request that was not sent.
    #[tokio::test]
    async fn a_tool_call_cut_off_by_the_length_limit_is_told_apart_from_unexplained_invalid_json() {
        let stream = |reason: &str| format!(
            "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":\"c1\",\"function\":{{\"name\":\"submit_proposal\",\"arguments\":\"{{\\\"title\\\":\\\"cut\"}}}}]}},\"finish_reason\":\"{reason}\"}}]}}\n\ndata: [DONE]\n\n"
        );
        for (reason, expected, length_visible) in [("length", "response_truncated", true), ("tool_calls", "invalid_model_stream", false)] {
            let url = serve(behaviour(&["m"], Some(stream(reason)))).await;
            let proposal = probe_proposal(&url, None, "m", "openai-chat-completions-v1", None, T).await;
            assert_eq!(codes(&proposal), [expected], "propose, finish_reason {reason}: {proposal:?}");
            assert_eq!(proposal.diagnostic.as_ref().is_some_and(|value| value.finish_reason.as_deref() == Some("length")), length_visible, "propose: {proposal:?}");
            assert!(not_sent_problem(&proposal.problems).is_none(), "a model answer is not a request that was not sent");
            let coding = probe_coding(&url, None, "m", "openai-chat-completions-v1", T).await;
            assert_eq!(coding.problems[0]["code"], expected, "coding, finish_reason {reason}: {coding:?}");
        }
    }

    struct DenyingBudget(DiagnosticReservation);

    #[async_trait::async_trait]
    impl DiagnosticRequestBudget for DenyingBudget {
        async fn reserve(&self, _origin: &str, _reserved_tokens: i64) -> Result<DiagnosticReservation, String> { Ok(self.0.clone()) }
        async fn report(&self, _key: &str, _input: Option<i64>, _output: Option<i64>) -> Result<(), String> { panic!("a request that was not sent has no usage to report") }
    }

    /// REQ-PLW-021: when the budget refuses the request, no request goes out and every probe says so in the same way, so the
    /// handlers can keep the result away from the verdicts.
    #[tokio::test]
    async fn a_budget_refusal_sends_no_request_and_is_reported_as_not_sent_by_every_probe() {
        let denied = DenyingBudget(DiagnosticReservation::Denied { code: "token_budget", detail: "the request needs 900 tokens; the deployment token window has 10 of 1000 left".into() });
        // Nothing listens at this address: a request that went out would be a transport failure, not this answer.
        let url = "http://127.0.0.1:1/v1";
        let listed = behaviour(&["m"], None);
        let seen = listed.seen_bodies.clone();
        let listing_url = serve(listed).await;
        let plain = probe_with_budget(&listing_url, None, "m", "openai-chat-completions-v1", Some(50), T, Some(&denied)).await;
        assert!(seen.lock().unwrap().is_empty(), "the model was not asked");
        assert!(plain.checks.iter().any(|check| check.name == "token_budget" && !check.ok && check.detail.contains("10 of 1000 left")), "{plain:?}");
        let proposal = probe_proposal_with_budget(url, None, "m", "openai-chat-completions-v1", None, Some(50), T, Some(&denied)).await;
        assert_eq!(not_sent_problem(&proposal.problems), Some(("token_budget", "the request needs 900 tokens; the deployment token window has 10 of 1000 left")), "{proposal:?}");
        assert!(!proposal.temporarily_unavailable);
        let coding = probe_coding_with_budget(url, None, "m", "openai-chat-completions-v1", Some(50), T, Some(&denied)).await;
        assert_eq!(not_sent_problem(&coding.problems).map(|(code, _)| code), Some("token_budget"), "{coding:?}");
        let too_large = DenyingBudget(DiagnosticReservation::Denied { code: "request_too_large", detail: "the request needs 900 tokens, more than 100".into() });
        let repeated = probe_proposal_repeated_with_budget(url, None, "m", "openai-chat-completions-v1", None, 3, Some(50), T, Some(&too_large)).await;
        assert_eq!((repeated.ok, repeated.passed, not_sent_problem(&repeated.problems).map(|(code, _)| code)), (false, 0, Some("request_too_large")), "{repeated:?}");
        // A refusal of the model itself is not "not sent".
        assert!(not_sent_problem(&[json!({"code": "no_submit_call", "detail": "x"})]).is_none());
    }

    #[tokio::test]
    async fn an_id_the_model_invented_a_task_without_proof_and_a_file_it_never_read_each_keep_it_out() {
        let mut invented = valid_arguments();
        invented["specs"][0]["content"] = json!(invented["specs"][0]["content"].as_str().unwrap().replace("REQ-FIX-001", "REQ-FIX-777"));
        let url = serve(behaviour(&["m"], Some(native_call(&invented)))).await;
        let result = probe_proposal(&url, None, "m", "openai-chat-completions-v1", None, T).await;
        assert!(!result.ok && codes(&result).contains(&"requirement_id_not_issued".to_string()), "{result:?}");

        let mut no_proof = valid_arguments();
        no_proof["tasks"] = json!(no_proof["tasks"].as_str().unwrap().replace("доказательство: живой прогон показывает модель ответа; ", ""));
        let url = serve(behaviour(&["m"], Some(native_call(&no_proof)))).await;
        assert!(codes(&probe_proposal(&url, None, "m", "openai-chat-completions-v1", None, T).await).contains(&"task_without_evidence".to_string()));

        let mut unread = valid_arguments();
        unread["specs"][0]["content"] = json!(unread["specs"][0]["content"].as_str().unwrap().replace(FIXTURE_FILE, "somewhere/else.md"));
        let url = serve(behaviour(&["m"], Some(native_call(&unread)))).await;
        assert!(codes(&probe_proposal(&url, None, "m", "openai-chat-completions-v1", None, T).await).contains(&"source_not_seen".to_string()));
    }

    #[tokio::test]
    async fn a_json_call_in_the_text_is_admitted_in_json_mode_and_is_not_a_native_call() {
        let text = json!({"name": "submit_proposal", "arguments": valid_arguments()}).to_string();
        let url = serve(behaviour(&["m"], Some(sse(&[json!({"content": text})])))).await;
        assert!(probe_proposal(&url, None, "m", "ollama-json-content-v1", None, T).await.ok);
        let native = probe_proposal(&url, None, "m", "openai-chat-completions-v1", None, T).await;
        assert!(!native.ok && codes(&native) == vec!["no_submit_call".to_string()], "{native:?}");
    }

    #[tokio::test]
    async fn an_endpoint_that_cannot_be_reached_or_refuses_is_not_admitted_with_a_reason() {
        let gone = probe_proposal("http://127.0.0.1:1/v1", None, "m", "openai-chat-completions-v1", None, T).await;
        assert!(!gone.ok && codes(&gone) == vec!["endpoint_unreachable".to_string()], "{gone:?}");
        let mut refusing = behaviour(&["m"], None);
        refusing.chat_status = 401;
        let received = refusing.seen_bodies.clone();
        let url = serve(refusing).await;
        let refused = probe_proposal(&url, None, "m", "openai-chat-completions-v1", None, T).await;
        assert!(!refused.ok && refused.problems[0]["detail"].as_str().unwrap().contains("401"), "{refused:?}");
        assert_eq!(received.lock().unwrap().len(), 1, "permanent authorization failures must not be retried");
    }

    #[tokio::test]
    async fn transient_provider_errors_inside_successful_sse_responses_are_temporary() {
        for status in [408, 429, 502, 503, 504] {
            let event = json!({"error":{"code":status,"message":"upstream temporarily unavailable"}});
            let body = format!("data: {event}\n\ndata: [DONE]\n\n");
            let url = serve(behaviour(&["m"], Some(body))).await;

            let result = probe_proposal(&url, None, "m", "openai-chat-completions-v1", None, T).await;

            assert!(result.temporarily_unavailable, "an upstream {status} is not evidence that the model cannot propose: {result:?}");
            assert_eq!(codes(&result), ["temporarily_unavailable"], "unexpected classification for upstream {status}");
        }
    }

    #[tokio::test]
    async fn payment_error_inside_a_successful_sse_response_remains_permanent() {
        let event = json!({"error":{"code":402,"message":"payment required"} });
        let body = format!("data: {event}\n\ndata: [DONE]\n\n");
        let url = serve(behaviour(&["m"], Some(body))).await;

        let result = probe_proposal(&url, None, "m", "openai-chat-completions-v1", None, T).await;

        assert!(!result.temporarily_unavailable);
        assert_eq!(codes(&result), ["endpoint_refused"]);
    }

    #[tokio::test]
    async fn a_payment_refusal_exposes_safe_provider_metadata_in_the_immediate_diagnostic() {
        let mut refusal = behaviour(&["m"], None);
        refusal.chat_status = 402;
        let url = serve(refusal).await;
        let result = probe_proposal(&url, None, "m", "openai-chat-completions-v1", None, T).await;
        assert!(!result.ok);
        assert_eq!(codes(&result), vec!["endpoint_refused".to_owned()]);
        assert!(result.problems[0]["detail"].as_str().unwrap().contains("HTTP 402"));
        let round = &result.diagnostic.as_ref().unwrap().provider_rounds[0];
        assert_eq!(round["http_status"], 402);
        assert_eq!(round["provider_error"], "provider returned an error");
    }

    // ---- coding admission probe --------------------------------------------

    fn coding_codes(probe: &CodingProbe) -> Vec<String> {
        probe.problems.iter().filter_map(|p| p["code"].as_str().map(str::to_owned)).collect()
    }

    fn coding_edit_call(path: &str, old_string: &str, new_string: &str) -> String {
        let arguments = json!({"path": path, "old_string": old_string, "new_string": new_string}).to_string();
        sse(&[json!({"tool_calls": [{"index": 0, "id":"call-edit", "function": {"name": "workspace__edit_file", "arguments": arguments}}]})])
    }

    /// The trap this fixture is named for: an edit that reproduces the whole
    /// file, or renames a place that does not uniquely identify the change, is
    /// exactly what the real `workspace__edit_file` tool refuses
    /// (`apps/agent-controller::worker`, REQ-ACI-012) -- the probe must hold
    /// the model to the same contract, not a looser one.
    #[tokio::test]
    async fn a_correctly_scoped_edit_is_admitted() {
        let call = coding_edit_call(CODING_FIXTURE_PATH, "\"hello\"", "\"hi\"");
        let url = serve(behaviour(&["m"], Some(call))).await;
        let result = probe_coding(&url, None, "m", "openai-chat-completions-v1", T).await;
        assert!(result.ok, "{result:?}");
    }

    #[tokio::test]
    async fn coding_admission_reserves_and_reports_the_capped_request() {
        let call = coding_edit_call(CODING_FIXTURE_PATH, "\"hello\"", "\"hi\"");
        let usage = format!("data: {}\n\n", json!({"choices":[],"usage":{"prompt_tokens":8,"completion_tokens":4}}));
        let body = call.replace("data: [DONE]\n\n", &format!("{usage}data: [DONE]\n\n"));
        let behaviour = behaviour(&["m"], Some(body));
        let bodies = behaviour.seen_bodies.clone();
        let url = serve(behaviour).await;
        let budget = RecordingBudget::default();
        let result = probe_coding_with_budget(&url, None, "m", "openai-chat-completions-v1", Some(55), T, Some(&budget)).await;
        assert!(result.ok, "{result:?}");
        assert_eq!(budget.reports.lock().unwrap().as_slice(), &[("diagnostic-test-key-0".into(), Some(8), Some(4))]);
        assert_eq!(bodies.lock().unwrap()[0]["max_tokens"], 55);
    }

    #[tokio::test]
    async fn an_ambiguous_old_string_is_refused() {
        // "fn" occurs zero times in the fixture as its own word boundary substring is fine,
        // but a common character like a newline-adjacent brace would be ambiguous; use a
        // substring that is deliberately not unique in the fixture body.
        let call = coding_edit_call(CODING_FIXTURE_PATH, "\"", "'");
        let url = serve(behaviour(&["m"], Some(call))).await;
        let result = probe_coding(&url, None, "m", "openai-chat-completions-v1", T).await;
        assert!(!result.ok);
        assert_eq!(coding_codes(&result), vec!["ambiguous_old_string".to_owned()], "{result:?}");
    }

    #[tokio::test]
    async fn a_no_op_edit_is_refused() {
        let call = coding_edit_call(CODING_FIXTURE_PATH, "\"hello\"", "\"hello\"");
        let url = serve(behaviour(&["m"], Some(call))).await;
        let result = probe_coding(&url, None, "m", "openai-chat-completions-v1", T).await;
        assert!(!result.ok);
        assert_eq!(coding_codes(&result), vec!["no_real_change".to_owned()], "{result:?}");
    }

    #[tokio::test]
    async fn an_edit_to_the_wrong_file_is_refused() {
        let call = coding_edit_call("some/other/file.rs", "\"hello\"", "\"hi\"");
        let url = serve(behaviour(&["m"], Some(call))).await;
        let result = probe_coding(&url, None, "m", "openai-chat-completions-v1", T).await;
        assert!(!result.ok);
        assert_eq!(coding_codes(&result), vec!["wrong_path".to_owned()], "{result:?}");
    }

    /// The trap of this task: a model that only answers in prose, without a
    /// single tool call, must not be admitted -- the run `1c237fa8` that
    /// prompted this requirement made zero edit calls and still reported completion.
    #[tokio::test]
    async fn a_model_that_only_chats_is_not_admitted() {
        let chatty = sse(&[json!({"content": "Sure, I would change hello to hi."})]);
        let url = serve(behaviour(&["m"], Some(chatty))).await;
        let result = probe_coding(&url, None, "m", "openai-chat-completions-v1", T).await;
        assert!(!result.ok);
        assert_eq!(coding_codes(&result), vec!["no_edit_call".to_owned()], "no tool call at all, not a structural problem with one");
        assert!(result.diagnostic.as_ref().unwrap().response_text.contains("change hello to hi"));
    }

    #[tokio::test]
    async fn coding_admission_requires_every_repeated_attempt_to_pass() {
        // The endpoint always answers the same way for this test; a server whose
        // behaviour varies per call is exercised by `probe_coding` itself above.
        let call = coding_edit_call(CODING_FIXTURE_PATH, "\"hello\"", "\"hi\"");
        let url = serve(behaviour(&["m"], Some(call))).await;
        let repeated = probe_coding_repeated(&url, None, "m", "openai-chat-completions-v1", 3, T).await;
        assert!(repeated.ok && repeated.passed == 3, "{repeated:?}");

        let chatty = sse(&[json!({"content": "no"})]);
        let flaky_url = serve(behaviour(&["m"], Some(chatty))).await;
        let refused = probe_coding_repeated(&flaky_url, None, "m", "openai-chat-completions-v1", 3, T).await;
        assert!(!refused.ok && refused.passed == 0, "{refused:?}");
    }
}
