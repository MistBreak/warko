//! Google Gemini adapter.
//!
//! Uses the native generateContent protocol, including function calling and thought
//! parts, rather than an OpenAI compatibility shim.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};

use futures::StreamExt as _;
use futures::stream::BoxStream;
use serde_json::{Value, json};

use crate::config::ByopConfig;
use crate::error::Error;
use crate::types::{ChatMessage, ChatRequest, Role, StreamEvent, ToolCallRequest, Usage};

const MAX_CACHED_SIGNATURES: usize = 2048;

fn thought_signatures() -> &'static Mutex<HashMap<String, String>> {
    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn remember_thought_signature(call_id: &str, signature: &str) {
    if signature.is_empty() {
        return;
    }
    if let Ok(mut map) = thought_signatures().lock() {
        if map.len() >= MAX_CACHED_SIGNATURES {
            map.clear();
        }
        map.insert(call_id.to_owned(), signature.to_owned());
    }
}

fn recall_thought_signature(call_id: &str) -> Option<String> {
    thought_signatures()
        .lock()
        .ok()
        .and_then(|map| map.get(call_id).cloned())
}

pub async fn stream(
    config: &ByopConfig,
    request: &ChatRequest,
) -> Result<BoxStream<'static, Result<StreamEvent, Error>>, Error> {
    let client = super::http_client()?;
    let raw_base = config.normalized_base_url();
    let base = raw_base.strip_suffix("/v1beta").unwrap_or(&raw_base);
    let url = format!(
        "{base}/v1beta/models/{}:streamGenerateContent?alt=sse",
        request.model
    );

    let mut builder = client
        .post(url)
        .timeout(super::request_timeout(config))
        .header("content-type", "application/json");
    if !config.api_key.trim().is_empty() {
        builder = builder.header("x-goog-api-key", config.api_key.trim());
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
        let events = parse_response(&value)?;
        Ok(futures::stream::iter(events.into_iter().map(Ok)).boxed())
    }
}

fn build_body(config: &ByopConfig, request: &ChatRequest) -> Value {
    let mut body = json!({
        "contents": to_contents(&request.messages),
    });

    if !request.system.trim().is_empty() {
        body["systemInstruction"] = json!({"parts": [{"text": request.system}]});
    }

    if !request.tools.is_empty() {
        let declarations: Vec<Value> = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": sanitize_schema(&tool.parameters),
                })
            })
            .collect();
        body["tools"] = json!([{"functionDeclarations": declarations}]);
    }

    let mut generation = serde_json::Map::new();
    if let Some(max_tokens) = config.max_tokens {
        generation.insert("maxOutputTokens".to_owned(), json!(max_tokens));
    }
    if let Some(temperature) = config.temperature {
        generation.insert("temperature".to_owned(), json!(temperature));
    }
    if config.thinking.enabled {
        // Gemini 2.5 exposes thinking as a thinking budget.
        if let Some(budget) = config.thinking.budget_tokens {
            generation.insert(
                "thinkingConfig".to_owned(),
                json!({"includeThoughts": true, "thinkingBudget": budget}),
            );
        } else {
            generation.insert(
                "thinkingConfig".to_owned(),
                json!({"includeThoughts": true}),
            );
        }
    }
    if !generation.is_empty() {
        body["generationConfig"] = Value::Object(generation);
    }

    body
}

/// Converts the neutral conversation into Gemini contents.
///
/// Gemini has only user and model roles: tool results are functionResponse parts in a
/// user turn, and adjacent same-role turns are merged.
fn to_contents(messages: &[ChatMessage]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();

    let mut push_parts = |role: &str, parts: Vec<Value>| {
        if parts.is_empty() {
            return;
        }
        if let Some(last) = out.last_mut()
            && last["role"] == role
            && let Some(existing) = last["parts"].as_array_mut()
        {
            existing.extend(parts);
            return;
        }
        out.push(json!({"role": role, "parts": parts}));
    };

    for message in messages {
        match message.role {
            Some(Role::Tool) => {
                let name = message
                    .tool_name
                    .clone()
                    .unwrap_or_else(|| "tool".to_owned());
                push_parts(
                    "user",
                    vec![json!({
                        "functionResponse": {
                            "name": name,
                            "response": {"result": message.text},
                        }
                    })],
                );
            }
            Some(Role::User) | Some(Role::System) => {
                push_parts("user", vec![json!({"text": message.text})]);
            }
            Some(Role::Assistant) | None => {
                let mut parts = Vec::new();
                if !message.text.is_empty() {
                    parts.push(json!({"text": message.text}));
                }
                for call in &message.tool_calls {
                    let mut part = json!({
                        "functionCall": {
                            "name": call.name,
                            "args": call.arguments,
                        }
                    });
                    if let Some(sig) = recall_thought_signature(&call.id) {
                        part["thoughtSignature"] = Value::String(sig);
                    }
                    parts.push(part);
                }
                push_parts("model", parts);
            }
        }
    }

    out
}

/// Gemini rejects a few JSON Schema keywords that OpenAI-compatible APIs accept.
fn sanitize_schema(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, item) in map {
                if key == "additionalProperties" || key == "$schema" {
                    continue;
                }
                out.insert(key.clone(), sanitize_schema(item));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sanitize_schema).collect()),
        other => other.clone(),
    }
}

#[derive(Default)]
struct StreamState {
    pending: VecDeque<StreamEvent>,
    usage: Option<Usage>,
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
        .map_err(|err| Error::Protocol(format!("invalid Gemini chunk: {err}")))?;
    let events = parse_response(&value)?;
    for event in events {
        match event {
            StreamEvent::Usage(usage) => state.usage = Some(usage),
            other => state.pending.push_back(other),
        }
    }
    Ok(())
}

/// Parses one Gemini generateContent response (streaming chunk or full response).
fn parse_response(value: &Value) -> Result<Vec<StreamEvent>, Error> {
    if let Some(error) = value.get("error").filter(|error| !error.is_null()) {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        return Err(Error::Provider(message.to_owned()));
    }

    let mut events = Vec::new();

    if let Some(candidates) = value.get("candidates").and_then(Value::as_array) {
        for candidate in candidates {
            let Some(parts) = candidate
                .get("content")
                .and_then(|content| content.get("parts"))
                .and_then(Value::as_array)
            else {
                continue;
            };

            for part in parts {
                if let Some(call) = part.get("functionCall") {
                    let name = call
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    if name.is_empty() {
                        continue;
                    }
                    let id = format!("call_{}", uuid::Uuid::new_v4());
                    if let Some(sig) = part
                        .get("thoughtSignature")
                        .or_else(|| part.get("thought_signature"))
                        .and_then(Value::as_str)
                    {
                        remember_thought_signature(&id, sig);
                    }
                    events.push(StreamEvent::ToolCall(ToolCallRequest {
                        // Gemini does not assign call ids; the client only needs uniqueness.
                        id,
                        name,
                        arguments: call.get("args").cloned().unwrap_or_else(|| json!({})),
                    }));
                    continue;
                }

                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    if text.is_empty() {
                        continue;
                    }
                    if part.get("thought").and_then(Value::as_bool) == Some(true) {
                        events.push(StreamEvent::ReasoningDelta(text.to_owned()));
                    } else {
                        events.push(StreamEvent::TextDelta(text.to_owned()));
                    }
                }
            }
        }
    }

    if let Some(usage) = value.get("usageMetadata") {
        let number = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0) as u32;
        events.push(StreamEvent::Usage(Usage {
            input_tokens: number("promptTokenCount"),
            output_tokens: number("candidatesTokenCount"),
            cache_read_tokens: number("cachedContentTokenCount"),
            cache_write_tokens: 0,
        }));
    }

    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_results_become_function_responses() {
        let messages = vec![
            ChatMessage::user("hi"),
            ChatMessage {
                role: Some(Role::Assistant),
                text: String::new(),
                tool_calls: vec![ToolCallRequest {
                    id: "call_1".to_owned(),
                    name: "grep".to_owned(),
                    arguments: json!({"queries": ["x"]}),
                }],
                ..Default::default()
            },
            ChatMessage::tool_result("call_1", Some("grep".to_owned()), "found"),
        ];

        let contents = to_contents(&messages);
        assert_eq!(contents.len(), 3);
        assert_eq!(contents[1]["role"], "model");
        assert_eq!(contents[1]["parts"][0]["functionCall"]["name"], "grep");
        assert_eq!(contents[2]["role"], "user");
        assert_eq!(contents[2]["parts"][0]["functionResponse"]["name"], "grep");
    }

    #[test]
    fn schema_is_sanitized() {
        let schema = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {"a": {"type": "string", "additionalProperties": false}}
        });
        let sanitized = sanitize_schema(&schema);
        assert!(sanitized.get("additionalProperties").is_none());
        assert!(
            sanitized["properties"]["a"]
                .get("additionalProperties")
                .is_none()
        );
    }

    #[test]
    fn chunk_with_function_call_is_parsed() {
        let value = json!({
            "candidates": [{"content": {"parts": [
                {"text": "thinking", "thought": true},
                {"text": "hello"},
                {"functionCall": {"name": "grep", "args": {"queries": ["x"]}}}
            ]}}],
            "usageMetadata": {"promptTokenCount": 3, "candidatesTokenCount": 4}
        });
        let events = parse_response(&value).expect("events");
        assert_eq!(events.len(), 4);
        assert!(matches!(events[0], StreamEvent::ReasoningDelta(_)));
        assert!(matches!(events[1], StreamEvent::TextDelta(_)));
        assert!(matches!(events[2], StreamEvent::ToolCall(_)));
    }

    #[test]
    fn errors_surface() {
        let value = json!({"error": {"message": "api key not valid"}});
        assert!(parse_response(&value).is_err());
    }

    #[test]
    fn thought_signature_round_trips_across_turns() {
        let value = json!({
            "candidates": [{"content": {"parts": [
                {
                    "functionCall": {"name": "grep", "args": {"queries": ["x"]}},
                    "thoughtSignature": "sig_abc123"
                }
            ]}}]
        });
        let events = parse_response(&value).expect("events");
        let Some(StreamEvent::ToolCall(call)) = events.first() else {
            panic!("expected tool call");
        };
        let contents = to_contents(&[
            ChatMessage::user("hi"),
            ChatMessage {
                role: Some(Role::Assistant),
                tool_calls: vec![call.clone()],
                ..Default::default()
            },
        ]);
        assert_eq!(
            contents[1]["parts"][0]["thoughtSignature"],
            Value::String("sig_abc123".to_owned())
        );
    }
}
