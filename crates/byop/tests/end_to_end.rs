//! End-to-end check of the BYOP pipeline against a fake OpenAI-compatible server.
//!
//! Exercises the whole path: HTTP request -> SSE parsing -> provider-neutral events ->
//! Warp protobuf ResponseEvents, including a tool call the client can execute.

use byop::{ByopConfig, ProviderKind};
use futures::StreamExt as _;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use warp_multi_agent_api as api;

/// Serves one canned SSE response and returns the base URL to point the config at.
async fn fake_openai_server(sse_body: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("addr");

    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut buffer = vec![0u8; 8192];
        let _ = socket.read(&mut buffer).await;

        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            sse_body.len(),
            sse_body
        );
        let _ = socket.write_all(response.as_bytes()).await;
        let _ = socket.flush().await;
    });

    format!("http://{address}/v1")
}

fn request_with_user_query(query: &str) -> api::Request {
    api::Request {
        task_context: Some(api::request::TaskContext {
            tasks: vec![api::Task {
                id: "task-1".to_owned(),
                messages: vec![api::Message {
                    id: "m1".to_owned(),
                    task_id: "task-1".to_owned(),
                    message: Some(api::message::Message::UserQuery(api::message::UserQuery {
                        query: query.to_owned(),
                        ..Default::default()
                    })),
                    ..Default::default()
                }],
                ..Default::default()
            }],
        }),
        settings: Some(api::request::Settings {
            supported_tools: vec![api::ToolType::RunShellCommand as i32],
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[tokio::test]
async fn streams_text_and_a_tool_call_into_response_events() {
    let sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Listing files.\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",",
        "\"function\":{\"name\":\"run_shell_command\",",
        "\"arguments\":\"{\\\"command\\\":\\\"ls -la\\\"}\"}}]}}]}\n\n",
        "data: {\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":7}}\n\n",
        "data: [DONE]\n\n"
    );

    let base_url = fake_openai_server(sse).await;
    let config = ByopConfig {
        enabled: true,
        provider: ProviderKind::OpenaiCompatible,
        base_url,
        api_key: "test-key".to_owned(),
        model: "fake-model".to_owned(),
        ..Default::default()
    };

    let events: Vec<api::ResponseEvent> =
        byop::generate_with_config(request_with_user_query("list files"), config)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .map(|event| event.expect("event"))
            .collect();

    // 1. The stream starts with Init.
    assert!(
        matches!(
            events.first().and_then(|e| e.r#type.as_ref()),
            Some(api::response_event::Type::Init(_))
        ),
        "first event must be StreamInit"
    );

    // 2. The visible text arrived as an agent output message.
    let mut saw_text = false;
    let mut tool_command = None;
    for event in &events {
        let Some(api::response_event::Type::ClientActions(actions)) = event.r#type.as_ref() else {
            continue;
        };
        for action in &actions.actions {
            let Some(api::client_action::Action::AddMessagesToTask(add)) = action.action.as_ref()
            else {
                continue;
            };
            for message in &add.messages {
                match message.message.as_ref() {
                    Some(api::message::Message::AgentOutput(output)) => {
                        if output.text.contains("Listing files.") {
                            saw_text = true;
                        }
                    }
                    Some(api::message::Message::ToolCall(call)) => {
                        if let Some(api::message::tool_call::Tool::RunShellCommand(command)) =
                            call.tool.as_ref()
                        {
                            tool_command = Some(command.command.clone());
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    assert!(
        saw_text,
        "expected the streamed text as an AgentOutput message"
    );
    assert_eq!(tool_command.as_deref(), Some("ls -la"));

    // 3. The stream ends with Finished/Done and reports token usage.
    let Some(api::response_event::Type::Finished(finished)) =
        events.last().and_then(|event| event.r#type.as_ref())
    else {
        panic!("last event must be StreamFinished");
    };
    assert!(matches!(
        finished.reason,
        Some(api::response_event::stream_finished::Reason::Done(_))
    ));
    assert_eq!(finished.token_usage.len(), 1);
    assert_eq!(finished.token_usage[0].total_input, 12);
    assert_eq!(finished.token_usage[0].output, 7);
}

#[tokio::test]
async fn provider_errors_end_the_stream_with_an_internal_error() {
    let base_url =
        fake_openai_server("data: {\"error\":{\"message\":\"invalid api key\"}}\n\n").await;
    let config = ByopConfig {
        enabled: true,
        provider: ProviderKind::OpenaiCompatible,
        base_url,
        api_key: "bad".to_owned(),
        model: "fake-model".to_owned(),
        ..Default::default()
    };

    let events: Vec<api::ResponseEvent> =
        byop::generate_with_config(request_with_user_query("hi"), config)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .map(|event| event.expect("event"))
            .collect();

    let Some(api::response_event::Type::Finished(finished)) =
        events.last().and_then(|event| event.r#type.as_ref())
    else {
        panic!("last event must be StreamFinished");
    };
    let Some(api::response_event::stream_finished::Reason::InternalError(error)) = &finished.reason
    else {
        panic!("expected an internal error finish");
    };
    assert!(error.message.contains("invalid api key"));
}
