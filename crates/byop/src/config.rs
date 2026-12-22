//! BYOP configuration.
//!
//! Everything lives in a plain local file (`~/.warko/byop.json` by default) so that no
//! account, keychain or cloud sync is involved. Environment variables override the file,
//! which makes it easy to point a single build at different endpoints.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Which wire protocol to speak.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    /// Any OpenAI `/chat/completions` endpoint: OpenAI, OpenRouter, vLLM, LiteLLM, OneAPI,
    /// SiliconFlow, and every other relay/中转站.
    OpenaiCompatible,
    /// Anthropic Messages API (Claude).
    Anthropic,
    /// Google Gemini `generateContent`.
    Gemini,
    /// DeepSeek — OpenAI-compatible, including `reasoning_content` thinking output.
    Deepseek,
    /// Local Ollama (`http://127.0.0.1:11434/v1`).
    Ollama,
    /// Local LM Studio (`http://127.0.0.1:1234/v1`).
    LmStudio,
}

impl ProviderKind {
    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::OpenaiCompatible => "https://api.openai.com/v1",
            Self::Anthropic => "https://api.anthropic.com",
            Self::Gemini => "https://generativelanguage.googleapis.com",
            Self::Deepseek => "https://api.deepseek.com/v1",
            Self::Ollama => "http://127.0.0.1:11434/v1",
            Self::LmStudio => "http://127.0.0.1:1234/v1",
        }
    }

    /// Whether an API key is required. Local servers usually run without one.
    pub fn requires_api_key(self) -> bool {
        !matches!(self, Self::Ollama | Self::LmStudio)
    }

    /// Whether this provider speaks the OpenAI chat-completions protocol.
    pub fn is_openai_protocol(self) -> bool {
        matches!(
            self,
            Self::OpenaiCompatible | Self::Deepseek | Self::Ollama | Self::LmStudio
        )
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::OpenaiCompatible => "OpenAI-compatible",
            Self::Anthropic => "Anthropic",
            Self::Gemini => "Gemini",
            Self::Deepseek => "DeepSeek",
            Self::Ollama => "Ollama",
            Self::LmStudio => "LM Studio",
        }
    }
}

/// Thinking / reasoning configuration.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThinkingConfig {
    pub enabled: bool,
    /// Anthropic extended-thinking budget.
    pub budget_tokens: Option<u32>,
    /// `low` / `medium` / `high`, for providers that take an effort level.
    pub effort: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ByopConfig {
    /// Master switch. When false the app keeps talking to the official gateway.
    pub enabled: bool,
    pub provider: ProviderKind,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub thinking: ThinkingConfig,
    /// Extra headers, e.g. `{"HTTP-Referer": "..."}` for OpenRouter.
    pub extra_headers: BTreeMap<String, String>,
    /// Path to a minijinja system-prompt template. Overrides the built-in one.
    pub system_prompt_path: Option<String>,
    /// Inline system-prompt template; used when `system_prompt_path` is unset.
    pub system_prompt: Option<String>,
    /// Request timeout in seconds.
    pub timeout_secs: u64,
}

impl Default for ByopConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: ProviderKind::OpenaiCompatible,
            base_url: String::new(),
            api_key: String::new(),
            model: String::new(),
            max_tokens: None,
            temperature: None,
            thinking: ThinkingConfig::default(),
            extra_headers: BTreeMap::new(),
            system_prompt_path: None,
            system_prompt: None,
            timeout_secs: 600,
        }
    }
}

struct CachedFileConfig {
    checked_at: instant::Instant,
    path: PathBuf,
    modified: Option<std::time::SystemTime>,
    config: ByopConfig,
}

static CONFIG_CACHE: std::sync::OnceLock<std::sync::Mutex<Option<CachedFileConfig>>> =
    std::sync::OnceLock::new();

const CONFIG_STAT_TTL: std::time::Duration = std::time::Duration::from_millis(500);

impl ByopConfig {
    /// Best-effort user home directory across Unix and Windows.
    pub fn home_dir() -> Option<PathBuf> {
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }

    /// Directory holding BYOP state. `WARKO_CONFIG_DIR` overrides the default.
    pub fn config_dir() -> PathBuf {
        if let Some(dir) = std::env::var_os("WARKO_CONFIG_DIR") {
            return PathBuf::from(dir);
        }
        Self::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".warko")
    }

    pub fn config_path() -> PathBuf {
        Self::config_dir().join("byop.json")
    }

    /// Reads the config file (cached by mtime for render-path callers) and applies
    /// environment overrides.
    ///
    /// A missing or malformed file yields the defaults, so a broken edit can never
    /// stop the app from starting.
    pub fn load() -> Self {
        let mut config = Self::load_file_cached();
        config.apply_env_overrides();
        config.resolve_defaults();
        config
    }

    fn load_file_cached() -> Self {
        let path = Self::config_path();
        let now = instant::Instant::now();
        let cache_mutex = CONFIG_CACHE.get_or_init(|| std::sync::Mutex::new(None));

        if let Ok(guard) = cache_mutex.lock()
            && let Some(cached) = guard.as_ref()
            && cached.path == path
            && now.duration_since(cached.checked_at) < CONFIG_STAT_TTL
        {
            return cached.config.clone();
        }

        let modified = std::fs::metadata(&path)
            .ok()
            .and_then(|meta| meta.modified().ok());

        if let Ok(mut guard) = cache_mutex.lock()
            && let Some(cached) = guard.as_mut()
            && cached.path == path
            && cached.modified == modified
        {
            cached.checked_at = now;
            return cached.config.clone();
        }

        let parsed = match std::fs::read_to_string(&path) {
            Ok(contents) => serde_json::from_str::<ByopConfig>(&contents).unwrap_or_else(|err| {
                tracing::warn!("byop: ignoring malformed config: {err}");
                ByopConfig::default()
            }),
            Err(_) => ByopConfig::default(),
        };

        if let Ok(mut guard) = cache_mutex.lock() {
            *guard = Some(CachedFileConfig {
                checked_at: now,
                path,
                modified,
                config: parsed.clone(),
            });
        }

        parsed
    }

    pub fn save(&self) -> std::io::Result<()> {
        let dir = Self::config_dir();
        std::fs::create_dir_all(&dir)?;
        let path = Self::config_path();
        let contents = serde_json::to_string_pretty(self)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
        std::fs::write(&path, contents)?;
        // The file holds API keys: keep it readable by the owner only.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        if let Some(cache_mutex) = CONFIG_CACHE.get()
            && let Ok(mut guard) = cache_mutex.lock()
        {
            *guard = None;
        }
        Ok(())
    }

    fn resolve_defaults(&mut self) {
        if self.base_url.trim().is_empty() {
            self.base_url = self.provider.default_base_url().to_owned();
        }
    }

    fn apply_env_overrides(&mut self) {
        if let Some(value) = env_non_empty("WARKO_BYOP_ENABLED") {
            self.enabled = matches!(value.to_ascii_lowercase().as_str(), "1" | "true" | "yes");
        }
        if let Some(value) = env_non_empty("WARKO_BYOP_PROVIDER") {
            match serde_json::from_value::<ProviderKind>(serde_json::Value::String(value.clone())) {
                Ok(provider) => self.provider = provider,
                Err(_) => tracing::warn!("byop: unknown WARKO_BYOP_PROVIDER value: {value}"),
            }
        }
        if let Some(value) = env_non_empty("WARKO_BYOP_BASE_URL") {
            self.base_url = value;
        }
        if let Some(value) = env_non_empty("WARKO_BYOP_API_KEY") {
            self.api_key = value;
        }
        if let Some(value) = env_non_empty("WARKO_BYOP_MODEL") {
            self.model = value;
        }
        if let Some(value) = env_non_empty("WARKO_BYOP_SYSTEM_PROMPT_PATH") {
            self.system_prompt_path = Some(value);
        }
    }

    /// Whether a BYOP turn can actually be served with this config.
    pub fn is_usable(&self) -> bool {
        let effective_base = self.effective_base_url();
        self.enabled
            && !self.model.trim().is_empty()
            && !effective_base.is_empty()
            && (!self.provider.requires_api_key() || !self.api_key.trim().is_empty())
    }

    fn effective_base_url(&self) -> &str {
        let trimmed = self.base_url.trim();
        if trimmed.is_empty() {
            self.provider.default_base_url()
        } else {
            trimmed
        }
    }

    /// Base URL without a trailing slash, falling back to the provider's default URL.
    pub fn normalized_base_url(&self) -> String {
        self.effective_base_url().trim_end_matches('/').to_owned()
    }
}

fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_overrides_apply() {
        // SAFETY: single-threaded test, no other thread reads these variables.
        unsafe {
            std::env::set_var("WARKO_BYOP_ENABLED", "true");
            std::env::set_var("WARKO_BYOP_MODEL", "gpt-4o-mini");
            std::env::set_var("WARKO_BYOP_BASE_URL", "https://relay.example.com/v1/");
        }
        let mut config = ByopConfig::default();
        config.apply_env_overrides();
        config.resolve_defaults();
        assert!(config.enabled);
        assert_eq!(config.model, "gpt-4o-mini");
        assert_eq!(config.normalized_base_url(), "https://relay.example.com/v1");
        unsafe {
            std::env::remove_var("WARKO_BYOP_ENABLED");
            std::env::remove_var("WARKO_BYOP_MODEL");
            std::env::remove_var("WARKO_BYOP_BASE_URL");
        }
    }

    #[test]
    fn omitted_base_url_uses_selected_provider_default() {
        let config: ByopConfig = serde_json::from_str(
            r#"{"enabled": true, "provider": "anthropic", "api_key": "sk-ant", "model": "claude-sonnet-4-5"}"#,
        )
        .expect("parse config");
        assert_eq!(config.normalized_base_url(), "https://api.anthropic.com");
        assert!(config.is_usable());

        let ollama: ByopConfig =
            serde_json::from_str(r#"{"enabled": true, "provider": "ollama", "model": "qwen3"}"#)
                .expect("parse ollama config");
        assert_eq!(ollama.normalized_base_url(), "http://127.0.0.1:11434/v1");
        assert!(ollama.is_usable());
    }

    #[test]
    fn local_providers_do_not_require_keys() {
        assert!(!ProviderKind::Ollama.requires_api_key());
        assert!(!ProviderKind::LmStudio.requires_api_key());
        assert!(ProviderKind::Anthropic.requires_api_key());
    }
}
