//! Turns provider-neutral stream events into Warp multi-agent protobuf events.
//!
//! The client only ever sees `ResponseEvent`s, so emitting a well-formed stream here is
//! what keeps the existing UI, transcript, permission model and tool executors working
//! unchanged against a local provider.

use prost_types::{Duration, FieldMask, Timestamp};
use uuid::Uuid;
use warp_multi_agent_api as api;

use crate::types::Usage;

const AGENT_OUTPUT_TEXT_PATH: &str = "agent_output.text";
const AGENT_REASONING_TEXT_PATH: &str = "agent_reasoning.reasoning";
const AGENT_REASONING_FINISHED_PATH: &str = "agent_reasoning.finished_duration";

/// Builds the `ResponseEvent` stream for one turn.
pub struct EventBuilder {
    task_id: String,
    request_id: String,
    conversation_id: String,
    run_id: String,
    model_id: String,
    needs_task: bool,
    /// Message id of the currently open visible-text message.
    open_output: Option<String>,
    /// Message id of the currently open reasoning message.
    open_reasoning: Option<String>,
    reasoning_started_at: instant::Instant,
    model_used_emitted: bool,
}

impl EventBuilder {
    pub fn new(request: &api::Request, model_id: impl Into<String>) -> Self {
        let tasks = request
            .task_context
            .as_ref()
            .map(|context| context.tasks.as_slice())
            .unwrap_or(&[]);

        let (task_id, needs_task) = match tasks.last() {
            Some(task) => (task.id.clone(), false),
            None => (Uuid::new_v4().to_string(), true),
        };

        let metadata = request.metadata.as_ref();
        let conversation_id = metadata
            .map(|m| m.conversation_id.clone())
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let run_id = metadata
            .map(|m| m.ambient_agent_task_id.clone())
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| Uuid::new_v4().to_string());

        Self {
            task_id,
            request_id: Uuid::new_v4().to_string(),
            conversation_id,
            run_id,
            model_id: model_id.into(),
            needs_task,
            open_output: None,
            open_reasoning: None,
            reasoning_started_at: instant::Instant::now(),
            model_used_emitted: false,
        }
    }

    pub fn task_id(&self) -> &str {
        &self.task_id
    }

    /// First event of every stream.
    pub fn init(&self) -> api::ResponseEvent {
        response_event(api::response_event::Type::Init(
            api::response_event::StreamInit {
                conversation_id: self.conversation_id.clone(),
                request_id: self.request_id.clone(),
                run_id: self.run_id.clone(),
            },
        ))
    }

    /// Creates the task when the conversation has none yet.
    pub fn create_task_if_needed(&mut self) -> Option<api::ResponseEvent> {
        if !self.needs_task {
            return None;
        }
        self.needs_task = false;
        Some(client_actions(vec![
            api::client_action::Action::CreateTask(api::client_action::CreateTask {
                task: Some(api::Task {
                    id: self.task_id.clone(),
                    ..Default::default()
                }),
            }),
        ]))
    }

    /// Records which model produced the turn.
    pub fn model_used(&mut self) -> Option<api::ResponseEvent> {
        if self.model_used_emitted {
            return None;
        }
        self.model_used_emitted = true;
        let message = self.new_message(api::message::Message::ModelUsed(api::message::ModelUsed {
            model_id: self.model_id.clone(),
            model_display_name: self.model_id.clone(),
            is_fallback: false,
            ..Default::default()
        }));
        Some(self.add_messages(vec![message]))
    }

    /// Streams visible assistant text.
    pub fn text(&mut self, delta: &str) -> Option<api::ResponseEvent> {
        if delta.is_empty() {
            return None;
        }
        if let Some(message_id) = self.open_output.clone() {
            return Some(self.append(
                message_id,
                api::message::Message::AgentOutput(api::message::AgentOutput {
                    text: delta.to_owned(),
                }),
                AGENT_OUTPUT_TEXT_PATH,
            ));
        }
        let message = self.new_message(api::message::Message::AgentOutput(
            api::message::AgentOutput {
                text: delta.to_owned(),
            },
        ));
        self.open_output = Some(message.id.clone());
        Some(self.add_messages(vec![message]))
    }

    /// Streams thinking / reasoning text.
    pub fn reasoning(&mut self, delta: &str) -> Option<api::ResponseEvent> {
        if delta.is_empty() {
            return None;
        }
        if let Some(message_id) = self.open_reasoning.clone() {
            return Some(self.append(
                message_id,
                api::message::Message::AgentReasoning(api::message::AgentReasoning {
                    reasoning: delta.to_owned(),
                    finished_duration: None,
                }),
                AGENT_REASONING_TEXT_PATH,
            ));
        }
        // A new reasoning block starts a new visible-text block.
        self.open_output = None;
        let message = self.new_message(api::message::Message::AgentReasoning(
            api::message::AgentReasoning {
                reasoning: delta.to_owned(),
                finished_duration: None,
            },
        ));
        self.open_reasoning = Some(message.id.clone());
        self.reasoning_started_at = instant::Instant::now();
        Some(self.add_messages(vec![message]))
    }

    /// Marks the open reasoning block as finished.
    pub fn close_reasoning(&mut self) -> Option<api::ResponseEvent> {
        let message_id = self.open_reasoning.take()?;
        let elapsed = self.reasoning_started_at.elapsed();
        let message = api::Message {
            id: message_id,
            task_id: self.task_id.clone(),
            request_id: self.request_id.clone(),
            message: Some(api::message::Message::AgentReasoning(
                api::message::AgentReasoning {
                    reasoning: String::new(),
                    finished_duration: Some(Duration {
                        seconds: elapsed.as_secs() as i64,
                        nanos: elapsed.subsec_nanos() as i32,
                    }),
                },
            )),
            ..Default::default()
        };
        Some(client_actions(vec![
            api::client_action::Action::UpdateTaskMessage(api::client_action::UpdateTaskMessage {
                task_id: self.task_id.clone(),
                message: Some(message),
                mask: Some(FieldMask {
                    paths: vec![AGENT_REASONING_FINISHED_PATH.to_owned()],
                }),
            }),
        ]))
    }

    /// Emits a tool call for the client to execute.
    pub fn tool_call(&mut self, call: api::message::ToolCall) -> api::ResponseEvent {
        self.open_output = None;
        let message = self.new_message(api::message::Message::ToolCall(call));
        self.add_messages(vec![message])
    }

    /// Final event of every stream.
    pub fn finish(&self, usage: Option<Usage>, error: Option<String>) -> api::ResponseEvent {
        let reason = match error {
            Some(message) => api::response_event::stream_finished::Reason::InternalError(
                api::response_event::stream_finished::InternalError { message },
            ),
            None => api::response_event::stream_finished::Reason::Done(
                api::response_event::stream_finished::Done {},
            ),
        };

        let token_usage = usage
            .map(|usage| {
                vec![api::response_event::stream_finished::TokenUsage {
                    model_id: self.model_id.clone(),
                    total_input: usage.input_tokens,
                    output: usage.output_tokens,
                    input_cache_read: usage.cache_read_tokens,
                    input_cache_write: usage.cache_write_tokens,
                    cost_in_cents: 0.0,
                }]
            })
            .unwrap_or_default();

        response_event(api::response_event::Type::Finished(
            api::response_event::StreamFinished {
                reason: Some(reason),
                token_usage,
                ..Default::default()
            },
        ))
    }

    fn add_messages(&self, messages: Vec<api::Message>) -> api::ResponseEvent {
        client_actions(vec![api::client_action::Action::AddMessagesToTask(
            api::client_action::AddMessagesToTask {
                task_id: self.task_id.clone(),
                messages,
            },
        )])
    }

    fn append(
        &self,
        message_id: String,
        payload: api::message::Message,
        path: &str,
    ) -> api::ResponseEvent {
        client_actions(vec![api::client_action::Action::AppendToMessageContent(
            api::client_action::AppendToMessageContent {
                task_id: self.task_id.clone(),
                message: Some(api::Message {
                    id: message_id,
                    task_id: self.task_id.clone(),
                    request_id: self.request_id.clone(),
                    message: Some(payload),
                    ..Default::default()
                }),
                mask: Some(FieldMask {
                    paths: vec![path.to_owned()],
                }),
            },
        )])
    }

    fn new_message(&self, payload: api::message::Message) -> api::Message {
        api::Message {
            id: Uuid::new_v4().to_string(),
            task_id: self.task_id.clone(),
            request_id: self.request_id.clone(),
            timestamp: Some(now_timestamp()),
            message: Some(payload),
            ..Default::default()
        }
    }
}

fn now_timestamp() -> Timestamp {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    Timestamp {
        seconds: now.as_secs() as i64,
        nanos: now.subsec_nanos() as i32,
    }
}

fn response_event(r#type: api::response_event::Type) -> api::ResponseEvent {
    api::ResponseEvent {
        r#type: Some(r#type),
    }
}

fn client_actions(actions: Vec<api::client_action::Action>) -> api::ResponseEvent {
    response_event(api::response_event::Type::ClientActions(
        api::response_event::ClientActions {
            actions: actions
                .into_iter()
                .map(|action| api::ClientAction {
                    action: Some(action),
                })
                .collect(),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_request() -> api::Request {
        api::Request::default()
    }

    #[test]
    fn text_streams_as_add_then_append() {
        let mut builder = EventBuilder::new(&empty_request(), "test-model");
        let first = builder.text("Hello").expect("event");
        let second = builder.text(" world").expect("event");

        let first_action = first.r#type.expect("type");
        assert!(matches!(
            first_action,
            api::response_event::Type::ClientActions(_)
        ));

        let api::response_event::Type::ClientActions(actions) = second.r#type.expect("type") else {
            panic!("expected client actions");
        };
        let Some(api::ClientAction {
            action: Some(api::client_action::Action::AppendToMessageContent(append)),
        }) = actions.actions.first()
        else {
            panic!("expected an append");
        };
        assert_eq!(
            append.mask.as_ref().expect("mask").paths,
            vec![AGENT_OUTPUT_TEXT_PATH.to_owned()]
        );
    }

    #[test]
    fn empty_deltas_are_ignored() {
        let mut builder = EventBuilder::new(&empty_request(), "test-model");
        assert!(builder.text("").is_none());
        assert!(builder.reasoning("").is_none());
    }

    #[test]
    fn init_and_finish_are_well_formed() {
        let mut builder = EventBuilder::new(&empty_request(), "test-model");
        assert!(builder.create_task_if_needed().is_some());
        assert!(builder.create_task_if_needed().is_none());

        let init = builder.init();
        assert!(matches!(
            init.r#type,
            Some(api::response_event::Type::Init(_))
        ));

        let finished = builder.finish(
            Some(Usage {
                input_tokens: 10,
                output_tokens: 5,
                ..Default::default()
            }),
            None,
        );
        let Some(api::response_event::Type::Finished(finished)) = finished.r#type else {
            panic!("expected finished");
        };
        assert!(matches!(
            finished.reason,
            Some(api::response_event::stream_finished::Reason::Done(_))
        ));
        assert_eq!(finished.token_usage.len(), 1);
        assert_eq!(finished.token_usage[0].total_input, 10);
    }

    #[test]
    fn errors_finish_with_internal_error() {
        let builder = EventBuilder::new(&empty_request(), "test-model");
        let finished = builder.finish(None, Some("boom".to_owned()));
        let Some(api::response_event::Type::Finished(finished)) = finished.r#type else {
            panic!("expected finished");
        };
        let Some(api::response_event::stream_finished::Reason::InternalError(error)) =
            finished.reason
        else {
            panic!("expected an internal error");
        };
        assert_eq!(error.message, "boom");
    }
}
