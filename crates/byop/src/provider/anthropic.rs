//! Anthropic Messages API adapter (Claude).
//!
//! Speaks the native Messages protocol rather than an OpenAI shim, so extended
//! thinking, tool use and prompt caching all work as Anthropic defines them.

use std::collections::{BTreeMap, VecDeque};

use futures::StreamExt as _;
use futures::stream::BoxStream;
use serde_json::{Value, json};

use crate::config::ByopConfig;
use crate::error::Error;
use crate::types::{ChatMessage, ChatRequest, Role, StreamEvent, ToolCallRequest, Usage};

const DEFAULT_MAX_TOKENS: u32 = 8192;

pub async fn stream(
    config: &ByopConfig,
    request: &ChatRequest,
) -> Result<BoxStream<'static, Result<StreamEvent, Error>>, Error> {
    let client = super::http_client()?;
    let base = config.normalized_base_url();
    let url = if base.ends_with("/messages") {
        base
    } else if base.ends_with("/v1") {
        format!("{base}/messages")
    } else {
        format!("{base}/v1/messages")
    };

    let mut builder = client
        .post(url)
        .timeout(super::request_timeout(config))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json");
    if !config.api_key.trim().is_empty() {
        builder = builder.header("x-api-key", config.api_key.trim());
    }
    for (name, value) in &config.extra_headers {
        builder = builder.header(name, value);
    }

    let response = builder
        .json(&build_body(config, request))
        .send()
        .await
        .map_err(|err| Error::Http(err.to_string()))?;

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
        let events = parse_message(&value)?;
        Ok(futures::stream::iter(events.into_iter().map(Ok)).boxed())
    }
}

fn build_body(config: &ByopConfig, request: &ChatRequest) -> Value {
    let mut max_tokens = config.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS);

    let mut body = json!({
        "model": request.model,
        "max_tokens": max_tokens,
        "messages": to_messages(&request.messages, config.thinking.enabled),
        "stream": true,
    });

    if !request.system.trim().is_empty() {
        body["system"] = json!(request.system);
    }

    if !request.tools.is_empty() {
        body["tools"] = Value::Array(
            request
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "name": tool.name,
                        "description": tool.description,
                        "input_schema": tool.parameters,
                    })
                })
                .collect(),
        );
    }

    if config.thinking.enabled {
        if let Some(budget) = config.thinking.budget_tokens {
            // Anthropic requires max_tokens to exceed the thinking budget.
            if max_tokens <= budget {
                max_tokens = budget + 1024;
            }
            body["max_tokens"] = json!(max_tokens);
            body["thinking"] = json!({"type": "enabled", "budget_tokens": budget});
        }
    } else if let Some(temperature) = config.temperature {
        body["temperature"] = json!(temperature);
    }

    body
}

/// Converts the neutral conversation into Anthropic messages.
///
/// Anthropic wants alternating user/assistant turns, tool results inside a user turn,
/// and no system role in the message list, so adjacent same-role turns are merged.
fn to_messages(messages: &[ChatMessage], thinking_enabled: bool) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();

    let mut push_blocks = |role: &str, blocks: Vec<Value>| {
        if blocks.is_empty() {
            return;
        }
        if let Some(last) = out.last_mut()
            && last["role"] == role
            && let Some(content) = last["content"].as_array_mut()
        {
            content.extend(blocks);
            return;
        }
        out.push(json!({"role": role, "content": blocks}));
    };

    for message in messages {
        match message.role {
            Some(Role::Tool) => {
                let mut blocks = vec![json!({
                    "type": "tool_result",
                    "tool_use_id": message.tool_call_id.clone().unwrap_or_default(),
                    "content": message.text,
                })];
                if let Some(name) = message.tool_name.as_ref() {
                    blocks[0]["name"] = json!(name);
                }
                push_blocks("user", blocks);
            }
            Some(Role::User) | Some(Role::System) => {
                push_blocks("user", vec![json!({"type": "text", "text": message.text})]);
            }
            Some(Role::Assistant) | None => {
                let mut blocks = Vec::new();
                if thinking_enabled
                    && let Some(reasoning) = message.reasoning.as_ref()
                    && !reasoning.is_empty()
                {
                    blocks.push(json!({"type": "thinking", "thinking": reasoning}));
                }
                if !message.text.is_empty() {
                    blocks.push(json!({"type": "text", "text": message.text}));
                }
                for call in &message.tool_calls {
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": call.id,
                        "name": call.name,
                        "input": call.arguments,
                    }));
                }
                push_blocks("assistant", blocks);
            }
        }
    }

    out
}

#[derive(Default)]
struct Block {
    kind: String,
    id: String,
    name: String,
    json: String,
}

#[derive(Default)]
struct StreamState {
    blocks: BTreeMap<u64, Block>,
    usage: Usage,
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
                        if let Err(err) = handle_event(&payload, &mut state) {
                            return Some((Err(err), (data, state)));
                        }
                    }
                    Some(Err(err)) => return Some((Err(err), (data, state))),
                    None => {
                        state.finished = true;
                        if state.usage.input_tokens > 0 || state.usage.output_tokens > 0 {
                            state.pending.push_back(StreamEvent::Usage(state.usage));
                        }
                    }
                }
            }
        },
    )
    .boxed()
}

fn handle_event(payload: &str, state: &mut StreamState) -> Result<(), Error> {
    let value: Value = serde_json::from_str(payload)
        .map_err(|err| Error::Protocol(format!("invalid Anthropic event: {err}")))?;

    match value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "error" => {
            let message = value
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            return Err(Error::Provider(message.to_owned()));
        }
        "message_start" => {
            if let Some(usage) = value
                .get("message")
                .and_then(|message| message.get("usage"))
            {
                merge_usage(&mut state.usage, usage);
            }
        }
        "content_block_start" => {
            let index = value.get("index").and_then(Value::as_u64).unwrap_or(0);
            let block = value.get("content_block").unwrap_or(&Value::Null);
            let entry = state.blocks.entry(index).or_default();
            entry.kind = block
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            entry.id = block
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            entry.name = block
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
        }
        "content_block_delta" => {
            let index = value.get("index").and_then(Value::as_u64).unwrap_or(0);
            let delta = value.get("delta").unwrap_or(&Value::Null);
            match delta
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default()
            {
                "text_delta" => {
                    if let Some(text) = delta.get("text").and_then(Value::as_str)
                        && !text.is_empty()
                    {
                        state
                            .pending
                            .push_back(StreamEvent::TextDelta(text.to_owned()));
                    }
                }
                "thinking_delta" => {
                    if let Some(text) = delta.get("thinking").and_then(Value::as_str)
                        && !text.is_empty()
                    {
                        state
                            .pending
                            .push_back(StreamEvent::ReasoningDelta(text.to_owned()));
                    }
                }
                "input_json_delta" => {
                    if let Some(partial) = delta.get("partial_json").and_then(Value::as_str) {
                        state
                            .blocks
                            .entry(index)
                            .or_default()
                            .json
                            .push_str(partial);
                    }
                }
                _ => {}
            }
        }
        "content_block_stop" => {
            let index = value.get("index").and_then(Value::as_u64).unwrap_or(0);
            if let Some(block) = state.blocks.remove(&index)
                && block.kind == "tool_use"
                && !block.name.is_empty()
            {
                state
                    .pending
                    .push_back(StreamEvent::ToolCall(ToolCallRequest {
                        id: if block.id.is_empty() {
                            format!("call_{index}")
                        } else {
                            block.id
                        },
                        name: block.name,
                        arguments: parse_arguments(&block.json),
                    }));
            }
        }
        "message_delta" => {
            if let Some(usage) = value.get("usage") {
                merge_usage(&mut state.usage, usage);
            }
        }
        _ => {}
    }

    Ok(())
}

/// Parses a complete (non-streaming) Anthropic message.
fn parse_message(value: &Value) -> Result<Vec<StreamEvent>, Error> {
    if value.get("type").and_then(Value::as_str) == Some("error") {
        let message = value
            .get("error")
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        return Err(Error::Provider(message.to_owned()));
    }

    let mut events = Vec::new();
    let content = value
        .get("content")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::Protocol("Anthropic response has no content".to_owned()))?;

    for (index, block) in content.iter().enumerate() {
        match block
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "text" => {
                if let Some(text) = block.get("text").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    events.push(StreamEvent::TextDelta(text.to_owned()));
                }
            }
            "thinking" => {
                if let Some(text) = block.get("thinking").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    events.push(StreamEvent::ReasoningDelta(text.to_owned()));
                }
            }
            "tool_use" => {
                let name = block
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if name.is_empty() {
                    continue;
                }
                events.push(StreamEvent::ToolCall(ToolCallRequest {
                    id: block
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("call_{index}")),
                    name,
                    arguments: block.get("input").cloned().unwrap_or_else(|| json!({})),
                }));
            }
            _ => {}
        }
    }

    if let Some(usage) = value.get("usage") {
        let mut parsed = Usage::default();
        merge_usage(&mut parsed, usage);
        events.push(StreamEvent::Usage(parsed));
    }

    Ok(events)
}

fn merge_usage(usage: &mut Usage, value: &Value) {
    let number = |key: &str| value.get(key).and_then(Value::as_u64).unwrap_or(0) as u32;
    if let Some(input) = value.get("input_tokens").and_then(Value::as_u64) {
        usage.input_tokens = input as u32;
    }
    if let Some(output) = value.get("output_tokens").and_then(Value::as_u64) {
        usage.output_tokens = output as u32;
    }
    usage.cache_read_tokens = number("cache_read_input_tokens");
    usage.cache_write_tokens = number("cache_creation_input_tokens");
}

fn parse_arguments(raw: &str) -> Value {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return json!({});
    }
    serde_json::from_str(trimmed).unwrap_or_else(|_| Value::String(trimmed.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_results_go_into_a_user_turn() {
        let messages = vec![
            ChatMessage::user("list files"),
            ChatMessage {
                role: Some(Role::Assistant),
                text: String::new(),
                tool_calls: vec![ToolCallRequest {
                    id: "toolu_1".to_owned(),
                    name: "run_shell_command".to_owned(),
                    arguments: json!({"command": "ls"}),
                }],
                ..Default::default()
            },
            ChatMessage::tool_result("toolu_1", None, "a.rs"),
        ];

        let converted = to_messages(&messages, false);
        assert_eq!(converted.len(), 3);
        assert_eq!(converted[1]["role"], "assistant");
        assert_eq!(converted[1]["content"][0]["type"], "tool_use");
        assert_eq!(converted[2]["role"], "user");
        assert_eq!(converted[2]["content"][0]["type"], "tool_result");
        assert_eq!(converted[2]["content"][0]["tool_use_id"], "toolu_1");
    }

    #[test]
    fn adjacent_turns_are_merged() {
        let messages = vec![ChatMessage::user("one"), ChatMessage::user("two")];
        let converted = to_messages(&messages, false);
        assert_eq!(converted.len(), 1);
        assert_eq!(converted[0]["content"].as_array().expect("blocks").len(), 2);
    }

    #[test]
    fn stream_events_are_assembled() {
        let mut state = StreamState::default();
        handle_event(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":11}}}"#,
            &mut state,
        )
        .expect("start");
        handle_event(
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"text"}}"#,
            &mut state,
        )
        .expect("block start");
        handle_event(
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hi"}}"#,
            &mut state,
        )
        .expect("text delta");
        handle_event(
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"grep"}}"#,
            &mut state,
        )
        .expect("tool start");
        handle_event(
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"queries\":[\"x\"]}"}}"#,
            &mut state,
        )
        .expect("json delta");
        handle_event(r#"{"type":"content_block_stop","index":1}"#, &mut state).expect("stop");

        let events: Vec<_> = state.pending.iter().cloned().collect();
        assert!(matches!(events[0], StreamEvent::TextDelta(_)));
        let Some(StreamEvent::ToolCall(call)) = events.get(1) else {
            panic!("expected a tool call");
        };
        assert_eq!(call.name, "grep");
        assert_eq!(call.arguments["queries"][0], "x");
        assert_eq!(state.usage.input_tokens, 11);
    }

    #[test]
    fn api_errors_surface() {
        let mut state = StreamState::default();
        let error = handle_event(
            r#"{"type":"error","error":{"message":"overloaded"}}"#,
            &mut state,
        );
        assert!(error.is_err());
    }

    #[test]
    fn non_streaming_message_is_parsed() {
        let value = json!({
            "content": [
                {"type": "thinking", "thinking": "hmm"},
                {"type": "text", "text": "hello"},
                {"type": "tool_use", "id": "toolu_1", "name": "grep", "input": {"queries": ["x"]}}
            ],
            "usage": {"input_tokens": 5, "output_tokens": 7}
        });
        let events = parse_message(&value).expect("events");
        assert_eq!(events.len(), 4);
    }
}
