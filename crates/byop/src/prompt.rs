//! System prompt rendering.
//!
//! The prompt is a minijinja template. The built-in one can be replaced wholesale by
//! pointing `system_prompt_path` at a file (or by setting `system_prompt` inline in
//! `byop.json`), which is how the system prompt is opened up for customization.

use std::path::PathBuf;

use minijinja::{Environment, context};

use crate::config::ByopConfig;
use crate::types::ToolDefinition;

/// The default template. Kept deliberately provider-neutral: it describes the agent and
/// its tools, not any particular model vendor.
pub const DEFAULT_SYSTEM_PROMPT: &str = r#"You are an agentic coding assistant running inside a terminal on the user's machine.
You can read and edit files, search the codebase, run shell commands and call MCP tools.

Environment
- Operating system: {{ os }}
- Shell: {{ shell }}
- Working directory: {{ cwd }}
- Model: {{ model }} ({{ provider }})

Rules
- Prefer reading a file before editing it.
- Make the smallest change that solves the problem; do not refactor unrelated code.
- When you run a command, explain briefly what it does if it is not obvious.
- If a tool call fails, read the error and adjust instead of retrying blindly.
- Answer concisely. Reference code as file_path:line_number.
{% if tools %}

Available tools: {{ tool_names | join(", ") }}.
Call tools when you need information or need to change something; do not guess file contents.
{% endif %}
"#;

/// Values available to the template.
#[derive(Clone, Debug, Default)]
pub struct PromptContext {
    pub os: String,
    pub shell: String,
    pub cwd: String,
    pub model: String,
    pub provider: String,
    /// Extra context blocks appended by the client (rules, project context, ...).
    pub extra: Vec<String>,
}

impl PromptContext {
    pub fn from_env(config: &ByopConfig) -> Self {
        Self {
            os: std::env::consts::OS.to_owned(),
            shell: std::env::var("SHELL").unwrap_or_else(|_| "unknown".to_owned()),
            cwd: std::env::current_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            model: config.model.clone(),
            provider: config.provider.display_name().to_owned(),
            extra: Vec::new(),
        }
    }
}

/// Renders the system prompt for one request.
pub fn render_system_prompt(
    config: &ByopConfig,
    context: &PromptContext,
    tools: &[ToolDefinition],
) -> String {
    let template = load_template(config).unwrap_or_else(|| DEFAULT_SYSTEM_PROMPT.to_owned());
    let tool_names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();

    let env = Environment::new();
    let rendered = env
        .render_str(
            &template,
            context! {
                os => context.os.as_str(),
                shell => context.shell.as_str(),
                cwd => context.cwd.as_str(),
                model => context.model.as_str(),
                provider => context.provider.as_str(),
                tools => !tools.is_empty(),
                tool_names => tool_names,
                extra => context.extra.clone(),
            },
        )
        .unwrap_or_else(|err| {
            tracing::warn!("byop: system prompt template failed to render ({err}); using default");
            let fallback = Environment::new();
            fallback
                .render_str(DEFAULT_SYSTEM_PROMPT, context! { os => "", shell => "", cwd => "", model => "", provider => "", tools => false, tool_names => Vec::<&str>::new(), extra => Vec::<String>::new() })
                .unwrap_or_else(|_| DEFAULT_SYSTEM_PROMPT.to_owned())
        });

    let mut prompt = rendered;
    for block in &context.extra {
        if !block.trim().is_empty() {
            prompt.push_str(
                "

",
            );
            prompt.push_str(block.trim());
        }
    }
    prompt
}

/// Resolves the template source: inline config first, then a file path.
fn load_template(config: &ByopConfig) -> Option<String> {
    if let Some(inline) = config
        .system_prompt
        .as_ref()
        .filter(|s| !s.trim().is_empty())
    {
        return Some(inline.clone());
    }
    let path = config.system_prompt_path.as_ref()?;
    let path = expand_tilde(path);
    match std::fs::read_to_string(&path) {
        Ok(contents) => Some(contents),
        Err(err) => {
            tracing::warn!(
                "byop: could not read system prompt {}: {err}",
                path.display()
            );
            None
        }
    }
}

fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\"))
        && let Some(home) = ByopConfig::home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProviderKind;

    fn tools() -> Vec<ToolDefinition> {
        vec![ToolDefinition {
            name: "run_shell_command".to_owned(),
            description: "run a command".to_owned(),
            parameters: serde_json::json!({"type": "object"}),
        }]
    }

    #[test]
    fn default_template_renders() {
        let config = ByopConfig {
            enabled: true,
            provider: ProviderKind::Deepseek,
            model: "deepseek-reasoner".to_owned(),
            ..Default::default()
        };
        let context = PromptContext {
            os: "macos".to_owned(),
            shell: "/bin/zsh".to_owned(),
            cwd: "/tmp".to_owned(),
            model: config.model.clone(),
            provider: "DeepSeek".to_owned(),
            extra: Vec::new(),
        };
        let prompt = render_system_prompt(&config, &context, &tools());
        assert!(prompt.contains("macos"));
        assert!(prompt.contains("deepseek-reasoner"));
        assert!(prompt.contains("run_shell_command"));
    }

    #[test]
    fn custom_template_is_used_and_extra_blocks_appended() {
        let config = ByopConfig {
            system_prompt: Some("You are {{ model }} in {{ cwd }}.".to_owned()),
            model: "m".to_owned(),
            ..Default::default()
        };
        let context = PromptContext {
            cwd: "/x".to_owned(),
            model: "m".to_owned(),
            extra: vec!["PROJECT RULE: be terse".to_owned()],
            ..Default::default()
        };
        let prompt = render_system_prompt(&config, &context, &[]);
        assert!(prompt.starts_with("You are m in /x."));
        assert!(prompt.contains("PROJECT RULE: be terse"));
    }

    #[test]
    fn broken_template_falls_back_to_default() {
        let config = ByopConfig {
            system_prompt: Some("{% for x in %}".to_owned()),
            ..Default::default()
        };
        let prompt = render_system_prompt(&config, &PromptContext::default(), &[]);
        assert!(prompt.contains("agentic coding assistant"));
    }
}
