//! Incremental Server-Sent Events and OpenAI Chat Completions stream decoder.
//!
//! Both the admission probe and managed worker consume this type so that
//! transport framing and streamed tool-call assembly cannot drift apart.

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamError {
    InvalidUtf8,
    MalformedEvent,
    ProviderError { code: Option<String> },
    DataAfterDone,
    MissingDone,
    InvalidToolArguments { index: usize },
    /// The provider stopped the response at its output limit (`finish_reason: "length"`) while a tool call was still
    /// incomplete. The arguments are cut short, not malformed: raising the response limit is the remedy.
    TruncatedToolArguments { index: usize },
}

impl fmt::Display for StreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUtf8 => f.write_str("stream contains invalid UTF-8"),
            Self::MalformedEvent => f.write_str("stream contains a malformed JSON event"),
            Self::ProviderError { code: Some(code) } => {
                write!(f, "provider returned an in-stream error (code {code})")
            }
            Self::ProviderError { code: None } => {
                f.write_str("provider returned an in-stream error")
            }
            Self::DataAfterDone => f.write_str("stream contains data after its completion marker"),
            Self::MissingDone => f.write_str("stream ended without its completion marker"),
            Self::InvalidToolArguments { index } => {
                write!(
                    f,
                    "tool call {index} has incomplete or invalid JSON arguments"
                )
            }
            Self::TruncatedToolArguments { index } => {
                write!(
                    f,
                    "tool call {index} was cut off by the provider's output limit (finish_reason length)"
                )
            }
        }
    }
}

impl std::error::Error for StreamError {}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StreamedToolCall {
    pub index: usize,
    pub id: String,
    pub name: String,
    /// Providers normally stream JSON arguments as text fragments. A small
    /// number send an already structured object; preserve that without
    /// serializing and reparsing it at the transport boundary.
    pub arguments_text: String,
    pub structured_arguments: Option<Value>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChatCompletionStream {
    pub content: String,
    pub tool_calls: Vec<StreamedToolCall>,
    pub usage: Option<Value>,
    pub finish_reason: Option<String>,
    pub refusal: bool,
    pub frame_count: usize,
    pub choice_count: usize,
    pub delta_fields: BTreeSet<String>,
    pub reasoning_chars: usize,
    pub tool_call_fragments: usize,
}

#[derive(Default)]
pub struct ChatCompletionDecoder {
    line: Vec<u8>,
    data_lines: Vec<String>,
    calls: BTreeMap<usize, StreamedToolCall>,
    output: ChatCompletionStream,
    done: bool,
}

impl ChatCompletionDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed any byte fragment; boundaries may split UTF-8 characters, SSE
    /// lines, or JSON values. Events are only decoded once a full line arrives.
    pub fn push(&mut self, bytes: &[u8]) -> Result<(), StreamError> {
        for byte in bytes {
            if *byte == b'\n' {
                self.consume_line()?;
            } else {
                self.line.push(*byte);
            }
        }
        Ok(())
    }

    /// Finish the transport and return a normalized response. Chat Completions
    /// streams must carry their explicit [DONE] marker; a socket close alone
    /// is not proof that the last tool-call arguments were complete.
    pub fn finish(mut self) -> Result<ChatCompletionStream, StreamError> {
        if !self.line.is_empty() {
            self.consume_line()?;
        }
        self.dispatch_event()?;
        if !self.done {
            return Err(StreamError::MissingDone);
        }
        let cut_short = self.output.finish_reason.as_deref() == Some("length");
        let invalid = |index: usize| {
            if cut_short {
                StreamError::TruncatedToolArguments { index }
            } else {
                StreamError::InvalidToolArguments { index }
            }
        };
        for (index, call) in &self.calls {
            if call.id.is_empty() || call.name.is_empty() {
                return Err(invalid(*index));
            }
            if call.structured_arguments.is_none()
                && serde_json::from_str::<Value>(&call.arguments_text).is_err()
            {
                return Err(invalid(*index));
            }
        }
        self.output.tool_calls = self.calls.into_values().collect();
        Ok(self.output)
    }

    fn consume_line(&mut self) -> Result<(), StreamError> {
        if self.line.last() == Some(&b'\r') {
            self.line.pop();
        }
        let line = std::str::from_utf8(&self.line).map_err(|_| StreamError::InvalidUtf8)?;
        let line = line.to_owned();
        self.line.clear();
        if line.is_empty() {
            return self.dispatch_event();
        }
        if line.starts_with(':') || self.done {
            if self.done && !line.starts_with(':') {
                return Err(StreamError::DataAfterDone);
            }
            return Ok(());
        }
        if let Some((field, value)) = line.split_once(':')
            && field == "data"
        {
            self.data_lines
                .push(value.strip_prefix(' ').unwrap_or(value).to_owned());
        }
        Ok(())
    }

    fn dispatch_event(&mut self) -> Result<(), StreamError> {
        if self.data_lines.is_empty() {
            return Ok(());
        }
        let data = self.data_lines.join("\n");
        self.data_lines.clear();
        if data == "[DONE]" {
            self.done = true;
            return Ok(());
        }
        if self.done {
            return Err(StreamError::DataAfterDone);
        }
        let frame: Value = serde_json::from_str(&data).map_err(|_| StreamError::MalformedEvent)?;
        if let Some(error) = frame.get("error") {
            let code = error
                .get("code")
                .and_then(|value| {
                    value
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| Some(value.to_string()))
                })
                .map(|value| value.chars().take(80).collect());
            return Err(StreamError::ProviderError { code });
        }
        self.output.frame_count += 1;
        if let Some(usage) = frame.get("usage").filter(|value| !value.is_null()) {
            self.output.usage = Some(usage.clone());
        }
        for choice in frame
            .get("choices")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            self.output.choice_count += 1;
            let delta = &choice["delta"];
            if let Some(fields) = delta.as_object() {
                self.output.delta_fields.extend(fields.keys().cloned());
            }
            if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                self.output.finish_reason = Some(reason.to_owned());
            }
            if let Some(content) = delta.get("content").and_then(Value::as_str) {
                self.output.content.push_str(content);
            }
            for field in ["reasoning", "reasoning_content"] {
                if let Some(reasoning) = delta.get(field).and_then(Value::as_str) {
                    self.output.reasoning_chars += reasoning.chars().count();
                }
            }
            self.output.refusal |= delta
                .get("refusal")
                .is_some_and(|value| !value.is_null() && value != "");
            for fragment in delta
                .get("tool_calls")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                self.output.tool_call_fragments += 1;
                let index = fragment.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let call = self.calls.entry(index).or_insert_with(|| StreamedToolCall {
                    index,
                    ..StreamedToolCall::default()
                });
                if let Some(id) = fragment.get("id").and_then(Value::as_str) {
                    call.id.push_str(id);
                }
                if let Some(function) = fragment.get("function") {
                    if let Some(name) = function.get("name").and_then(Value::as_str) {
                        call.name.push_str(name);
                    }
                    if let Some(arguments) =
                        function.get("arguments").filter(|value| !value.is_null())
                    {
                        match arguments {
                            Value::String(text) => call.arguments_text.push_str(text),
                            Value::Object(_) => call.structured_arguments = Some(arguments.clone()),
                            _ => return Err(StreamError::MalformedEvent),
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn assembles_tool_calls_and_metadata_across_arbitrary_byte_boundaries() {
        let first = json!({"choices":[{"delta":{"content":"привет","tool_calls":[{"index":0,"id":"call-1","function":{"name":"submit_","arguments":"{\"x\":\""}}]}}]}).to_string();
        let second = json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"proposal","arguments":"привет\"}"}}]},"finish_reason":"tool_calls"}]}).to_string();
        let usage = json!({"choices":[],"usage":{"total_tokens":17}}).to_string();
        let body = format!("data: {first}\n\ndata: {second}\n\ndata: {usage}\n\ndata: [DONE]\n\n");
        let bytes = body.as_bytes();
        let mut decoder = ChatCompletionDecoder::new();
        for chunk in bytes.chunks(3) {
            decoder.push(chunk).unwrap();
        }
        let decoded = decoder.finish().unwrap();
        assert_eq!(decoded.content, "привет");
        assert_eq!(decoded.finish_reason.as_deref(), Some("tool_calls"));
        assert_eq!(decoded.usage, Some(json!({"total_tokens":17})));
        assert_eq!(decoded.tool_calls[0].id, "call-1");
        assert_eq!(decoded.tool_calls[0].name, "submit_proposal");
        assert_eq!(decoded.tool_calls[0].arguments_text, "{\"x\":\"привет\"}");
        assert_eq!(decoded.reasoning_chars, 0);
    }

    #[test]
    fn surfaces_provider_errors_inside_successful_sse() {
        let mut decoder = ChatCompletionDecoder::new();
        assert_eq!(
            decoder.push(b"data: {\"error\":{\"code\":429,\"message\":\"not copied\"}}\n\n"),
            Err(StreamError::ProviderError {
                code: Some("429".into())
            })
        );
    }

    #[test]
    fn malformed_json_and_missing_done_are_not_empty_successes() {
        let mut malformed = ChatCompletionDecoder::new();
        assert_eq!(
            malformed.push(b"data: not-json\n\n"),
            Err(StreamError::MalformedEvent)
        );

        let mut incomplete = ChatCompletionDecoder::new();
        incomplete.push(b"data: {\"choices\":[]}\n\n").unwrap();
        assert_eq!(incomplete.finish().unwrap_err(), StreamError::MissingDone);
    }

    /// REQ-PLW-021: a tool call cut off by the provider's output limit is told apart from arguments that are broken
    /// for no stated reason; the first is cured by a higher response limit, the second is not.
    #[test]
    fn a_tool_call_cut_off_by_the_length_limit_is_not_unexplained_invalid_json() {
        let call = |reason: &str| {
            let event = json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call-1","function":{"name":"submit_proposal","arguments":"{\"files\":[{\"path\":\"a"}}]},"finish_reason":reason}]}).to_string();
            let mut decoder = ChatCompletionDecoder::new();
            decoder.push(format!("data: {event}\n\ndata: [DONE]\n\n").as_bytes()).unwrap();
            decoder.finish().unwrap_err()
        };
        assert_eq!(call("length"), StreamError::TruncatedToolArguments { index: 0 });
        assert_eq!(call("tool_calls"), StreamError::InvalidToolArguments { index: 0 });
        assert_eq!(call("stop"), StreamError::InvalidToolArguments { index: 0 });
    }
}
