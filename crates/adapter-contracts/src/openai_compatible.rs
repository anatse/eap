//! OpenAI-compatible model transport used by the platform-owned agent loop.
//!
//! This module deliberately speaks the Chat Completions wire contract rather
//! than treating a successful `/models` response as proof of compatibility.
//! Readiness uses a real streamed request that asks for a tool call, while the
//! transport keeps cancellation, correlated tool-call deltas and unknown
//! usage explicit.

use async_stream::stream;
use async_trait::async_trait;
use bytes::Bytes;
use futures_core::Stream;
use futures_util::StreamExt;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt;
use std::pin::Pin;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

use common::{Error, Result};

pub type ModelStream = Pin<Box<dyn Stream<Item = Result<ModelEvent>> + Send>>;

/// The bytes of a provider's answer, exactly as they arrive.
pub type RawModelBody = Pin<Box<dyn Stream<Item = Result<Bytes>> + Send>>;

/// A provider's answer to a request sent as raw bytes (see [`ModelAdapter::stream_raw`]). The status is the provider's, whatever it is: a refusal
/// of the provider is an answer to pass on, not a failure of the transport.
pub struct RawModelResponse {
    pub status: u16,
    pub content_type: Option<String>,
    pub body: RawModelBody,
}

#[derive(Clone)]
pub struct OpenAiModelConfig {
    pub base_url: String,
    pub model_id: String,
    bearer_token: Option<String>,
    pub private_ca_pem: Option<Vec<u8>>,
    /// No client-side wall-clock deadline by default. The run cancellation
    /// token and the platform's durable attempt policy own lifetime.
    pub request_timeout: Option<Duration>,
    /// How long a connection may take to be made. `None` leaves the client's own default.
    pub connect_timeout: Option<Duration>,
    /// How long the provider may stay silent, between two reads of its answer, before the answer is given up. It does not limit a long
    /// answer that keeps coming. `None` waits for as long as the cancellation token and the caller allow.
    pub read_timeout: Option<Duration>,
}

impl OpenAiModelConfig {
    pub fn new(
        base_url: impl Into<String>,
        model_id: impl Into<String>,
        bearer_token: Option<String>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            model_id: model_id.into(),
            bearer_token,
            private_ca_pem: None,
            request_timeout: None,
            connect_timeout: None,
            read_timeout: None,
        }
    }

    pub fn with_private_ca_pem(mut self, pem: Vec<u8>) -> Self {
        self.private_ca_pem = Some(pem);
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = Some(timeout);
        self
    }

    pub fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = Some(timeout);
        self
    }

    pub fn with_read_timeout(mut self, timeout: Duration) -> Self {
        self.read_timeout = Some(timeout);
        self
    }
}

impl fmt::Debug for OpenAiModelConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OpenAiModelConfig")
            .field("base_url", &self.base_url)
            .field("model_id", &self.model_id)
            .field("bearer_token", &"<redacted>")
            .field(
                "private_ca_pem",
                &self.private_ca_pem.as_ref().map(|_| "<configured>"),
            )
            .field("request_timeout", &self.request_timeout)
            .finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelRole {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelMessage {
    pub role: ModelRole,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ModelToolCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl ModelMessage {
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: ModelRole::User,
            content: Some(content.into()),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    pub fn tool(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: ModelRole::Tool,
            content: Some(content.into()),
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub function: ModelFunctionCall,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelFunctionCall {
    pub name: String,
    pub arguments: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelTool {
    #[serde(rename = "type")]
    pub kind: String,
    pub function: ModelFunctionDefinition,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelFunctionDefinition {
    pub name: String,
    pub description: Option<String>,
    pub parameters: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ModelToolChoice {
    Mode(String),
    Function {
        #[serde(rename = "type")]
        kind: String,
        function: ModelToolChoiceFunction,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelToolChoiceFunction {
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelRequest {
    pub model: String,
    pub messages: Vec<ModelMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ModelTool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<ModelToolChoice>,
    pub stream: bool,
    pub stream_options: Option<ModelStreamOptions>,
    pub max_tokens: Option<u32>,
}

impl ModelRequest {
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            model: String::new(),
            messages: vec![ModelMessage::user(content)],
            tools: Vec::new(),
            tool_choice: None,
            stream: true,
            stream_options: Some(ModelStreamOptions {
                include_usage: true,
            }),
            max_tokens: None,
        }
    }

    fn validate(&self, configured_model: &str) -> Result<()> {
        if self.messages.is_empty() {
            return Err(Error::InvalidInput(
                "model request must contain at least one message".into(),
            ));
        }
        if configured_model.trim().is_empty() {
            return Err(Error::InvalidInput(
                "model deployment model_id must not be empty".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ModelStreamOptions {
    pub include_usage: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ModelEvent {
    TextDelta(String),
    ToolCallDelta {
        index: u32,
        id: Option<String>,
        name: Option<String>,
        arguments_delta: String,
    },
    Usage(ModelUsage),
    Done {
        finish_reason: Option<String>,
    },
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ModelUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ModelReadiness {
    Ready {
        model_id: String,
        streaming: bool,
        tool_calls: bool,
        cancellation: bool,
        usage_reporting: bool,
    },
    NotReady {
        reason: String,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModelErrorKind {
    Authentication,
    Authorization,
    RateLimited,
    InvalidRequest,
    Unavailable,
    Cancelled,
    Protocol,
}

impl ModelErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Authentication => "authentication",
            Self::Authorization => "authorization",
            Self::RateLimited => "rate_limited",
            Self::InvalidRequest => "invalid_request",
            Self::Unavailable => "unavailable",
            Self::Cancelled => "cancelled",
            Self::Protocol => "protocol",
        }
    }
}

pub fn classify_http_status(status: u16) -> ModelErrorKind {
    match status {
        401 => ModelErrorKind::Authentication,
        403 => ModelErrorKind::Authorization,
        408 | 425 | 429 => ModelErrorKind::RateLimited,
        400..=499 => ModelErrorKind::InvalidRequest,
        _ => ModelErrorKind::Unavailable,
    }
}

#[async_trait]
pub trait ModelAdapter: Send + Sync {
    fn name(&self) -> &str;
    async fn readiness(&self) -> Result<ModelReadiness>;
    async fn stream_chat(
        &self,
        request: ModelRequest,
        cancellation: CancellationToken,
    ) -> Result<ModelStream>;
    /// Sends `body` to the provider as it is, byte for byte, and returns the provider's answer as it arrives. Nothing in the body is parsed, so a
    /// field the typed [`ModelRequest`] does not know reaches the provider too. The bearer token and the private CA of the adapter apply as
    /// they do to [`Self::stream_chat`]. A provider's refusal comes back as a response with its own status; only a transport failure is an error.
    async fn stream_raw(&self, body: Bytes, cancellation: CancellationToken) -> Result<RawModelResponse>;
    /// Asks the provider which models it lists (`GET /models`) and returns its answer as it comes, with the provider's own status. The bearer
    /// token and the private CA of the adapter apply as they do to [`Self::stream_raw`].
    async fn list_models_raw(&self) -> Result<RawModelResponse>;
    fn cancel(&self, cancellation: &CancellationToken) {
        cancellation.cancel();
    }
}

#[derive(Clone)]
pub struct OpenAiCompatibleModelAdapter {
    client: reqwest::Client,
    base_url: String,
    model_id: String,
    bearer_token: Option<String>,
}

impl fmt::Debug for OpenAiCompatibleModelAdapter {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OpenAiCompatibleModelAdapter")
            .field("base_url", &self.base_url)
            .field("model_id", &self.model_id)
            .field("bearer_token", &"<redacted>")
            .finish()
    }
}

impl OpenAiCompatibleModelAdapter {
    pub fn new(config: OpenAiModelConfig) -> Result<Self> {
        if config.base_url.trim().is_empty() || config.model_id.trim().is_empty() {
            return Err(Error::InvalidInput(
                "OpenAI-compatible base_url and model_id are required".into(),
            ));
        }
        let mut builder = reqwest::Client::builder();
        if let Some(timeout) = config.request_timeout {
            builder = builder.timeout(timeout);
        }
        if let Some(timeout) = config.connect_timeout {
            builder = builder.connect_timeout(timeout);
        }
        if let Some(timeout) = config.read_timeout {
            builder = builder.read_timeout(timeout);
        }
        if let Some(pem) = config.private_ca_pem.as_deref() {
            let certificate = reqwest::Certificate::from_pem(pem).map_err(|error| {
                Error::InvalidInput(format!("invalid private model CA certificate: {error}"))
            })?;
            builder = builder.add_root_certificate(certificate);
        }
        let client = builder
            .build()
            .map_err(|error| Error::Unavailable(format!("model HTTP client: {error}")))?;
        Ok(Self {
            client,
            base_url: config.base_url.trim_end_matches('/').to_owned(),
            model_id: config.model_id,
            bearer_token: config.bearer_token,
        })
    }

    fn completions_url(&self) -> String {
        format!("{}/chat/completions", self.base_url)
    }

    async fn send_stream_request(&self, mut request: ModelRequest) -> Result<reqwest::Response> {
        request.model = self.model_id.clone();
        request.stream = true;
        let mut builder = self
            .client
            .post(self.completions_url())
            .header(CONTENT_TYPE, "application/json")
            .header("accept", "text/event-stream")
            .json(&request);
        if let Some(token) = &self.bearer_token {
            builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
        }
        let response = builder
            .send()
            .await
            .map_err(|error| Error::Unavailable(format!("model request transport: {error}")))?;
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let body = response
                .text()
                .await
                .unwrap_or_else(|_| "<unreadable response>".into());
            return Err(Error::Other(format!(
                "openai-compatible {}: HTTP {status}: {}",
                classify_http_status(status).as_str(),
                truncate(&body)
            )));
        }
        Ok(response)
    }

    async fn readiness_probe(&self) -> Result<ModelReadiness> {
        let mut request = ModelRequest::user("Call the readiness tool exactly once.");
        request.tools = vec![ModelTool {
            kind: "function".into(),
            function: ModelFunctionDefinition {
                name: "mvp_readiness_probe".into(),
                description: Some("Probe only; do not access external systems.".into()),
                parameters: json!({"type":"object","properties":{},"additionalProperties":false}),
            },
        }];
        request.tool_choice = Some(ModelToolChoice::Function {
            kind: "function".into(),
            function: ModelToolChoiceFunction {
                name: "mvp_readiness_probe".into(),
            },
        });
        request.max_tokens = Some(1);
        let cancellation = CancellationToken::new();
        let mut stream = self.stream_chat(request, cancellation).await?;
        let mut saw_tool_call = false;
        let mut saw_done = false;
        let mut usage_reporting = false;
        while let Some(event) = stream.next().await {
            match event? {
                ModelEvent::ToolCallDelta { .. } => saw_tool_call = true,
                ModelEvent::Usage(_) => usage_reporting = true,
                ModelEvent::Done { .. } => saw_done = true,
                ModelEvent::TextDelta(_) => {}
            }
        }
        if saw_tool_call && saw_done {
            Ok(ModelReadiness::Ready {
                model_id: self.model_id.clone(),
                streaming: true,
                tool_calls: true,
                cancellation: true,
                usage_reporting,
            })
        } else {
            Ok(ModelReadiness::NotReady { reason: "capability probe did not produce a streamed correlated tool call and terminal event".into() })
        }
    }
}

#[async_trait]
impl ModelAdapter for OpenAiCompatibleModelAdapter {
    fn name(&self) -> &str {
        "openai-compatible"
    }

    async fn readiness(&self) -> Result<ModelReadiness> {
        self.readiness_probe().await
    }

    async fn stream_chat(
        &self,
        request: ModelRequest,
        cancellation: CancellationToken,
    ) -> Result<ModelStream> {
        request.validate(&self.model_id)?;
        let response = self.send_stream_request(request).await?;
        let mut body = response.bytes_stream();
        let stream = stream! {
            let mut buffer = String::new();
            'stream: loop {
                let chunk = tokio::select! {
                    _ = cancellation.cancelled() => {
                        yield Err(Error::Other(format!("openai-compatible {}", ModelErrorKind::Cancelled.as_str())));
                        break 'stream;
                    }
                    chunk = body.next() => chunk,
                };
                match chunk {
                    Some(Ok(bytes)) => {
                        buffer.push_str(&String::from_utf8_lossy(&bytes));
                        for event in drain_sse_events(&mut buffer) {
                            match parse_sse_event(&event) {
                                Ok(event) => yield Ok(event),
                                Err(error) => {
                                    yield Err(error);
                                    break 'stream;
                                }
                            }
                        }
                    }
                    Some(Err(error)) => {
                        yield Err(Error::Unavailable(format!("model stream transport: {error}")));
                        break;
                    }
                    None => break,
                }
            }
            if !buffer.trim().is_empty() {
                yield parse_sse_event(buffer.trim());
            }
        };
        Ok(Box::pin(stream))
    }

    async fn stream_raw(&self, body: Bytes, cancellation: CancellationToken) -> Result<RawModelResponse> {
        let mut builder = self.client.post(self.completions_url()).header(CONTENT_TYPE, "application/json").body(body);
        if let Some(token) = &self.bearer_token {
            builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
        }
        let response = tokio::select! {
            _ = cancellation.cancelled() => {
                return Err(Error::Other(format!("openai-compatible {}", ModelErrorKind::Cancelled.as_str())));
            }
            response = builder.send() => response,
        }
        .map_err(|error| Error::Unavailable(format!("model request transport: {error}")))?;
        let status = response.status().as_u16();
        let content_type = response.headers().get(CONTENT_TYPE).and_then(|value| value.to_str().ok()).map(str::to_owned);
        let mut upstream = response.bytes_stream();
        let body: RawModelBody = Box::pin(stream! {
            loop {
                let next = tokio::select! {
                    _ = cancellation.cancelled() => {
                        yield Err(Error::Other(format!("openai-compatible {}", ModelErrorKind::Cancelled.as_str())));
                        break;
                    }
                    next = upstream.next() => next,
                };
                match next {
                    Some(Ok(bytes)) => yield Ok(bytes),
                    Some(Err(error)) => {
                        yield Err(Error::Unavailable(format!("model stream transport: {error}")));
                        break;
                    }
                    None => break,
                }
            }
        });
        Ok(RawModelResponse { status, content_type, body })
    }

    async fn list_models_raw(&self) -> Result<RawModelResponse> {
        let mut builder = self.client.get(format!("{}/models", self.base_url));
        if let Some(token) = &self.bearer_token {
            builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
        }
        let response = builder.send().await.map_err(|error| Error::Unavailable(format!("model request transport: {error}")))?;
        let status = response.status().as_u16();
        let content_type = response.headers().get(CONTENT_TYPE).and_then(|value| value.to_str().ok()).map(str::to_owned);
        let mut upstream = response.bytes_stream();
        let body: RawModelBody = Box::pin(stream! {
            while let Some(next) = upstream.next().await {
                match next {
                    Ok(bytes) => yield Ok(bytes),
                    Err(error) => {
                        yield Err(Error::Unavailable(format!("model stream transport: {error}")));
                        break;
                    }
                }
            }
        });
        Ok(RawModelResponse { status, content_type, body })
    }
}

fn drain_sse_events(buffer: &mut String) -> Vec<String> {
    *buffer = buffer.replace('\r', "");
    let mut events = Vec::new();
    while let Some(end) = buffer.find("\n\n") {
        events.push(buffer[..end].to_owned());
        buffer.drain(..end + 2);
    }
    events
}

fn parse_sse_event(event: &str) -> Result<ModelEvent> {
    let data = event
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("\n");
    if data == "[DONE]" {
        return Ok(ModelEvent::Done {
            finish_reason: None,
        });
    }
    let value: Value = serde_json::from_str(&data).map_err(|error| {
        Error::Other(format!(
            "openai-compatible {}: invalid SSE JSON: {error}",
            ModelErrorKind::Protocol.as_str()
        ))
    })?;
    if let Some(error) = value.get("error") {
        return Err(Error::Other(format!(
            "openai-compatible {}: {error}",
            ModelErrorKind::Protocol.as_str()
        )));
    }
    if let Some(usage) = value.get("usage") {
        return Ok(ModelEvent::Usage(ModelUsage {
            input_tokens: usage.get("prompt_tokens").and_then(Value::as_u64),
            output_tokens: usage.get("completion_tokens").and_then(Value::as_u64),
            total_tokens: usage.get("total_tokens").and_then(Value::as_u64),
        }));
    }
    let choice = value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .ok_or_else(|| {
            Error::Other(format!(
                "openai-compatible {}: missing choices",
                ModelErrorKind::Protocol.as_str()
            ))
        })?;
    if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
        return Ok(ModelEvent::Done {
            finish_reason: Some(reason.to_owned()),
        });
    }
    let delta = choice.get("delta").unwrap_or(&Value::Null);
    if let Some(content) = delta.get("content").and_then(Value::as_str) {
        return Ok(ModelEvent::TextDelta(content.to_owned()));
    }
    if let Some(tool_call) = delta
        .get("tool_calls")
        .and_then(Value::as_array)
        .and_then(|calls| calls.first())
    {
        let function = tool_call.get("function").unwrap_or(&Value::Null);
        return Ok(ModelEvent::ToolCallDelta {
            index: tool_call
                .get("index")
                .and_then(Value::as_u64)
                .unwrap_or_default() as u32,
            id: tool_call
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            name: function
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_owned),
            arguments_delta: function
                .get("arguments")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        });
    }
    Err(Error::Other(format!(
        "openai-compatible {}: unsupported stream event",
        ModelErrorKind::Protocol.as_str()
    )))
}

fn truncate(value: &str) -> String {
    const MAX: usize = 512;
    value.chars().take(MAX).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, body::Body, http::StatusCode, response::Response, routing::post};
    use futures_util::StreamExt;
    use std::convert::Infallible;
    use tokio::net::TcpListener;
    use tokio::time::{Duration as TokioDuration, sleep};

    async fn endpoint(body: &'static str, status: StatusCode) -> String {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || async move {
                Response::builder()
                    .status(status)
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(body))
                    .unwrap()
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{address}/v1")
    }

    #[tokio::test]
    async fn real_bound_endpoint_preserves_correlated_tool_call_and_unknown_usage() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"get_repo_tree\",\"arguments\":\"{\\\"path\\\":\\\"src\\\"}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let adapter = OpenAiCompatibleModelAdapter::new(OpenAiModelConfig::new(
            endpoint(body, StatusCode::OK).await,
            "sonnet",
            Some("secret-token".into()),
        ))
        .unwrap();
        let mut stream = adapter
            .stream_chat(ModelRequest::user("call a tool"), CancellationToken::new())
            .await
            .unwrap();
        let mut events = Vec::new();
        while let Some(event) = stream.next().await {
            events.push(event.unwrap());
        }
        assert!(events.iter().any(|event| matches!(event, ModelEvent::ToolCallDelta { id: Some(id), name: Some(name), .. } if id == "call_1" && name == "get_repo_tree")));
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ModelEvent::Done { .. }))
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, ModelEvent::Usage(_))),
            "missing usage must remain unknown"
        );
    }

    #[tokio::test]
    async fn cancellation_stops_a_live_stream_without_a_fixed_orchestration_timeout() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                let stream = async_stream::stream! {
                    sleep(TokioDuration::from_secs(30)).await;
                    yield Ok::<_, Infallible>("data: [DONE]\n\n".to_owned());
                };
                Response::builder()
                    .status(StatusCode::OK)
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from_stream(stream))
                    .unwrap()
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let adapter = OpenAiCompatibleModelAdapter::new(OpenAiModelConfig::new(
            format!("http://{address}/v1"),
            "sonnet",
            None,
        ))
        .unwrap();
        let cancellation = CancellationToken::new();
        let mut stream = adapter
            .stream_chat(ModelRequest::user("wait"), cancellation.clone())
            .await
            .unwrap();
        cancellation.cancel();
        assert!(
            matches!(stream.next().await, Some(Err(Error::Other(message))) if message.contains("cancelled"))
        );
    }

    #[test]
    fn status_mapping_and_debug_redact_credentials() {
        assert_eq!(classify_http_status(401), ModelErrorKind::Authentication);
        assert_eq!(classify_http_status(429), ModelErrorKind::RateLimited);
        assert_eq!(classify_http_status(503), ModelErrorKind::Unavailable);
        let config = OpenAiModelConfig::new(
            "https://models.internal/v1",
            "sonnet",
            Some("secret-token".into()),
        );
        assert!(!format!("{config:?}").contains("secret-token"));
        assert!(OpenAiCompatibleModelAdapter::new(config).is_ok());
    }
}
