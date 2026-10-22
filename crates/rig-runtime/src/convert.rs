//! The platform's message format (`ModelMessage`, the OpenAI chat shape) and Rig's messages, one into the other (decision D2 of the
//! `agent-runtime` change: a checkpoint keeps the platform's format, never a Rig object).
//!
//! A platform tool message does not name its tool, a Rig tool result does: the name is read from the assistant message that made the call.

use adapter_contracts::{ModelFunctionCall, ModelMessage, ModelRole, ModelToolCall};
use rig_core::message::{AssistantContent, AssistantMessage, CallId, Message, ToolName, ToolResultContent, UserContent};
use std::collections::HashMap;

/// What the converter cannot carry over, with the message it stopped at.
#[derive(Debug, Eq, PartialEq)]
pub struct ConvertError(pub String);

impl std::fmt::Display for ConvertError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

impl std::error::Error for ConvertError {}

fn tool_name(name: &str) -> Result<ToolName, ConvertError> {
    ToolName::new(name).map_err(|_| ConvertError(format!("{name:?} is not a tool name Rig accepts")))
}

/// The platform's messages as Rig's, in order. A system message is the agent's preamble in Rig, not a message of the history, so it is refused.
pub fn to_rig(messages: &[ModelMessage]) -> Result<Vec<Message>, ConvertError> {
    let mut names: HashMap<&str, &str> = HashMap::new();
    let mut converted = Vec::with_capacity(messages.len());
    for (index, message) in messages.iter().enumerate() {
        converted.push(match message.role {
            ModelRole::System => return Err(ConvertError(format!("message {index} is a system message; Rig keeps it as the preamble of the agent"))),
            ModelRole::User => Message::user(message.content.clone().unwrap_or_default()),
            ModelRole::Assistant => {
                let mut content = Vec::new();
                if let Some(text) = message.content.as_deref().filter(|text| !text.is_empty()) {
                    content.push(AssistantContent::text(text));
                }
                for call in &message.tool_calls {
                    names.insert(call.id.as_str(), call.function.name.as_str());
                    let arguments: serde_json::Value = serde_json::from_str(&call.function.arguments)
                        .map_err(|error| ConvertError(format!("message {index}: the arguments of call {} are not JSON: {error}", call.id)))?;
                    content.push(AssistantContent::tool_call(call.id.as_str(), tool_name(&call.function.name)?, arguments));
                }
                Message::Assistant(AssistantMessage::new(content))
            }
            ModelRole::Tool => {
                let id = message.tool_call_id.as_deref().ok_or_else(|| ConvertError(format!("message {index} is a tool message without tool_call_id")))?;
                let name = names.get(id).ok_or_else(|| ConvertError(format!("message {index} answers call {id}, which no earlier assistant message made")))?;
                Message::tool_result(CallId::from_wire(id), tool_name(name)?, message.content.clone().unwrap_or_default())
            }
        });
    }
    Ok(converted)
}

/// Rig's messages as the platform's.
pub fn from_rig(messages: &[Message]) -> Vec<ModelMessage> {
    messages.iter().map(from_rig_message).collect()
}

fn from_rig_message(message: &Message) -> ModelMessage {
    match message {
        Message::User { content } => {
            if let Some(UserContent::ToolResult(result)) = content.iter().find(|part| matches!(part, UserContent::ToolResult(_))) {
                let text = result
                    .content
                    .iter()
                    .map(|part| match part {
                        ToolResultContent::Text(text) => text.text().to_string(),
                        ToolResultContent::Json { value } => value.to_string(),
                        _ => String::new(),
                    })
                    .collect::<String>();
                return ModelMessage { role: ModelRole::Tool, content: Some(text), tool_calls: Vec::new(), tool_call_id: Some(result.call.wire().to_string()) };
            }
            let text = content
                .iter()
                .filter_map(|part| match part {
                    UserContent::Text(text) => Some(text.text().to_string()),
                    _ => None,
                })
                .collect::<String>();
            ModelMessage::user(text)
        }
        Message::Assistant(assistant) => {
            let text: String = assistant
                .content
                .iter()
                .filter_map(|part| match part {
                    AssistantContent::Text(text) => Some(text.text().to_string()),
                    _ => None,
                })
                .collect();
            let tool_calls: Vec<ModelToolCall> = assistant
                .tool_calls()
                .map(|call| ModelToolCall {
                    id: call.id.wire().to_string(),
                    kind: "function".to_owned(),
                    function: ModelFunctionCall { name: call.function.name.as_str().to_owned(), arguments: call.function.arguments_value().to_string() },
                })
                .collect();
            ModelMessage { role: ModelRole::Assistant, content: (!text.is_empty()).then_some(text), tool_calls, tool_call_id: None }
        }
        _ => ModelMessage::user(String::new()),
    }
}
