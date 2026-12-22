//! Provider-neutral chat types.
//!
//! Every provider adapter converts its own wire format into these types, and
//! `events.rs` converts them into Warp's multi-agent protobuf events. Keeping this
//! middle layer small is what lets one agent loop talk to OpenAI-compatible endpoints,
//! Anthropic, Gemini, DeepSeek and local Ollama/LM Studio servers alike.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

/// A tool invocation requested by the model.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolCallRequest {
    /// Provider-assigned id, round-tripped back with the tool result.
    pub id: String,
    /// Tool name as advertised to the model (see `tools.rs`).
    pub name: String,
    /// Parsed JSON arguments.
    pub arguments: Value,
}

/// One message of the conversation in provider-neutral form.
#[derive(Clone, Debug, Default)]
pub struct ChatMessage {
    pub role: Option<Role>,
    /// Plain text content. Empty for assistant messages that only carry tool calls.
    pub text: String,
    /// Thinking / reasoning content, when the provider exposes it.
    pub reasoning: Option<String>,
    /// Tool calls issued by an assistant message.
    pub tool_calls: Vec<ToolCallRequest>,
    /// Set for `Role::Tool` messages: the call this result answers.
    pub tool_call_id: Option<String>,
    /// Set for `Role::Tool` messages: the tool name, for providers that want it.
    pub tool_name: Option<String>,
}

impl ChatMessage {
    pub fn system(text: impl Into<String>) -> Self {
        Self {
            role: Some(Role::System),
            text: text.into(),
            ..Default::default()
        }
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: Some(Role::User),
            text: text.into(),
            ..Default::default()
        }
    }

    pub fn assistant(text: impl Into<String>) -> Self {
        Self {
            role: Some(Role::Assistant),
            text: text.into(),
            ..Default::default()
        }
    }

    pub fn tool_result(
        tool_call_id: impl Into<String>,
        tool_name: Option<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            role: Some(Role::Tool),
            text: text.into(),
            tool_call_id: Some(tool_call_id.into()),
            tool_name,
            ..Default::default()
        }
    }
}

/// A tool advertised to the model, in JSON-schema form.
#[derive(Clone, Debug, Serialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    /// JSON Schema object describing the arguments.
    pub parameters: Value,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub cache_read_tokens: u32,
    pub cache_write_tokens: u32,
}

/// A single event of a streaming completion.
#[derive(Clone, Debug)]
pub enum StreamEvent {
    /// Visible assistant text.
    TextDelta(String),
    /// Thinking / reasoning text.
    ReasoningDelta(String),
    /// A fully assembled tool call.
    ToolCall(ToolCallRequest),
    /// Token accounting reported by the provider.
    Usage(Usage),
}

/// A complete request handed to a provider adapter.
#[derive(Clone, Debug)]
pub struct ChatRequest {
    pub model: String,
    pub system: String,
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<ToolDefinition>,
}
