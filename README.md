<p align="center">
  <img src="assets/brand/warko/app-icon.png" width="96" height="96" alt="Warko">
</p>

<h1 align="center">Warko</h1>

<p align="center">
  Your terminal, your models.<br>
  An open-source terminal and local coding agent — no account, no telemetry, bring your own provider.
</p>

<p align="center">
  <strong><a href="https://github.com/MistBreak/warko/releases">Download Warko</a></strong> ·
  <a href="https://github.com/MistBreak/warko/issues">Report a bug</a> ·
  <a href="FORKED_FROM.md">Fork provenance</a>
</p>

## Why Warko

Warko runs the coding agent loop **entirely on your machine**. Instead of routing every turn through a proprietary cloud gateway, Warko talks directly to the model endpoint you configure in `~/.warko/byop.json`. Everything downstream works out of the box: local tool executors, command permissions, inline diff review, Blocks, Workflows, MCP servers, keybindings, and themes.

**Zero account, zero telemetry.** Warko launches straight into your shell — no sign-in wall, no anonymous account creation, and no mandatory onboarding. Telemetry, crash reporting, and cloud conversation storage all default to **off**, and cloud-only agent runners are compiled out of the default build. Set `WARKO_REQUIRE_LOGIN=1` if you ever want the upstream sign-in flow back.

## Configure a Provider (`BYOP`)

Create `~/.warko/byop.json` (`WARKO_CONFIG_DIR` overrides `~/.warko`; saved with `0600` permissions on Unix):

```json
{
  "enabled": true,
  "provider": "openai_compatible",
  "base_url": "https://your-relay.example.com/v1",
  "api_key": "sk-...",
  "model": "gpt-4.1",
  "max_tokens": 8192,
  "temperature": 0.2,
  "extra_headers": { "HTTP-Referer": "https://warko.local" }
}
```

| `provider` | Protocol | Default `base_url` (used when omitted) |
| --- | --- | --- |
| `openai_compatible` | OpenAI `/chat/completions` — OpenRouter, vLLM, LiteLLM, OneAPI, relays | `https://api.openai.com/v1` |
| `anthropic` | Native Anthropic Messages API (Claude), incl. extended thinking | `https://api.anthropic.com` |
| `gemini` | Native Google `generateContent`, incl. function calling & `thoughtSignature` | `https://generativelanguage.googleapis.com` |
| `deepseek` | OpenAI-compatible, incl. `reasoning_content` thinking | `https://api.deepseek.com/v1` |
| `ollama` | Local Ollama (no API key required) | `http://127.0.0.1:11434/v1` |
| `lm_studio` | Local LM Studio (no API key required) | `http://127.0.0.1:1234/v1` |

### Environment Overrides

Override any field per shell or launch without editing `byop.json`:

- `WARKO_BYOP_ENABLED` (`1` / `true` / `yes`)
- `WARKO_BYOP_PROVIDER` (`openai_compatible` / `anthropic` / `gemini` / `deepseek` / `ollama` / `lm_studio`)
- `WARKO_BYOP_BASE_URL`
- `WARKO_BYOP_API_KEY`
- `WARKO_BYOP_MODEL`
- `WARKO_BYOP_SYSTEM_PROMPT_PATH`

### Thinking / Reasoning Mode

- **Anthropic / Gemini**: `"thinking": { "enabled": true, "budget_tokens": 4096 }`
- **OpenAI-compatible reasoning models**: `"thinking": { "enabled": true, "effort": "high" }`

### Custom System Prompt Templates

System prompts render through [MiniJinja](https://github.com/mitsuhiko/minijinja). Set `system_prompt_path` (supports `~/...`) or inline `system_prompt` in `byop.json` to customize agent behavior. Available template variables: `os`, `shell`, `cwd`, `model`, `provider`, `tools`, `tool_names`, `extra`.

## Build It Yourself

```bash
./script/bootstrap   # platform-specific setup
./script/run         # build and launch Warko.app locally
./script/run-tui     # build and launch the headless TUI front-end
```

`crates/byop` replaces the network transport hop inside `warp_multi_agent_client`: it reconstructs conversation turns from the multi-agent request, streams directly from your configured provider over pooled connections, and emits standard `ResponseEvent` frames back to the local client.

## License

Warko is forked from [Warp](https://github.com/warpdotdev/warp) (see [FORKED_FROM.md](FORKED_FROM.md)).

- The UI framework crates (`crates/warpui_core` and `crates/warpui`) are licensed under the [MIT License](LICENSE-MIT).
- The rest of the codebase, including `crates/byop`, is licensed under the [GNU AGPL v3](LICENSE-AGPL).
