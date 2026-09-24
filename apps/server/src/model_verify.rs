//! Is this deployment usable by an agent? (`model-provider-admin` task 5.1,
//! REQ-MPA-005.)
//!
//! A `GET /models` that answers proves a server is there, not that a model can
//! drive the agent loop; that was the trap named in the task. So the probe asks
//! the model for what the loop needs: list the models, stream a reply, and
//! **call a tool**, in the mode the deployment declares -- native tool calls for
//! `openai-chat-completions-v1`, JSON in the text for `ollama-json-content-v1`.

use serde::Serialize;
use serde_json::{json, Value};
use std::time::Duration;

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
}

fn check(name: &'static str, ok: bool, detail: impl Into<String>) -> Check {
    Check { name, ok, detail: detail.into() }
}

fn clip(text: &str) -> String {
    text.chars().take(200).collect()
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
}

fn read_stream(body: &str) -> Streamed {
    let mut out = Streamed { chunks: 0, content: String::new(), native_call: false };
    for line in body.lines() {
        let Some(data) = line.strip_prefix("data:") else { continue };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(data) else { continue };
        if chunk.get("choices").is_none() {
            continue;
        }
        out.chunks += 1;
        for choice in chunk["choices"].as_array().into_iter().flatten() {
            let delta = &choice["delta"];
            if let Some(text) = delta["content"].as_str() {
                out.content.push_str(text);
            }
            for call in delta["tool_calls"].as_array().into_iter().flatten() {
                if call["function"]["name"].as_str() == Some("echo") {
                    out.native_call = true;
                }
            }
        }
    }
    out
}

pub async fn probe(base_url: &str, api_key: Option<&str>, model_id: &str, compatibility_profile: &str, timeout: Duration) -> Probe {
    let mut checks = Vec::new();
    let client = match reqwest::Client::builder().timeout(timeout).build() {
        Ok(client) => client,
        Err(error) => return Probe { ok: false, checks: vec![check("client", false, error.to_string())] },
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
            let found = names.iter().any(|n| n == model_id);
            checks.push(check("model_listed", found, if found { format!("{model_id} is listed") } else { format!("{model_id} is not among the {} models the server lists", names.len()) }));
        }
        Ok(response) => {
            checks.push(check("model_listed", false, format!("GET /models answered HTTP {}", response.status().as_u16())));
        }
        Err(error) => {
            checks.push(check("model_listed", false, format!("the server could not be reached: {}", clip(&error.to_string()))));
            checks.push(check("streaming", false, "skipped: the server could not be reached"));
            checks.push(check("tool_call", false, "skipped: the server could not be reached"));
            return Probe { ok: false, checks };
        }
    }

    // 2 and 3. Ask for a tool call and stream the answer.
    let system = if compatibility_profile == "ollama-json-content-v1" {
        "You call tools. To call a tool, reply with only one JSON object and nothing else, shaped like {\"name\":\"echo\",\"arguments\":{\"text\":\"ping\"}}."
    } else {
        "You call tools when asked."
    };
    let request = json!({
        "model": model_id,
        "stream": true,
        "temperature": 0,
        "max_tokens": 200,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": "Call the tool echo with the text ping."}
        ],
        "tools": [{"type": "function", "function": {"name": "echo", "description": "Returns its text argument.", "parameters": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}}}]
    });
    match with_key(client.post(format!("{base}/chat/completions"))).json(&request).send().await {
        Ok(response) if response.status().is_success() => {
            let streaming_header = response.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("event-stream"));
            match response.text().await {
                Ok(body) => {
                    let streamed = read_stream(&body);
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
            checks.push(check("streaming", false, format!("chat completions answered HTTP {status}: {}", clip(&text))));
            checks.push(check("tool_call", false, "skipped: the request was refused"));
        }
        Err(error) => {
            checks.push(check("streaming", false, format!("chat completions failed: {}", clip(&error.to_string()))));
            checks.push(check("tool_call", false, "skipped: no reply"));
        }
    }
    Probe { ok: checks.iter().all(|c| c.ok), checks }
}

#[cfg(test)]
mod tests {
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
        async fn chat(State(b): State<Behaviour>) -> impl IntoResponse {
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
        Behaviour { models: json!({"data": models.iter().map(|m| json!({"id": m})).collect::<Vec<_>>()}), sse: sse_body, chat_status: 200, seen_auth: Arc::new(Mutex::new(Vec::new())) }
    }

    fn failed(probe: &Probe, name: &str) -> bool {
        probe.checks.iter().any(|c| c.name == name && !c.ok)
    }

    const T: Duration = Duration::from_secs(5);

    #[tokio::test]
    async fn a_model_that_calls_the_tool_natively_passes_in_native_mode() {
        let native = sse(&[json!({"tool_calls": [{"index": 0, "function": {"name": "echo", "arguments": "{\"text\":\"ping\"}"}}]})]);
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
}
