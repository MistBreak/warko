//! OpenAI chat-completions adapter.
//!
//! Covers OpenAI itself plus every OpenAI-compatible endpoint: OpenRouter, vLLM, LiteLLM,
//! OneAPI and other relays, DeepSeek (including reasoning_content), and local Ollama /
//! LM Studio servers.

use std::collections::{BTreeMap, VecDeque};

use futures::StreamExt as _;
use futures::stream::BoxStream;
use serde_json::{Value, json};

use crate::config::ByopConfig;
use crate::error::Error;
use crate::types::{ChatMessage, ChatRequest, Role, StreamEvent, ToolCallRequest, Usage};

pub async fn stream(
    config: &ByopConfig,
    request: &ChatRequest,
) -> Result<BoxStream<'static, Result<StreamEvent, Error>>, Error> {
    let client = super::http_client()?;
    let base = config.normalized_base_url();
    let url = if base.ends_with("/chat/completions") {
        base
    } else {
        format!("{base}/chat/completions")
    };

    let mut response = send(client, config, &url, &build_body(config, request, true)).await?;
    if response.status() == reqwest::StatusCode::BAD_REQUEST {
        // Some relays reject unknown request fields; retry once without the usage option.
        let text = response.text().await.unwrap_or_default();
        if text.contains("stream_options") {
            response = send(client, config, &url, &build_body(config, request, false)).await?;
        } else {
            return Err(Error::Provider(format!("HTTP 400: {}", truncate(&text))));
        }
    }
    if !response.status().is_success() {
        return Err(super::provider_error(response).await);
    }

    let is_sse = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("text/event-stream"));

    if is_sse {
        Ok(parse_stream(super::sse_data(response)).boxed())
    } else {
        let value = super::json_body(response).await?;
        let events = parse_completion(&value)?;
        Ok(futures::stream::iter(events.into_iter().map(Ok)).boxed())
    }
}

async fn send(
    client: &reqwest::Client,
    config: &ByopConfig,
    url: &str,
    body: &Value,
) -> Result<reqwest::Response, Error> {
    let mut builder = client
        .post(url)
        .timeout(super::request_timeout(config))
        .json(body);
    if !config.api_key.trim().is_empty() {
        builder = builder.bearer_auth(config.api_key.trim());
    }
    for (name, value) in &config.extra_headers {
        builder = builder.header(name, value);
    }
    builder
        .send()
        .await
        .map_err(|err| Error::Http(err.to_string()))
}

fn build_body(config: &ByopConfig, request: &ChatRequest, include_usage: bool) -> Value {
    let mut body = json!({
        "model": request.model,
        "messages": to_messages(&request.system, &request.messages),
        "stream": true,
    });

    if include_usage {
        body["stream_options"] = json!({"include_usage": true});
    }
    if !request.tools.is_empty() {
        body["tools"] = Value::Array(
            request
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": tool.name,
                            "description": tool.description,
                            "parameters": tool.parameters,
                        },
                    })
                })
                .collect(),
        );
        body["tool_choice"] = json!("auto");
    }
    if let Some(max_tokens) = config.max_tokens {
        body["max_tokens"] = json!(max_tokens);
    }
    if let Some(temperature) = config.temperature {
        body["temperature"] = json!(temperature);
    }
    if config.thinking.enabled
        && let Some(effort) = config.thinking.effort.as_ref()
    {
        body["reasoning_effort"] = json!(effort);
    }

    body
}

/// Converts the neutral conversation into OpenAI chat messages.
pub(crate) fn to_messages(system: &str, messages: &[ChatMessage]) -> Vec<Value> {
    let mut out = Vec::with_capacity(messages.len() + 1);

    if !system.trim().is_empty() {
        out.push(json!({"role": "system", "content": system}));
    }

    for message in messages {
        match message.role {
            Some(Role::System) => out.push(json!({"role": "system", "content": message.text})),
            Some(Role::User) => out.push(json!({"role": "user", "content": message.text})),
            Some(Role::Tool) => out.push(json!({
                "role": "tool",
                "tool_call_id": message.tool_call_id.clone().unwrap_or_default(),
                "content": message.text,
            })),
            Some(Role::Assistant) | None => {
                let mut value = json!({"role": "assistant"});
                value["content"] = if message.text.is_empty() {
                    Value::Null
                } else {
                    Value::String(message.text.clone())
                };
                if let Some(reasoning) = message.reasoning.as_ref()
                    && !reasoning.is_empty()
                {
                    value["reasoning_content"] = json!(reasoning);
                }
                if !message.tool_calls.is_empty() {
                    value["tool_calls"] = Value::Array(
                        message
                            .tool_calls
                            .iter()
                            .map(|call| {
                                json!({
                                    "id": call.id,
                                    "type": "function",
                                    "function": {
                                        "name": call.name,
                                        "arguments": call.arguments.to_string(),
                                    },
                                })
                            })
                            .collect(),
                    );
                }
                out.push(value);
            }
        }
    }

    out
}

#[derive(Default)]
struct PartialToolCall {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Default)]
struct StreamState {
    tool_calls: BTreeMap<u64, PartialToolCall>,
    usage: Option<Usage>,
    pending: VecDeque<StreamEvent>,
    finished: bool,
}

fn parse_stream(
    data: BoxStream<'static, Result<String, Error>>,
) -> BoxStream<'static, Result<StreamEvent, Error>> {
    futures::stream::unfold(
        (data, StreamState::default()),
        |(mut data, mut state)| async move {
            loop {
                if let Some(event) = state.pending.pop_front() {
                    return Some((Ok(event), (data, state)));
                }
                if state.finished {
                    return None;
                }

                match data.next().await {
                    Some(Ok(payload)) => {
                        if let Err(err) = handle_chunk(&payload, &mut state) {
                            return Some((Err(err), (data, state)));
                        }
                    }
                    Some(Err(err)) => return Some((Err(err), (data, state))),
                    None => {
                        state.finished = true;
                        flush_tool_calls(&mut state);
                        if let Some(usage) = state.usage.take() {
                            state.pending.push_back(StreamEvent::Usage(usage));
                        }
                    }
                }
            }
        },
    )
    .boxed()
}

fn handle_chunk(payload: &str, state: &mut StreamState) -> Result<(), Error> {
    let value: Value = serde_json::from_str(payload)
        .map_err(|err| Error::Protocol(format!("invalid stream chunk: {err}")))?;

    if let Some(error) = value.get("error").filter(|error| !error.is_null()) {
        return Err(Error::Provider(error.to_string()));
    }

    if let Some(usage) = value.get("usage").filter(|usage| !usage.is_null()) {
        state.usage = Some(parse_usage(usage));
    }

    let Some(choice) = value.get("choices").and_then(|choices| choices.get(0)) else {
        return Ok(());
    };
    let delta = choice.get("delta").unwrap_or(&Value::Null);

    if let Some(text) = delta.get("content").and_then(Value::as_str)
        && !text.is_empty()
    {
        state
            .pending
            .push_back(StreamEvent::TextDelta(text.to_owned()));
    }

    // DeepSeek exposes thinking as reasoning_content; OpenRouter and vLLM use reasoning.
    for key in ["reasoning_content", "reasoning"] {
        if let Some(reasoning) = delta.get(key).and_then(Value::as_str)
            && !reasoning.is_empty()
        {
            state
                .pending
                .push_back(StreamEvent::ReasoningDelta(reasoning.to_owned()));
        }
    }

    if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
        for call in calls {
            let index = call.get("index").and_then(Value::as_u64).unwrap_or(0);
            let entry = state.tool_calls.entry(index).or_default();
            if let Some(id) = call.get("id").and_then(Value::as_str)
                && !id.is_empty()
            {
                entry.id = id.to_owned();
            }
            let function = call.get("function").unwrap_or(&Value::Null);
            if let Some(name) = function.get("name").and_then(Value::as_str) {
                entry.name.push_str(name);
            }
            if let Some(arguments) = function.get("arguments").and_then(Value::as_str) {
                entry.arguments.push_str(arguments);
            }
        }
    }

    Ok(())
}

fn flush_tool_calls(state: &mut StreamState) {
    let calls = std::mem::take(&mut state.tool_calls);
    for (index, partial) in calls {
        if partial.name.is_empty() {
            continue;
        }
        state
            .pending
            .push_back(StreamEvent::ToolCall(ToolCallRequest {
                id: if partial.id.is_empty() {
                    format!("call_{index}")
                } else {
                    partial.id
                },
                name: partial.name,
                arguments: parse_arguments(&partial.arguments),
            }));
    }
}

/// Parses a complete (non-streaming) chat completion.
pub(crate) fn parse_completion(value: &Value) -> Result<Vec<StreamEvent>, Error> {
    if let Some(error) = value.get("error").filter(|error| !error.is_null()) {
        return Err(Error::Provider(error.to_string()));
    }

    let choice = value
        .get("choices")
        .and_then(|choices| choices.get(0))
        .ok_or_else(|| Error::Protocol("response contains no choices".to_owned()))?;
    let message = choice.get("message").unwrap_or(choice);

    let mut events = Vec::new();
    for key in ["reasoning_content", "reasoning"] {
        if let Some(reasoning) = message.get(key).and_then(Value::as_str)
            && !reasoning.is_empty()
        {
            events.push(StreamEvent::ReasoningDelta(reasoning.to_owned()));
        }
    }
    if let Some(text) = message.get("content").and_then(Value::as_str)
        && !text.is_empty()
    {
        events.push(StreamEvent::TextDelta(text.to_owned()));
    }
    if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
        for (index, call) in calls.iter().enumerate() {
            let function = call.get("function").unwrap_or(&Value::Null);
            let name = function
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if name.is_empty() {
                continue;
            }
            events.push(StreamEvent::ToolCall(ToolCallRequest {
                id: call
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("call_{index}")),
                name,
                arguments: parse_arguments(
                    function
                        .get("arguments")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                ),
            }));
        }
    }
    if let Some(usage) = value.get("usage").filter(|usage| !usage.is_null()) {
        events.push(StreamEvent::Usage(parse_usage(usage)));
    }

    Ok(events)
}

fn parse_arguments(raw: &str) -> Value {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return json!({});
    }
    serde_json::from_str(trimmed).unwrap_or_else(|_| Value::String(trimmed.to_owned()))
}

pub(crate) fn parse_usage(usage: &Value) -> Usage {
    let number = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0) as u32;
    Usage {
        input_tokens: number("prompt_tokens"),
        output_tokens: number("completion_tokens"),
        cache_read_tokens: usage
            .get("prompt_tokens_details")
            .and_then(|details| details.get("cached_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        cache_write_tokens: 0,
    }
}

fn truncate(text: &str) -> String {
    text.chars().take(2000).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_include_system_and_tool_calls() {
        let messages = vec![
            ChatMessage::user("hi"),
            ChatMessage {
                role: Some(Role::Assistant),
                text: String::new(),
                tool_calls: vec![ToolCallRequest {
                    id: "call_1".to_owned(),
                    name: "run_shell_command".to_owned(),
                    arguments: json!({"command": "ls"}),
                }],
                ..Default::default()
            },
            ChatMessage::tool_result("call_1", None, "a.rs"),
        ];

        let converted = to_messages("be brief", &messages);
        assert_eq!(converted.len(), 4);
        assert_eq!(converted[0]["role"], "system");
        assert_eq!(
            converted[2]["tool_calls"][0]["function"]["name"],
            "run_shell_command"
        );
        assert_eq!(converted[3]["role"], "tool");
        assert_eq!(converted[3]["tool_call_id"], "call_1");
    }

    #[test]
    fn chunk_parsing_accumulates_tool_calls() {
        let mut state = StreamState::default();
        handle_chunk(r#"{"choices":[{"delta":{"content":"Hel"}}]}"#, &mut state).expect("chunk");
        handle_chunk(
            r#"{"choices":[{"delta":{"reasoning_content":"thinking"}}]}"#,
            &mut state,
        )
        .expect("chunk");
        handle_chunk(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"grep","arguments":"{\"queries\":"}}]}}]}"#,
            &mut state,
        )
        .expect("chunk");
        handle_chunk(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"[\"x\"]}"}}]}}],"usage":{"prompt_tokens":3,"completion_tokens":4}}"#,
            &mut state,
        )
        .expect("chunk");

        assert_eq!(state.pending.len(), 2);
        assert!(matches!(state.pending[0], StreamEvent::TextDelta(_)));

        flush_tool_calls(&mut state);
        let tool_call = state
            .pending
            .iter()
            .find_map(|event| match event {
                StreamEvent::ToolCall(call) => Some(call.clone()),
                _ => None,
            })
            .expect("tool call");
        assert_eq!(tool_call.name, "grep");
        assert_eq!(tool_call.arguments["queries"][0], "x");
        assert_eq!(state.usage.expect("usage").input_tokens, 3);
    }

    #[test]
    fn non_streaming_completion_is_parsed() {
        let value = json!({
            "choices": [{"message": {
                "content": "done",
                "tool_calls": [{"id": "c1", "function": {"name": "grep", "arguments": "{\"queries\":[\"x\"]}"}}]
            }}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 2}
        });
        let events = parse_completion(&value).expect("events");
        assert_eq!(events.len(), 3);
    }

    #[test]
    fn provider_errors_surface() {
        let mut state = StreamState::default();
        let error = handle_chunk(r#"{"error":{"message":"bad key"}}"#, &mut state);
        assert!(error.is_err());
    }
}
