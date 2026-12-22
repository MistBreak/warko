//! Bring-your-own-provider: run the Warp agent loop against your own model endpoint.
//!
//! Warp normally posts every turn to its own server, which owns the model call. This
//! crate replaces that hop with a local provider adapter: it replays the conversation
//! from the protobuf request, calls the configured endpoint directly, and emits the same
//! `ResponseEvent` stream the server would have produced. Everything downstream - the
//! transcript, permissions, diff review and the local tool executors - is unchanged.

pub mod config;
pub mod error;
pub mod events;
pub mod history;
pub mod prompt;
pub mod provider;
pub mod tools;
pub mod types;

pub use config::{ByopConfig, ProviderKind, ThinkingConfig};
pub use error::Error;
use futures::StreamExt as _;
use warp_multi_agent_api as api;

/// Stream of multi-agent response events, the same shape the official client produces.
pub type EventStream = futures::stream::BoxStream<'static, Result<api::ResponseEvent, Error>>;

/// Whether a turn should be served locally instead of by the official gateway.
pub fn is_enabled() -> bool {
    ByopConfig::load().is_usable()
}

/// Runs one turn against the configured provider, reading config from disk.
pub fn generate(request: api::Request) -> EventStream {
    generate_with_config(request, ByopConfig::load())
}

/// Runs one turn against an explicit configuration.
pub fn generate_with_config(request: api::Request, config: ByopConfig) -> EventStream {
    let stream = async_stream::stream! {
        let mut builder = events::EventBuilder::new(&request, config.model.clone());

        yield Ok(builder.init());
        if let Some(event) = builder.create_task_if_needed() {
            yield Ok(event);
        }

        // Passive suggestions are not a conversational turn; answering them with a full
        // model call would be wasteful and the client does not render them as a turn.
        if is_passive_suggestion_request(&request) {
            yield Ok(builder.finish(None, None));
            return;
        }

        if let Some(event) = builder.model_used() {
            yield Ok(event);
        }

        let supported_tools = request
            .settings
            .as_ref()
            .map(|settings| settings.supported_tools.clone())
            .unwrap_or_default();
        let (tool_defs, mcp_index) =
            tools::tool_definitions(&supported_tools, request.mcp_context.as_ref());

        let messages = history::build_messages(&request, &mcp_index);
        let prompt_context = history::prompt_context(&request);
        let system = prompt::render_system_prompt(&config, &prompt_context, &tool_defs);

        let chat_request = types::ChatRequest {
            model: config.model.clone(),
            system,
            messages,
            tools: tool_defs,
        };

        let mut provider_stream = match provider::stream(&config, &chat_request).await {
            Ok(stream) => stream,
            Err(err) => {
                yield Ok(builder.finish(None, Some(err.to_string())));
                return;
            }
        };

        let mut usage: Option<types::Usage> = None;
        let mut unknown_tool: Option<String> = None;

        while let Some(event) = provider_stream.next().await {
            match event {
                Ok(types::StreamEvent::TextDelta(delta)) => {
                    if let Some(event) = builder.close_reasoning() {
                        yield Ok(event);
                    }
                    if let Some(event) = builder.text(&delta) {
                        yield Ok(event);
                    }
                }
                Ok(types::StreamEvent::ReasoningDelta(delta)) => {
                    if let Some(event) = builder.reasoning(&delta) {
                        yield Ok(event);
                    }
                }
                Ok(types::StreamEvent::ToolCall(call)) => {
                    if let Some(event) = builder.close_reasoning() {
                        yield Ok(event);
                    }
                    match tools::build_tool_call(call.id, &call.name, &call.arguments, &mcp_index)
                    {
                        Some(proto_call) => yield Ok(builder.tool_call(proto_call)),
                        None => {
                            unknown_tool = Some(format!(
                                "the model called an unavailable tool: {}",
                                call.name
                            ));
                            break;
                        }
                    }
                }
                Ok(types::StreamEvent::Usage(reported)) => usage = Some(reported),
                Err(err) => {
                    yield Ok(builder.finish(usage, Some(err.to_string())));
                    return;
                }
            }
        }

        if let Some(event) = builder.close_reasoning() {
            yield Ok(event);
        }
        yield Ok(builder.finish(usage, unknown_tool));
    };

    stream.boxed()
}

fn is_passive_suggestion_request(request: &api::Request) -> bool {
    request.input.as_ref().is_some_and(|input| {
        matches!(
            input.r#type,
            Some(api::request::input::Type::GeneratePassiveSuggestions(_))
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passive_suggestions_short_circuit() {
        let request = api::Request {
            input: Some(api::request::Input {
                r#type: Some(api::request::input::Type::GeneratePassiveSuggestions(
                    Default::default(),
                )),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(is_passive_suggestion_request(&request));

        let config = ByopConfig {
            enabled: true,
            model: "test".to_owned(),
            base_url: "http://127.0.0.1:1/v1".to_owned(),
            provider: ProviderKind::Ollama,
            ..Default::default()
        };

        let events: Vec<_> =
            futures::executor::block_on(generate_with_config(request, config).collect::<Vec<_>>());
        // init, create-task (the request carries no tasks) and finished
        assert_eq!(events.len(), 3);
        assert!(events.iter().all(Result::is_ok));
    }
}
