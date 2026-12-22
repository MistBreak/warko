//! Tool schemas advertised to the model, and translation between model tool calls and
//! Warp's protobuf `ToolCall` messages.
//!
//! Warp's server owns the built-in tool schemas, so a local provider has to define its own.
//! Only tools the client declared in `Request.settings.supported_tools` are advertised,
//! which keeps the model from calling something this client cannot execute.

use std::collections::HashMap;

use serde_json::{Value, json};
use warp_multi_agent_api as api;

use crate::types::ToolDefinition;

pub const RUN_SHELL_COMMAND: &str = "run_shell_command";
pub const READ_FILES: &str = "read_files";
pub const APPLY_FILE_DIFFS: &str = "apply_file_diffs";
pub const GREP: &str = "grep";
pub const FILE_GLOB: &str = "file_glob";
pub const SEARCH_CODEBASE: &str = "search_codebase";
pub const READ_MCP_RESOURCE: &str = "read_mcp_resource";
pub const ASK_USER_QUESTION: &str = "ask_user_question";
pub const READ_SKILL: &str = "read_skill";
pub const INIT_PROJECT: &str = "init_project";
pub const OPEN_CODE_REVIEW: &str = "open_code_review";
pub const FETCH_CONVERSATION: &str = "fetch_conversation";
pub const READ_DOCUMENTS: &str = "read_documents";
pub const EDIT_DOCUMENTS: &str = "edit_documents";
pub const CREATE_DOCUMENTS: &str = "create_documents";

/// Prefix for tools coming from MCP servers.
pub const MCP_TOOL_PREFIX: &str = "mcp__";

/// One MCP tool exposed to the model as its own function.
#[derive(Clone, Debug)]
pub struct McpToolRef {
    pub llm_name: String,
    pub server_id: String,
    pub server_name: String,
    pub tool_name: String,
    pub identity: Option<api::McpServerIdentity>,
}

/// Lookup tables for MCP tools, in both directions.
#[derive(Clone, Debug, Default)]
pub struct McpIndex {
    by_llm_name: HashMap<String, McpToolRef>,
    by_server_tool: HashMap<(String, String), String>,
}

impl McpIndex {
    pub fn get(&self, llm_name: &str) -> Option<&McpToolRef> {
        self.by_llm_name.get(llm_name)
    }

    /// LLM-facing name for a proto MCP call, when we know the server/tool pair.
    pub fn llm_name_for(&self, server_id: &str, tool_name: &str) -> Option<&str> {
        self.by_server_tool
            .get(&(server_id.to_owned(), tool_name.to_owned()))
            .map(String::as_str)
    }

    fn insert(&mut self, tool_ref: McpToolRef) {
        self.by_server_tool.insert(
            (tool_ref.server_id.clone(), tool_ref.tool_name.clone()),
            tool_ref.llm_name.clone(),
        );
        self.by_llm_name.insert(tool_ref.llm_name.clone(), tool_ref);
    }
}

/// Builds the tool list for one request.
///
/// `supported_tools` comes from `Request.settings.supported_tools`; MCP tools come from
/// `Request.mcp_context`.
pub fn tool_definitions(
    supported_tools: &[i32],
    mcp_context: Option<&api::request::McpContext>,
) -> (Vec<ToolDefinition>, McpIndex) {
    let mut tools = Vec::new();
    let mut mcp_index = McpIndex::default();

    // The proto field is a repeated enum, which prost represents as i32.
    let supports = |tool: api::ToolType| {
        supported_tools
            .iter()
            .any(|value| api::ToolType::try_from(*value).ok() == Some(tool))
    };

    if supports(api::ToolType::RunShellCommand) {
        tools.push(ToolDefinition {
            name: RUN_SHELL_COMMAND.to_owned(),
            description: "Run a shell command in the user's terminal and return its output."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "description": "The command to run, exactly as it would be typed in the shell."
                    },
                    "is_read_only": {
                        "type": "boolean",
                        "description": "True when the command only reads state and changes nothing."
                    }
                },
                "required": ["command"],
                "additionalProperties": false
            }),
        });
    }

    if supports(api::ToolType::ReadFiles) {
        tools.push(ToolDefinition {
            name: READ_FILES.to_owned(),
            description: "Read the contents of one or more files.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "files": {
                        "type": "array",
                        "description": "Files to read.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "path": { "type": "string", "description": "Absolute or relative path." },
                                "start_line": { "type": "integer", "description": "Optional 1-indexed first line." },
                                "end_line": { "type": "integer", "description": "Optional 1-indexed last line, inclusive." }
                            },
                            "required": ["path"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["files"],
                "additionalProperties": false
            }),
        });
    }

    if supports(api::ToolType::ApplyFileDiffs) {
        tools.push(ToolDefinition {
            name: APPLY_FILE_DIFFS.to_owned(),
            description: "Create, edit or delete files. Edits are shown to the user as a diff before they are applied.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "summary": { "type": "string", "description": "One-line description of the change." },
                    "edits": {
                        "type": "array",
                        "description": "Search/replace edits to existing files.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "file_path": { "type": "string" },
                                "search": { "type": "string", "description": "Exact existing text to replace. Must match the file exactly." },
                                "replace": { "type": "string", "description": "Replacement text." }
                            },
                            "required": ["file_path", "search", "replace"],
                            "additionalProperties": false
                        }
                    },
                    "new_files": {
                        "type": "array",
                        "description": "Files to create.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "file_path": { "type": "string" },
                                "content": { "type": "string" },
                                "allow_overwrite": { "type": "boolean" }
                            },
                            "required": ["file_path", "content"],
                            "additionalProperties": false
                        }
                    },
                    "deleted_files": {
                        "type": "array",
                        "description": "Paths of files to delete.",
                        "items": { "type": "string" }
                    }
                },
                "required": ["summary"],
                "additionalProperties": false
            }),
        });
    }

    if supports(api::ToolType::Grep) {
        tools.push(ToolDefinition {
            name: GREP.to_owned(),
            description: "Search file contents with ripgrep.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "queries": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Patterns to search for."
                    },
                    "path": { "type": "string", "description": "Optional file or directory to search in." }
                },
                "required": ["queries"],
                "additionalProperties": false
            }),
        });
    }

    if supports(api::ToolType::FileGlobV2) || supports(api::ToolType::FileGlob) {
        tools.push(ToolDefinition {
            name: FILE_GLOB.to_owned(),
            description: "Find files whose names match glob patterns.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "patterns": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Glob patterns, e.g. `**/*.rs`."
                    },
                    "search_dir": { "type": "string", "description": "Optional directory to search in." },
                    "max_matches": { "type": "integer", "description": "0 means no limit." }
                },
                "required": ["patterns"],
                "additionalProperties": false
            }),
        });
    }

    if supports(api::ToolType::SearchCodebase) {
        tools.push(ToolDefinition {
            name: SEARCH_CODEBASE.to_owned(),
            description: "Semantic search over an indexed codebase.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Natural-language search query." },
                    "path_filters": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional path prefixes to restrict the search to."
                    },
                    "codebase_path": { "type": "string", "description": "Optional absolute path of the codebase." }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        });
    }

    if supports(api::ToolType::ReadMcpResource) {
        tools.push(ToolDefinition {
            name: READ_MCP_RESOURCE.to_owned(),
            description: "Read a resource exposed by an MCP server.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "uri": { "type": "string", "description": "Resource URI." },
                    "server_id": { "type": "string", "description": "Optional MCP server id." }
                },
                "required": ["uri"],
                "additionalProperties": false
            }),
        });
    }

    if supports(api::ToolType::ReadSkill) {
        tools.push(ToolDefinition {
            name: READ_SKILL.to_owned(),
            description: "Read a skill's SKILL.md instructions.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Skill name." },
                    "skill_path": { "type": "string", "description": "Path to the SKILL.md file." },
                    "bundled_skill_id": { "type": "string", "description": "Id of a bundled skill." }
                },
                "required": ["name"],
                "additionalProperties": false
            }),
        });
    }

    if supports(api::ToolType::AskUserQuestion) {
        tools.push(ToolDefinition {
            name: ASK_USER_QUESTION.to_owned(),
            description: "Ask the user a multiple-choice question and wait for the answer."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "questions": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "question": { "type": "string" },
                                "options": {
                                    "type": "array",
                                    "items": { "type": "string" },
                                    "description": "Labels of the selectable options."
                                },
                                "recommended_option_index": { "type": "integer" },
                                "is_multiselect": { "type": "boolean" },
                                "supports_other": { "type": "boolean" }
                            },
                            "required": ["question", "options"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["questions"],
                "additionalProperties": false
            }),
        });
    }

    if supports(api::ToolType::InitProject) {
        tools.push(ToolDefinition {
            name: INIT_PROJECT.to_owned(),
            description:
                "Start the project setup flow: analyze the project and write its rules file."
                    .to_owned(),
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        });
    }

    if supports(api::ToolType::OpenCodeReview) {
        tools.push(ToolDefinition {
            name: OPEN_CODE_REVIEW.to_owned(),
            description: "Open the code review pane for the current changes.".to_owned(),
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        });
    }

    if supports(api::ToolType::FetchConversation) {
        tools.push(ToolDefinition {
            name: FETCH_CONVERSATION.to_owned(),
            description: "Fetch the tasks of another conversation by id.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "conversation_id": { "type": "string", "description": "Id of the conversation to fetch." }
                },
                "required": ["conversation_id"],
                "additionalProperties": false
            }),
        });
    }

    if supports(api::ToolType::ReadDocuments) {
        tools.push(ToolDefinition {
            name: READ_DOCUMENTS.to_owned(),
            description: "Read plan documents created in this conversation.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "documents": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "document_id": { "type": "string" },
                                "start_line": { "type": "integer" },
                                "end_line": { "type": "integer" }
                            },
                            "required": ["document_id"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["documents"],
                "additionalProperties": false
            }),
        });
    }

    if supports(api::ToolType::EditDocuments) {
        tools.push(ToolDefinition {
            name: EDIT_DOCUMENTS.to_owned(),
            description: "Edit existing plan documents with search/replace edits.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "edits": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "document_id": { "type": "string" },
                                "search": { "type": "string" },
                                "replace": { "type": "string" }
                            },
                            "required": ["document_id", "search", "replace"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["edits"],
                "additionalProperties": false
            }),
        });
    }

    if supports(api::ToolType::CreateDocuments) {
        tools.push(ToolDefinition {
            name: CREATE_DOCUMENTS.to_owned(),
            description: "Create new plan documents.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "documents": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "title": { "type": "string" },
                                "content": { "type": "string" }
                            },
                            "required": ["title", "content"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["documents"],
                "additionalProperties": false
            }),
        });
    }

    if supports(api::ToolType::CallMcpTool)
        && let Some(context) = mcp_context
    {
        collect_mcp_tools(context, &mut tools, &mut mcp_index);
    }

    (tools, mcp_index)
}

fn collect_mcp_tools(
    context: &api::request::McpContext,
    tools: &mut Vec<ToolDefinition>,
    index: &mut McpIndex,
) {
    for server in &context.servers {
        for tool in &server.tools {
            let llm_name = mcp_llm_name(&server.name, &tool.name);
            let parameters = tool
                .input_schema
                .as_ref()
                .map(struct_to_json)
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));

            tools.push(ToolDefinition {
                name: llm_name.clone(),
                description: if tool.description.is_empty() {
                    format!("MCP tool {} from server {}", tool.name, server.name)
                } else {
                    tool.description.clone()
                },
                parameters,
            });

            index.insert(McpToolRef {
                llm_name,
                server_id: server.id.clone(),
                server_name: server.name.clone(),
                tool_name: tool.name.clone(),
                identity: server.identity.clone(),
            });
        }
    }

    // Legacy flat tool list (older clients / feature-flag off).
    #[allow(deprecated)]
    for tool in &context.tools {
        let llm_name = mcp_llm_name("mcp", &tool.name);
        if index.get(&llm_name).is_some() {
            continue;
        }
        let parameters = tool
            .input_schema
            .as_ref()
            .map(struct_to_json)
            .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
        tools.push(ToolDefinition {
            name: llm_name.clone(),
            description: tool.description.clone(),
            parameters,
        });
        index.insert(McpToolRef {
            llm_name,
            server_id: String::new(),
            server_name: "mcp".to_owned(),
            tool_name: tool.name.clone(),
            identity: None,
        });
    }
}

/// Function names must stay within `[A-Za-z0-9_-]{1,64}` for OpenAI-compatible APIs.
fn mcp_llm_name(server_name: &str, tool_name: &str) -> String {
    let sanitize = |value: &str| -> String {
        value
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    let mut name = format!(
        "{MCP_TOOL_PREFIX}{}__{}",
        sanitize(server_name),
        sanitize(tool_name)
    );
    name.truncate(64);
    name
}

/// Converts a model tool call into the protobuf tool call the client executes.
///
/// Returns `None` for an unknown tool or malformed arguments, so the caller can surface
/// the problem to the model instead of executing something wrong.
pub fn build_tool_call(
    tool_call_id: String,
    name: &str,
    arguments: &Value,
    mcp_index: &McpIndex,
) -> Option<api::message::ToolCall> {
    let tool = match name {
        RUN_SHELL_COMMAND => {
            let command = str_arg(arguments, "command")?;
            let is_read_only = bool_arg(arguments, "is_read_only").unwrap_or(false);
            api::message::tool_call::Tool::RunShellCommand(api::message::tool_call::RunShellCommand {
                command,
                is_read_only,
                uses_pager: false,
                citations: Vec::new(),
                is_risky: false,
                wait_until_complete_value: Some(
                    api::message::tool_call::run_shell_command::WaitUntilCompleteValue::WaitUntilComplete(true),
                ),
                // 1 == READ_ONLY; anything else stays unspecified so the client's own
                // permission model decides.
                risk_category: if is_read_only { 1 } else { 0 },
            })
        }
        READ_FILES => {
            let files = arguments.get("files")?.as_array()?;
            let mut proto_files = Vec::with_capacity(files.len());
            for file in files {
                let path = str_arg(file, "path")?;
                let mut line_ranges = Vec::new();
                if let (Some(start), Some(end)) =
                    (u32_arg(file, "start_line"), u32_arg(file, "end_line"))
                {
                    line_ranges.push(api::FileContentLineRange { start, end });
                }
                proto_files.push(api::message::tool_call::read_files::File {
                    name: path,
                    line_ranges,
                });
            }
            if proto_files.is_empty() {
                return None;
            }
            api::message::tool_call::Tool::ReadFiles(api::message::tool_call::ReadFiles {
                files: proto_files,
            })
        }
        APPLY_FILE_DIFFS => {
            let summary = str_arg(arguments, "summary").unwrap_or_default();
            let mut diffs = Vec::new();
            for edit in array_arg(arguments, "edits") {
                diffs.push(api::message::tool_call::apply_file_diffs::FileDiff {
                    file_path: str_arg(edit, "file_path")?,
                    search: str_arg(edit, "search")?,
                    replace: str_arg(edit, "replace")?,
                });
            }
            let mut new_files = Vec::new();
            for file in array_arg(arguments, "new_files") {
                new_files.push(api::message::tool_call::apply_file_diffs::NewFile {
                    file_path: str_arg(file, "file_path")?,
                    content: str_arg(file, "content")?,
                    allow_overwrite: bool_arg(file, "allow_overwrite").unwrap_or(false),
                });
            }
            let mut deleted_files = Vec::new();
            for path in array_arg(arguments, "deleted_files") {
                let path = path.as_str()?.to_owned();
                deleted_files.push(api::message::tool_call::apply_file_diffs::DeleteFile {
                    file_path: path,
                });
            }
            if diffs.is_empty() && new_files.is_empty() && deleted_files.is_empty() {
                return None;
            }
            api::message::tool_call::Tool::ApplyFileDiffs(api::message::tool_call::ApplyFileDiffs {
                summary,
                diffs,
                new_files,
                deleted_files,
                v4a_updates: Vec::new(),
            })
        }
        GREP => {
            let queries: Vec<String> = array_arg(arguments, "queries")
                .iter()
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect();
            if queries.is_empty() {
                return None;
            }
            api::message::tool_call::Tool::Grep(api::message::tool_call::Grep {
                queries,
                path: str_arg(arguments, "path").unwrap_or_default(),
            })
        }
        FILE_GLOB => {
            let patterns: Vec<String> = array_arg(arguments, "patterns")
                .iter()
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect();
            if patterns.is_empty() {
                return None;
            }
            api::message::tool_call::Tool::FileGlobV2(api::message::tool_call::FileGlobV2 {
                patterns,
                search_dir: str_arg(arguments, "search_dir").unwrap_or_default(),
                max_matches: i32_arg(arguments, "max_matches").unwrap_or(0),
                max_depth: 0,
                min_depth: 0,
            })
        }
        SEARCH_CODEBASE => {
            api::message::tool_call::Tool::SearchCodebase(api::message::tool_call::SearchCodebase {
                query: str_arg(arguments, "query")?,
                path_filters: array_arg(arguments, "path_filters")
                    .iter()
                    .filter_map(|value| value.as_str().map(str::to_owned))
                    .collect(),
                codebase_path: str_arg(arguments, "codebase_path").unwrap_or_default(),
            })
        }
        READ_MCP_RESOURCE => api::message::tool_call::Tool::ReadMcpResource(
            api::message::tool_call::ReadMcpResource {
                uri: str_arg(arguments, "uri")?,
                server_id: str_arg(arguments, "server_id").unwrap_or_default(),
                server_identity: None,
            },
        ),
        READ_SKILL => {
            let name_arg = str_arg(arguments, "name").unwrap_or_default();
            let skill_reference = if let Some(path) = str_arg(arguments, "skill_path") {
                Some(api::message::tool_call::read_skill::SkillReference::SkillPath(path))
            } else {
                str_arg(arguments, "bundled_skill_id")
                    .map(api::message::tool_call::read_skill::SkillReference::BundledSkillId)
            };
            api::message::tool_call::Tool::ReadSkill(api::message::tool_call::ReadSkill {
                skill_reference,
                name: name_arg,
            })
        }
        ASK_USER_QUESTION => {
            let mut questions = Vec::new();
            for (index, question) in array_arg(arguments, "questions").iter().enumerate() {
                let text = str_arg(question, "question")?;
                let options: Vec<api::ask_user_question::Option> = array_arg(question, "options")
                    .iter()
                    .filter_map(|value| value.as_str())
                    .map(|label| api::ask_user_question::Option {
                        label: label.to_owned(),
                    })
                    .collect();
                if options.is_empty() {
                    return None;
                }
                questions.push(api::ask_user_question::Question {
                    question_id: format!("q{}", index + 1),
                    question: text,
                    question_type: Some(
                        api::ask_user_question::question::QuestionType::MultipleChoice(
                            api::ask_user_question::MultipleChoice {
                                options,
                                recommended_option_index: i32_arg(
                                    question,
                                    "recommended_option_index",
                                )
                                .unwrap_or(-1),
                                is_multiselect: bool_arg(question, "is_multiselect")
                                    .unwrap_or(false),
                                supports_other: bool_arg(question, "supports_other")
                                    .unwrap_or(true),
                            },
                        ),
                    ),
                });
            }
            if questions.is_empty() {
                return None;
            }
            api::message::tool_call::Tool::AskUserQuestion(api::AskUserQuestion { questions })
        }
        INIT_PROJECT => {
            api::message::tool_call::Tool::InitProject(api::message::tool_call::InitProject {})
        }
        OPEN_CODE_REVIEW => api::message::tool_call::Tool::OpenCodeReview(
            api::message::tool_call::OpenCodeReview {},
        ),
        FETCH_CONVERSATION => api::message::tool_call::Tool::FetchConversation(
            api::message::tool_call::FetchConversation {
                conversation_id: str_arg(arguments, "conversation_id")?,
            },
        ),
        READ_DOCUMENTS => {
            let mut documents = Vec::new();
            for document in array_arg(arguments, "documents") {
                let mut line_ranges = Vec::new();
                if let (Some(start), Some(end)) = (
                    u32_arg(document, "start_line"),
                    u32_arg(document, "end_line"),
                ) {
                    line_ranges.push(api::FileContentLineRange { start, end });
                }
                documents.push(api::message::tool_call::read_documents::Document {
                    document_id: str_arg(document, "document_id")?,
                    line_ranges,
                });
            }
            if documents.is_empty() {
                return None;
            }
            api::message::tool_call::Tool::ReadDocuments(api::message::tool_call::ReadDocuments {
                documents,
            })
        }
        EDIT_DOCUMENTS => {
            let mut diffs = Vec::new();
            for edit in array_arg(arguments, "edits") {
                diffs.push(api::message::tool_call::edit_documents::DocumentDiff {
                    document_id: str_arg(edit, "document_id")?,
                    search: str_arg(edit, "search")?,
                    replace: str_arg(edit, "replace")?,
                });
            }
            if diffs.is_empty() {
                return None;
            }
            api::message::tool_call::Tool::EditDocuments(api::message::tool_call::EditDocuments {
                diffs,
            })
        }
        CREATE_DOCUMENTS => {
            let mut new_documents = Vec::new();
            for document in array_arg(arguments, "documents") {
                new_documents.push(api::message::tool_call::create_documents::NewDocument {
                    content: str_arg(document, "content")?,
                    title: str_arg(document, "title")?,
                });
            }
            if new_documents.is_empty() {
                return None;
            }
            api::message::tool_call::Tool::CreateDocuments(
                api::message::tool_call::CreateDocuments { new_documents },
            )
        }
        other => {
            let mcp_tool = mcp_index.get(other)?;
            let args = json_to_struct(arguments)?;
            api::message::tool_call::Tool::CallMcpTool(api::message::tool_call::CallMcpTool {
                name: mcp_tool.tool_name.clone(),
                args: Some(args),
                server_id: mcp_tool.server_id.clone(),
                server_identity: mcp_tool.identity.clone(),
            })
        }
    };

    Some(api::message::ToolCall {
        tool_call_id,
        tool: Some(tool),
    })
}

/// Rebuilds the model-facing name and arguments of a tool call already stored in history.
///
/// Used when replaying a conversation back to a provider.
#[allow(deprecated)]
pub fn describe_tool_call(
    call: &api::message::ToolCall,
    mcp_index: &McpIndex,
) -> Option<(String, Value)> {
    use api::message::tool_call::Tool;

    let tool = call.tool.as_ref()?;
    let described = match tool {
        Tool::RunShellCommand(command) => (
            RUN_SHELL_COMMAND.to_owned(),
            json!({
                "command": command.command,
                "is_read_only": command.is_read_only,
            }),
        ),
        Tool::ReadFiles(read) => (
            READ_FILES.to_owned(),
            json!({
                "files": read.files.iter().map(|file| {
                    let range = file.line_ranges.first();
                    json!({
                        "path": file.name,
                        "start_line": range.map(|r| r.start),
                        "end_line": range.map(|r| r.end),
                    })
                }).collect::<Vec<_>>(),
            }),
        ),
        Tool::ApplyFileDiffs(diffs) => (
            APPLY_FILE_DIFFS.to_owned(),
            json!({
                "summary": diffs.summary,
                "edits": diffs.diffs.iter().map(|diff| json!({
                    "file_path": diff.file_path,
                    "search": diff.search,
                    "replace": diff.replace,
                })).collect::<Vec<_>>(),
                "new_files": diffs.new_files.iter().map(|file| json!({
                    "file_path": file.file_path,
                    "content": file.content,
                })).collect::<Vec<_>>(),
                "deleted_files": diffs.deleted_files.iter().map(|file| file.file_path.clone()).collect::<Vec<_>>(),
            }),
        ),
        Tool::Grep(grep) => (
            GREP.to_owned(),
            json!({ "queries": grep.queries, "path": grep.path }),
        ),
        Tool::FileGlobV2(glob) => (
            FILE_GLOB.to_owned(),
            json!({
                "patterns": glob.patterns,
                "search_dir": glob.search_dir,
                "max_matches": glob.max_matches,
            }),
        ),
        Tool::FileGlob(glob) => (
            FILE_GLOB.to_owned(),
            json!({ "patterns": glob.patterns, "search_dir": glob.path }),
        ),
        Tool::SearchCodebase(search) => (
            SEARCH_CODEBASE.to_owned(),
            json!({
                "query": search.query,
                "path_filters": search.path_filters,
                "codebase_path": search.codebase_path,
            }),
        ),
        Tool::ReadMcpResource(resource) => (
            READ_MCP_RESOURCE.to_owned(),
            json!({ "uri": resource.uri, "server_id": resource.server_id }),
        ),
        Tool::CallMcpTool(call) => {
            let name = mcp_index
                .llm_name_for(&call.server_id, &call.name)
                .map(str::to_owned)
                .unwrap_or_else(|| mcp_llm_name("mcp", &call.name));
            (
                name,
                call.args
                    .as_ref()
                    .map(struct_to_json)
                    .unwrap_or_else(|| json!({})),
            )
        }
        Tool::ReadSkill(skill) => (
            READ_SKILL.to_owned(),
            json!({
                "name": skill.name,
                "skill_path": skill.skill_reference.as_ref().and_then(|reference| match reference {
                    api::message::tool_call::read_skill::SkillReference::SkillPath(path) => Some(path.clone()),
                    _ => None,
                }),
                "bundled_skill_id": skill.skill_reference.as_ref().and_then(|reference| match reference {
                    api::message::tool_call::read_skill::SkillReference::BundledSkillId(id) => Some(id.clone()),
                    _ => None,
                }),
            }),
        ),
        Tool::AskUserQuestion(ask) => (
            ASK_USER_QUESTION.to_owned(),
            json!({
                "questions": ask.questions.iter().map(|question| {
                    let multiple_choice = question
                        .question_type
                        .as_ref()
                        .map(|api::ask_user_question::question::QuestionType::MultipleChoice(mc)| mc);
                    json!({
                        "question": question.question,
                        "options": multiple_choice.map(|mc| mc.options.iter().map(|o| o.label.clone()).collect::<Vec<_>>()).unwrap_or_default(),
                    })
                }).collect::<Vec<_>>(),
            }),
        ),
        Tool::InitProject(_) => (INIT_PROJECT.to_owned(), json!({})),
        Tool::OpenCodeReview(_) => (OPEN_CODE_REVIEW.to_owned(), json!({})),
        Tool::FetchConversation(fetch) => (
            FETCH_CONVERSATION.to_owned(),
            json!({"conversation_id": fetch.conversation_id}),
        ),
        Tool::ReadDocuments(read) => (
            READ_DOCUMENTS.to_owned(),
            json!({
                "documents": read.documents.iter().map(|document| {
                    let range = document.line_ranges.first();
                    json!({
                        "document_id": document.document_id,
                        "start_line": range.map(|r| r.start),
                        "end_line": range.map(|r| r.end),
                    })
                }).collect::<Vec<_>>(),
            }),
        ),
        Tool::EditDocuments(edit) => (
            EDIT_DOCUMENTS.to_owned(),
            json!({
                "edits": edit.diffs.iter().map(|diff| json!({
                    "document_id": diff.document_id,
                    "search": diff.search,
                    "replace": diff.replace,
                })).collect::<Vec<_>>(),
            }),
        ),
        Tool::CreateDocuments(create) => (
            CREATE_DOCUMENTS.to_owned(),
            json!({
                "documents": create.new_documents.iter().map(|document| json!({
                    "title": document.title,
                    "content": document.content,
                })).collect::<Vec<_>>(),
            }),
        ),
        // Tools this build does not map (computer use, orchestration, long-running
        // command control, ...) are replayed as an opaque note rather than dropped, so
        // history stays coherent.
        other => {
            let name = opaque_tool_name(other);
            (name, json!({}))
        }
    };

    Some(described)
}

fn opaque_tool_name(tool: &api::message::tool_call::Tool) -> String {
    let debug = format!("{tool:?}");
    let variant = debug.split('(').next().unwrap_or("unknown").to_owned();
    format!("unavailable_{}", to_snake_case(&variant))
}

fn to_snake_case(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for (index, ch) in value.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if index > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn str_arg(value: &Value, key: &str) -> Option<String> {
    value.get(key)?.as_str().map(str::to_owned)
}

fn bool_arg(value: &Value, key: &str) -> Option<bool> {
    value.get(key)?.as_bool()
}

fn u32_arg(value: &Value, key: &str) -> Option<u32> {
    value.get(key)?.as_u64().map(|v| v as u32)
}

fn i32_arg(value: &Value, key: &str) -> Option<i32> {
    value.get(key)?.as_i64().map(|v| v as i32)
}

fn array_arg<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// `prost_types::Struct` → `serde_json::Value`.
pub fn struct_to_json(structure: &prost_types::Struct) -> Value {
    let mut map = serde_json::Map::with_capacity(structure.fields.len());
    for (key, value) in &structure.fields {
        map.insert(key.clone(), prost_value_to_json(value));
    }
    Value::Object(map)
}

fn prost_value_to_json(value: &prost_types::Value) -> Value {
    use prost_types::value::Kind;
    match value.kind.as_ref() {
        Some(Kind::NullValue(_)) | None => Value::Null,
        Some(Kind::NumberValue(number)) => serde_json::Number::from_f64(*number)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        Some(Kind::StringValue(text)) => Value::String(text.clone()),
        Some(Kind::BoolValue(flag)) => Value::Bool(*flag),
        Some(Kind::StructValue(structure)) => struct_to_json(structure),
        Some(Kind::ListValue(list)) => {
            Value::Array(list.values.iter().map(prost_value_to_json).collect())
        }
    }
}

/// `serde_json::Value` → `prost_types::Struct`. Returns `None` for non-objects.
pub fn json_to_struct(value: &Value) -> Option<prost_types::Struct> {
    let object = value.as_object()?;
    let mut fields = std::collections::BTreeMap::new();
    for (key, item) in object {
        fields.insert(key.clone(), json_to_prost_value(item));
    }
    Some(prost_types::Struct { fields })
}

fn json_to_prost_value(value: &Value) -> prost_types::Value {
    use prost_types::value::Kind;
    let kind = match value {
        Value::Null => Kind::NullValue(0),
        Value::Bool(flag) => Kind::BoolValue(*flag),
        Value::Number(number) => Kind::NumberValue(number.as_f64().unwrap_or_default()),
        Value::String(text) => Kind::StringValue(text.clone()),
        Value::Array(items) => Kind::ListValue(prost_types::ListValue {
            values: items.iter().map(json_to_prost_value).collect(),
        }),
        Value::Object(_) => Kind::StructValue(json_to_struct(value).unwrap_or_default()),
    };
    prost_types::Value { kind: Some(kind) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_command_round_trip() {
        let (tools, index) = tool_definitions(&[api::ToolType::RunShellCommand as i32], None);
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, RUN_SHELL_COMMAND);

        let call = build_tool_call(
            "call_1".to_owned(),
            RUN_SHELL_COMMAND,
            &json!({"command": "ls -la", "is_read_only": true}),
            &index,
        )
        .expect("tool call");
        let Some(api::message::tool_call::Tool::RunShellCommand(ref command)) = call.tool else {
            panic!("expected a shell command");
        };
        assert_eq!(command.command, "ls -la");
        assert!(command.is_read_only);
        assert_eq!(command.risk_category, 1);

        let (name, args) = describe_tool_call(&call, &index).expect("describe");
        assert_eq!(name, RUN_SHELL_COMMAND);
        assert_eq!(args["command"], "ls -la");
    }

    #[test]
    fn unsupported_tools_are_not_advertised() {
        let (tools, _) = tool_definitions(&[api::ToolType::Grep as i32], None);
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, GREP);
    }

    #[test]
    fn malformed_arguments_are_rejected() {
        let (_, index) = tool_definitions(&[api::ToolType::RunShellCommand as i32], None);
        assert!(build_tool_call("id".to_owned(), RUN_SHELL_COMMAND, &json!({}), &index).is_none());
        assert!(build_tool_call("id".to_owned(), "nope", &json!({}), &index).is_none());
    }

    #[test]
    fn file_edits_map_to_diffs() {
        let (_, index) = tool_definitions(&[api::ToolType::ApplyFileDiffs as i32], None);
        let call = build_tool_call(
            "id".to_owned(),
            APPLY_FILE_DIFFS,
            &json!({
                "summary": "add greeting",
                "edits": [{"file_path": "a.rs", "search": "old", "replace": "new"}],
                "new_files": [{"file_path": "b.rs", "content": "fn main() {}"}],
            }),
            &index,
        )
        .expect("tool call");
        let Some(api::message::tool_call::Tool::ApplyFileDiffs(ref diffs)) = call.tool else {
            panic!("expected file diffs");
        };
        assert_eq!(diffs.diffs.len(), 1);
        assert_eq!(diffs.new_files.len(), 1);
        assert_eq!(diffs.summary, "add greeting");
    }

    #[test]
    fn mcp_tools_are_exposed_and_mapped_back() {
        let context = api::request::McpContext {
            servers: vec![api::request::mcp_context::McpServer {
                id: "server-1".to_owned(),
                name: "my server".to_owned(),
                description: String::new(),
                identity: None,
                resources: Vec::new(),
                tools: vec![api::request::mcp_context::McpTool {
                    name: "search".to_owned(),
                    description: "search things".to_owned(),
                    input_schema: json_to_struct(&json!({"type": "object", "properties": {}})),
                }],
            }],
            ..Default::default()
        };
        let (tools, index) = tool_definitions(&[api::ToolType::CallMcpTool as i32], Some(&context));
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "mcp__my_server__search");

        let call = build_tool_call(
            "id".to_owned(),
            "mcp__my_server__search",
            &json!({"query": "hi"}),
            &index,
        )
        .expect("tool call");
        let Some(api::message::tool_call::Tool::CallMcpTool(ref mcp)) = call.tool else {
            panic!("expected an mcp call");
        };
        assert_eq!(mcp.name, "search");
        assert_eq!(mcp.server_id, "server-1");

        let (name, args) = describe_tool_call(&call, &index).expect("describe");
        assert_eq!(name, "mcp__my_server__search");
        assert_eq!(args["query"], "hi");
    }
}
