//! Replays Warp's protobuf conversation into provider-neutral chat messages.
//!
//! The client sends the whole conversation (`Request.task_context.tasks`) on every
//! request plus the new `Request.input`, so history is rebuilt from the request itself —
//! no local state is needed and forked/resumed conversations work unchanged.

use std::collections::{HashMap, HashSet};

use serde_json::Value;
use warp_multi_agent_api as api;

use crate::prompt::PromptContext;
use crate::tools::{McpIndex, describe_tool_call};
use crate::types::{ChatMessage, Role, ToolCallRequest};

/// Rebuilds the chat messages for one request.
pub fn build_messages(request: &api::Request, mcp_index: &McpIndex) -> Vec<ChatMessage> {
    let mut builder = Builder::default();

    if let Some(task_context) = request.task_context.as_ref() {
        for task in &task_context.tasks {
            for message in &task.messages {
                builder.push_message(message, mcp_index);
            }
        }
    }

    if let Some(input) = request.input.as_ref() {
        builder.push_input(input, mcp_index);
    }

    builder.finish()
}

/// Extracts environment details for the system prompt from the request's input context.
pub fn prompt_context(request: &api::Request) -> PromptContext {
    let mut context = PromptContext::default();
    let Some(input) = request.input.as_ref() else {
        return context;
    };
    let Some(input_context) = input.context.as_ref() else {
        return context;
    };

    if let Some(directory) = input_context.directory.as_ref() {
        context.cwd = directory.pwd.clone();
        if !directory.home.is_empty() {
            context
                .extra
                .push(format!("Home directory: {}", directory.home));
        }
    }
    if let Some(os) = input_context.operating_system.as_ref() {
        context.os = if os.distribution.is_empty() {
            os.platform.clone()
        } else {
            format!("{} {}", os.platform, os.distribution)
        };
    }
    if let Some(shell) = input_context.shell.as_ref() {
        context.shell = if shell.version.is_empty() {
            shell.name.clone()
        } else {
            format!("{} {}", shell.name, shell.version)
        };
    }

    for rules in &input_context.project_rules {
        if !rules.root_path.is_empty() {
            context.extra.push(format!(
                "Project rules are available for {}.",
                rules.root_path
            ));
        }
    }
    for codebase in &input_context.codebases {
        if !codebase.path.is_empty() {
            context.extra.push(format!(
                "Indexed codebase '{}' at {} (searchable with search_codebase).",
                codebase.name, codebase.path
            ));
        }
    }

    context
}

#[derive(Default)]
struct Builder {
    messages: Vec<ChatMessage>,
    /// Assistant message being accumulated across consecutive output/reasoning/tool-call
    /// messages. Providers want one assistant turn, not one message per block.
    pending_assistant: Option<ChatMessage>,
    /// Tool call id -> model-facing tool name.
    call_names: HashMap<String, String>,
    /// Tool call ids that already have a result, to avoid duplicates when the client
    /// sends a result both in the task history and as request input.
    answered: HashSet<String>,
}

impl Builder {
    fn flush_assistant(&mut self) {
        if let Some(mut assistant) = self.pending_assistant.take() {
            // An assistant message that is neither text nor a tool call carries nothing.
            if assistant.text.trim().is_empty()
                && assistant
                    .reasoning
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .is_empty()
                && assistant.tool_calls.is_empty()
            {
                return;
            }
            assistant.role = Some(Role::Assistant);
            self.messages.push(assistant);
        }
    }

    fn push_user(&mut self, text: impl Into<String>) {
        let text = text.into();
        if text.trim().is_empty() {
            return;
        }
        self.flush_assistant();
        self.messages.push(ChatMessage::user(text));
    }

    fn push_tool_result(&mut self, tool_call_id: String, text: String) {
        if tool_call_id.is_empty() || !self.answered.insert(tool_call_id.clone()) {
            return;
        }
        self.flush_assistant();
        let name = self.call_names.get(&tool_call_id).cloned();
        self.messages
            .push(ChatMessage::tool_result(tool_call_id, name, text));
    }

    fn assistant_mut(&mut self) -> &mut ChatMessage {
        self.pending_assistant.get_or_insert_with(|| ChatMessage {
            role: Some(Role::Assistant),
            ..Default::default()
        })
    }

    fn push_message(&mut self, message: &api::Message, mcp_index: &McpIndex) {
        use api::message::Message as Kind;

        match message.message.as_ref() {
            Some(Kind::UserQuery(query)) => self.push_user(query.query.clone()),
            Some(Kind::AgentOutput(output)) => {
                if !output.text.is_empty() {
                    let assistant = self.assistant_mut();
                    assistant.text.push_str(&output.text);
                }
            }
            Some(Kind::AgentReasoning(reasoning)) => {
                if !reasoning.reasoning.is_empty() {
                    let assistant = self.assistant_mut();
                    let buffer = assistant.reasoning.get_or_insert_with(String::new);
                    buffer.push_str(&reasoning.reasoning);
                }
            }
            Some(Kind::ToolCall(call)) => {
                let Some((name, arguments)) = describe_tool_call(call, mcp_index) else {
                    return;
                };
                self.call_names
                    .insert(call.tool_call_id.clone(), name.clone());
                let assistant = self.assistant_mut();
                assistant.tool_calls.push(ToolCallRequest {
                    id: call.tool_call_id.clone(),
                    name,
                    arguments,
                });
            }
            Some(Kind::ToolCallResult(result)) => {
                let text = render_message_tool_result(result);
                self.push_tool_result(result.tool_call_id.clone(), text);
            }
            Some(Kind::Summarization(summarization)) => {
                if let Some(summary) = summarization.summary_type.as_ref() {
                    self.push_user(format!(
                        "Summary of the earlier part of this conversation:\n{}",
                        summarize(summary)
                    ));
                }
            }
            Some(Kind::MessagesReceivedFromAgents(messages)) => {
                let mut text = String::from("Messages from other agents:\n");
                for message in &messages.messages {
                    text.push_str(&format!(
                        "- [{}] {}: {}\n",
                        message.sender_agent_id, message.subject, message.message_body
                    ));
                }
                self.push_user(text);
            }
            Some(Kind::DebugOutput(debug)) => {
                self.push_user(format!("Debug output: {}", debug.text));
            }
            // Model bookkeeping, todos, web search, artifacts and server events carry no
            // conversational content the model needs.
            _ => {}
        }
    }

    #[allow(deprecated)]
    fn push_input(&mut self, input: &api::request::Input, mcp_index: &McpIndex) {
        use api::request::input::Type;

        match input.r#type.as_ref() {
            Some(Type::UserQuery(query)) => self.push_user(query.query.clone()),
            Some(Type::ToolCallResult(result)) => {
                let text = render_input_tool_result(result);
                self.push_tool_result(result.tool_call_id.clone(), text);
            }
            Some(Type::UserInputs(user_inputs)) => {
                for user_input in &user_inputs.inputs {
                    self.push_user_input(user_input, mcp_index);
                }
            }
            Some(Type::QueryWithCannedResponse(_)) => {
                self.push_user("Answer the user's canned query.");
            }
            Some(Type::AutoCodeDiffQuery(query)) => self.push_user(query.query.clone()),
            Some(Type::ResumeConversation(_)) => {
                self.push_user("Continue the conversation from where it left off.");
            }
            Some(Type::InitProjectRules(_)) => {
                self.push_user(
                    "Analyze this project and create a project rules file describing its                      conventions, build/test commands and architecture.",
                );
            }
            Some(Type::CreateNewProject(query)) => self.push_user(query.query.clone()),
            Some(Type::CloneRepository(_)) => {
                self.push_user("Clone the requested repository and set it up.");
            }
            Some(Type::CodeReview(_)) => {
                self.push_user("Review the current code changes and report concrete defects.");
            }
            Some(Type::SummarizeConversation(summarize)) => {
                let prompt = summarize.prompt.trim();
                if prompt.is_empty() {
                    self.push_user("Summarize the conversation so far.");
                } else {
                    self.push_user(format!("Summarize the conversation so far. {prompt}"));
                }
            }
            Some(Type::StartFromAmbientRunPrompt(prompt)) => {
                let base_prompt = prompt.runtime_base_prompt.trim();
                if base_prompt.is_empty() {
                    self.push_user(format!(
                        "Continue the ambient run {}.",
                        prompt.ambient_run_id
                    ));
                } else {
                    self.push_user(base_prompt.to_owned());
                }
            }
            Some(Type::InvokeSkill(skill)) => {
                self.push_user(format!(
                    "Invoke the requested skill: {}",
                    reflect_to_json(skill, "warp.multi_agent.v1.request.input.InvokeSkill")
                ));
            }
            Some(Type::FetchReviewComments(_)) => {
                self.push_user("Fetch the review comments for this conversation.");
            }
            Some(Type::CreateEnvironment(_)) => {
                self.push_user("Create a development environment for this project.");
            }
            // Passive suggestions are not a conversational turn; the caller short-circuits
            // them, but keep a sane fallback here.
            Some(Type::GeneratePassiveSuggestions(_)) => {}
            None => {}
        }
    }

    fn push_user_input(
        &mut self,
        user_input: &api::request::input::user_inputs::UserInput,
        mcp_index: &McpIndex,
    ) {
        use api::request::input::user_inputs::user_input::Input;

        match user_input.input.as_ref() {
            Some(Input::UserQuery(query)) => self.push_user(query.query.clone()),
            Some(Input::CliAgentUserQuery(query)) => {
                if let Some(inner) = query.user_query.as_ref() {
                    self.push_user(inner.query.clone());
                }
            }
            Some(Input::ToolCallResult(result)) => {
                let text = render_input_tool_result(result);
                self.push_tool_result(result.tool_call_id.clone(), text);
            }
            Some(Input::MessagesReceivedFromAgents(messages)) => {
                let mut text = String::from("Messages from other agents:\n");
                for message in &messages.messages {
                    text.push_str(&format!(
                        "- [{}] {}: {}\n",
                        message.sender_agent_id, message.subject, message.message_body
                    ));
                }
                self.push_user(text);
            }
            Some(Input::EventsFromAgents(events)) => {
                self.push_user(format!(
                    "Events from other agents: {}",
                    reflect_to_json(
                        events,
                        "warp.multi_agent.v1.request.input.user_inputs.EventsFromAgents"
                    )
                ));
            }
            Some(Input::PassiveSuggestionResult(_)) => {}
            Some(Input::OrchestrationConfigUpdate(update)) => {
                self.push_user(format!(
                    "The user updated the orchestration plan: {}",
                    reflect_to_json(
                        update,
                        "warp.multi_agent.v1.request.input.user_inputs.OrchestrationConfigUpdate"
                    )
                ));
            }
            Some(Input::ConversationHandoff(_)) => {
                self.push_user("This conversation was continued locally.");
            }
            Some(Input::AgentWake(_)) => {}
            None => {}
        }
        let _ = mcp_index;
    }

    fn finish(mut self) -> Vec<ChatMessage> {
        self.flush_assistant();

        // Providers reject a tool call that has no matching result, and a result that has
        // no matching call. Drop both rather than failing the whole turn.
        let answered = self.answered.clone();
        for message in &mut self.messages {
            if message.role == Some(Role::Assistant) {
                message
                    .tool_calls
                    .retain(|call| answered.contains(&call.id));
            }
        }
        self.messages.retain(|message| {
            if message.role != Some(Role::Tool) {
                return true;
            }
            message
                .tool_call_id
                .as_ref()
                .is_some_and(|id| self.call_names.contains_key(id))
        });

        // Drop assistant messages that ended up empty after pruning.
        self.messages.retain(|message| {
            message.role != Some(Role::Assistant)
                || !message.text.trim().is_empty()
                || !message.tool_calls.is_empty()
                || message
                    .reasoning
                    .as_deref()
                    .is_some_and(|reasoning| !reasoning.trim().is_empty())
        });

        self.messages
    }
}

fn summarize(summary: &api::message::summarization::SummaryType) -> String {
    use api::message::summarization::SummaryType;
    match summary {
        SummaryType::ConversationSummary(conversation) => conversation.summary.clone(),
        SummaryType::ToolCallResultSummary(_) => {
            "A tool result was summarized to save context.".to_owned()
        }
    }
}

/// Renders a tool result stored in task history.
#[allow(deprecated)]
fn render_message_tool_result(result: &api::message::ToolCallResult) -> String {
    use api::message::tool_call_result::Result as Outcome;

    match result.result.as_ref() {
        Some(Outcome::RunShellCommand(shell)) => render_shell_result(shell),
        Some(Outcome::ReadFiles(files)) => render_read_files_result(files),
        Some(Outcome::ApplyFileDiffs(diffs)) => render_apply_diffs_result(diffs),
        Some(Outcome::Grep(grep)) => render_grep_result(grep),
        Some(Outcome::FileGlobV2(glob)) => render_glob_v2_result(glob),
        Some(Outcome::FileGlob(glob)) => render_file_glob_result(glob),
        Some(Outcome::CallMcpTool(mcp)) => render_mcp_tool_result(mcp),
        Some(Outcome::Cancel(_)) => "The user cancelled this tool call.".to_owned(),
        Some(Outcome::DeniedByHook(denied)) => {
            format!("A hook denied this tool call: {}", denied.reason)
        }
        other => {
            if other.is_none() {
                return "The tool call produced no result.".to_owned();
            }
            reflect_to_json(result, "warp.multi_agent.v1.message.ToolCallResult")
        }
    }
}

/// Renders a tool result supplied as request input.
#[allow(deprecated)]
fn render_input_tool_result(result: &api::request::input::ToolCallResult) -> String {
    use api::request::input::tool_call_result::Result as Outcome;

    match result.result.as_ref() {
        Some(Outcome::RunShellCommand(shell)) => render_shell_result(shell),
        Some(Outcome::ReadFiles(files)) => render_read_files_result(files),
        Some(Outcome::ApplyFileDiffs(diffs)) => render_apply_diffs_result(diffs),
        Some(Outcome::Grep(grep)) => render_grep_result(grep),
        Some(Outcome::FileGlobV2(glob)) => render_glob_v2_result(glob),
        Some(Outcome::FileGlob(glob)) => render_file_glob_result(glob),
        Some(Outcome::CallMcpTool(mcp)) => render_mcp_tool_result(mcp),
        Some(Outcome::DeniedByHook(denied)) => {
            format!("A hook denied this tool call: {}", denied.reason)
        }
        other => {
            if other.is_none() {
                return "The tool call produced no result.".to_owned();
            }
            reflect_to_json(result, "warp.multi_agent.v1.request.input.ToolCallResult")
        }
    }
}

fn render_shell_result(result: &api::RunShellCommandResult) -> String {
    use api::run_shell_command_result::Result as Outcome;
    match result.result.as_ref() {
        Some(Outcome::CommandFinished(finished)) => format!(
            "Command: {}\nExit code: {}\nOutput:\n{}",
            result.command, finished.exit_code, finished.output
        ),
        Some(Outcome::LongRunningCommandSnapshot(snapshot)) => format!(
            "Command: {}\nThe command is still running. Snapshot:\n{}",
            result.command,
            reflect_to_json(
                snapshot,
                "warp.multi_agent.v1.LongRunningShellCommandSnapshot"
            )
        ),
        Some(Outcome::PermissionDenied(_)) => {
            format!(
                "Command: {}\nThe command was denied by the permission settings.",
                result.command
            )
        }
        Some(Outcome::TerminalBusy(busy)) => format!(
            "The terminal is busy running command {}. Try again later.",
            busy.running_command_id
        ),
        None => format!("Command: {}\nNo output was captured.", result.command),
    }
}

fn render_read_files_result(result: &api::ReadFilesResult) -> String {
    use api::read_files_result::Result as Outcome;
    match result.result.as_ref() {
        Some(Outcome::TextFilesSuccess(success)) => {
            let mut text = String::new();
            for file in &success.files {
                text.push_str(&format!("=== {} ===\n{}\n", file.file_path, file.content));
            }
            for failure in &success.failed_reads {
                text.push_str(&format!(
                    "Failed to read {}: {}\n",
                    failure.path, failure.message
                ));
            }
            text
        }
        Some(Outcome::AnyFilesSuccess(success)) => {
            let mut text = String::new();
            for file in &success.files {
                text.push_str(&reflect_to_json(file, "warp.multi_agent.v1.AnyFileContent"));
                text.push('\n');
            }
            for failure in &success.failed_reads {
                text.push_str(&format!(
                    "Failed to read {}: {}\n",
                    failure.path, failure.message
                ));
            }
            text
        }
        Some(Outcome::Error(error)) => format!("Failed to read files: {}", error.message),
        None => "No files were read.".to_owned(),
    }
}

fn render_apply_diffs_result(result: &api::ApplyFileDiffsResult) -> String {
    use api::apply_file_diffs_result::Result as Outcome;
    match result.result.as_ref() {
        Some(Outcome::Success(success)) => {
            let mut text = String::from("Applied file changes:");
            for file in &success.updated_files_v2 {
                text.push_str(&format!(
                    "\n- updated {}{}",
                    file.file
                        .as_ref()
                        .map(|f| f.file_path.as_str())
                        .unwrap_or("?"),
                    if file.was_edited_by_user {
                        " (edited by the user)"
                    } else {
                        ""
                    }
                ));
            }
            for file in &success.deleted_files {
                text.push_str(&format!("\n- deleted {}", file.file_path));
            }
            text
        }
        Some(Outcome::Error(error)) => format!("Failed to apply changes: {}", error.message),
        None => "No changes were applied.".to_owned(),
    }
}

fn render_grep_result(result: &api::GrepResult) -> String {
    use api::grep_result::Result as Outcome;
    match result.result.as_ref() {
        Some(Outcome::Success(success)) => {
            if success.matched_files.is_empty() {
                return "No matches.".to_owned();
            }
            let mut text = String::new();
            for file in &success.matched_files {
                let lines: Vec<String> = file
                    .matched_lines
                    .iter()
                    .map(|line| line.line_number.to_string())
                    .collect();
                text.push_str(&format!("{}: lines {}\n", file.file_path, lines.join(", ")));
            }
            text
        }
        Some(Outcome::Error(error)) => format!("Grep failed: {}", error.message),
        None => "No matches.".to_owned(),
    }
}

fn render_file_glob_result(result: &api::FileGlobResult) -> String {
    use api::file_glob_result::Result as Outcome;
    match result.result.as_ref() {
        Some(Outcome::Success(success)) => {
            if success.matched_files.trim().is_empty() {
                "No files matched.".to_owned()
            } else {
                format!("Matched files:\n{}", success.matched_files)
            }
        }
        Some(Outcome::Error(error)) => format!("File glob failed: {}", error.message),
        None => "No files matched.".to_owned(),
    }
}

fn render_glob_v2_result(result: &api::FileGlobV2Result) -> String {
    use api::file_glob_v2_result::Result as Outcome;
    match result.result.as_ref() {
        Some(Outcome::Success(success)) => {
            if success.matched_files.is_empty() {
                return "No files matched.".to_owned();
            }
            let mut text = String::new();
            for file in &success.matched_files {
                text.push_str(&file.file_path);
                text.push('\n');
            }
            if !success.warnings.is_empty() {
                text.push_str(&format!("\nWarnings: {}", success.warnings));
            }
            text
        }
        Some(Outcome::Error(error)) => format!("File glob failed: {}", error.message),
        None => "No files matched.".to_owned(),
    }
}

fn render_mcp_tool_result(result: &api::CallMcpToolResult) -> String {
    use api::call_mcp_tool_result::Result as Outcome;
    match result.result.as_ref() {
        Some(Outcome::Success(success)) => {
            let mut text = String::new();
            for item in &success.results {
                match item.result.as_ref() {
                    Some(api::call_mcp_tool_result::success::result::Result::Text(text_item)) => {
                        text.push_str(&text_item.text);
                        text.push('\n');
                    }
                    _ => {
                        text.push_str(&reflect_to_json(
                            item,
                            "warp.multi_agent.v1.CallMCPToolResult.Success.Result",
                        ));
                        text.push('\n');
                    }
                }
            }
            if text.trim().is_empty() {
                "The MCP tool returned no content.".to_owned()
            } else {
                text
            }
        }
        Some(Outcome::Error(error)) => format!("The MCP tool failed: {}", error.message),
        None => "The MCP tool returned no result.".to_owned(),
    }
}

/// Generic fallback: render any protobuf value as JSON through reflection, so tool
/// results this build does not know about still reach the model intact.
fn reflect_to_json<M: prost::Message + std::fmt::Debug>(message: &M, full_name: &str) -> String {
    let pool = api::get_descriptor_pool();
    let Some(descriptor) = pool.get_message_by_name(full_name) else {
        return format!("{message:?}");
    };
    let Ok(dynamic) =
        prost_reflect::DynamicMessage::decode(descriptor, message.encode_to_vec().as_slice())
    else {
        return format!("{message:?}");
    };
    match serde_json::to_value(&dynamic) {
        Ok(Value::String(text)) => text,
        Ok(value) => value.to_string(),
        Err(_) => format!("{message:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tool_definitions;

    fn message(kind: api::message::Message) -> api::Message {
        api::Message {
            id: "m".to_owned(),
            task_id: "t".to_owned(),
            message: Some(kind),
            ..Default::default()
        }
    }

    fn request_with(messages: Vec<api::Message>) -> api::Request {
        api::Request {
            task_context: Some(api::request::TaskContext {
                tasks: vec![api::Task {
                    id: "t".to_owned(),
                    messages,
                    ..Default::default()
                }],
            }),
            ..Default::default()
        }
    }

    #[test]
    fn replays_a_tool_round_trip() {
        let (_, index) = tool_definitions(&[api::ToolType::RunShellCommand as i32], None);
        let request = request_with(vec![
            message(api::message::Message::UserQuery(api::message::UserQuery {
                query: "list files".to_owned(),
                ..Default::default()
            })),
            message(api::message::Message::AgentOutput(
                api::message::AgentOutput {
                    text: "Sure.".to_owned(),
                },
            )),
            message(api::message::Message::ToolCall(api::message::ToolCall {
                tool_call_id: "call_1".to_owned(),
                tool: Some(api::message::tool_call::Tool::RunShellCommand(
                    api::message::tool_call::RunShellCommand {
                        command: "ls".to_owned(),
                        ..Default::default()
                    },
                )),
            })),
            message(api::message::Message::ToolCallResult(
                api::message::ToolCallResult {
                    tool_call_id: "call_1".to_owned(),
                    context: None,
                    result: Some(api::message::tool_call_result::Result::RunShellCommand(
                        api::RunShellCommandResult {
                            command: "ls".to_owned(),
                            result: Some(api::run_shell_command_result::Result::CommandFinished(
                                api::ShellCommandFinished {
                                    output: "a.rs".to_owned(),
                                    exit_code: 0,
                                    ..Default::default()
                                },
                            )),
                            ..Default::default()
                        },
                    )),
                },
            )),
        ]);

        let messages = build_messages(&request, &index);
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0].role, Some(Role::User));
        assert_eq!(messages[1].role, Some(Role::Assistant));
        assert_eq!(messages[1].text, "Sure.");
        assert_eq!(messages[1].tool_calls.len(), 1);
        assert_eq!(messages[2].role, Some(Role::Tool));
        assert!(messages[2].text.contains("a.rs"));
        assert_eq!(messages[2].tool_call_id.as_deref(), Some("call_1"));
    }

    #[test]
    fn dangling_tool_calls_are_dropped() {
        let (_, index) = tool_definitions(&[api::ToolType::RunShellCommand as i32], None);
        let request = request_with(vec![
            message(api::message::Message::UserQuery(api::message::UserQuery {
                query: "hi".to_owned(),
                ..Default::default()
            })),
            message(api::message::Message::ToolCall(api::message::ToolCall {
                tool_call_id: "call_1".to_owned(),
                tool: Some(api::message::tool_call::Tool::RunShellCommand(
                    api::message::tool_call::RunShellCommand {
                        command: "ls".to_owned(),
                        ..Default::default()
                    },
                )),
            })),
        ]);

        let messages = build_messages(&request, &index);
        assert_eq!(
            messages.len(),
            1,
            "assistant message with a dangling call is dropped"
        );
        assert_eq!(messages[0].role, Some(Role::User));
    }
}
