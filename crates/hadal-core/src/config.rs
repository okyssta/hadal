use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{HadalError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    #[default]
    Openai,
    Anthropic,
    Gemini,
    /// OpenAI Responses API (`/v1/responses`, ChatGPT/Codex subscription endpoints).
    Responses,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProviderConfig {
    #[serde(default)]
    pub kind: ProviderKind,
    #[serde(default)]
    pub base_url: String,
    /// Name of the environment variable holding the key. Secrets never belong in config.toml.
    #[serde(default)]
    pub api_key_env: String,
    /// Only for local providers that accept any key (Ollama, LM Studio, vLLM).
    #[serde(default)]
    pub api_key: Option<String>,
    /// Path to a file containing the key (mode 0600). Useful for OAuth tokens.
    #[serde(default)]
    pub api_key_file: String,
    /// Generic OAuth refresh endpoint. When set, a 401 from the provider
    /// triggers one refresh and retry.
    #[serde(default)]
    pub refresh_url: String,
    #[serde(default)]
    pub client_id: String,
    /// Environment variable holding the OAuth client secret, if required.
    #[serde(default)]
    pub client_secret_env: String,
    /// Environment variable holding the refresh token.
    #[serde(default)]
    pub refresh_token_env: String,
    /// File holding the refresh token (mode 0600). Rewritten when the server
    /// rotates it.
    #[serde(default)]
    pub refresh_token_file: String,
    /// Header used for the key. Empty means `Authorization: Bearer`.
    #[serde(default)]
    pub api_key_header: String,
    #[serde(default)]
    pub default_model: String,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Extra query params, e.g. Azure `api-version`.
    #[serde(default)]
    pub query: BTreeMap<String, String>,
    #[serde(default = "default_true")]
    pub include_usage: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalMode {
    /// Every mutating tool call waits for a human decision.
    #[default]
    Ask,
    /// Trust the local operator: run without prompting.
    Auto,
    /// Read-only tools only; anything mutating is refused.
    Deny,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentConfig {
    /// "provider/model" or a bare model id that matches a configured provider.
    #[serde(default = "default_model")]
    pub default_model: String,
    /// Ordered fallback routes ("provider:model" or "provider/model"). Used
    /// only when a provider fails before emitting any text or reasoning.
    #[serde(default)]
    pub fallback_models: Vec<String>,
    #[serde(default = "default_max_steps")]
    pub max_steps: u32,
    #[serde(default)]
    pub approval_mode: ApprovalMode,
    #[serde(default = "default_context_window")]
    pub context_window: u64,
    /// Compress history when the estimated prompt exceeds this fraction of the window.
    #[serde(default = "default_compress_at")]
    pub compress_at: f32,
    #[serde(default)]
    pub system_extra: String,
    #[serde(default = "default_true")]
    pub memory_enabled: bool,
    #[serde(default = "default_true")]
    pub skills_enabled: bool,
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
    /// In-memory exact-match response cache (0 disables).
    #[serde(default = "default_cache_entries")]
    pub cache_entries: usize,
    #[serde(default = "default_cache_ttl")]
    pub cache_ttl_secs: u64,
    /// Run a background extraction pass that writes durable facts to memory.
    #[serde(default)]
    pub autolearn: bool,
    /// Learn after every N user turns (1 = every turn). Zero disables the pass.
    #[serde(default = "default_learn_every")]
    pub learn_every_turns: u32,
}

fn default_model() -> String {
    "openrouter/anthropic/claude-sonnet-4.5".into()
}
fn default_max_steps() -> u32 {
    16
}
fn default_learn_every() -> u32 {
    6
}
fn default_context_window() -> u64 {
    128_000
}
fn default_compress_at() -> f32 {
    0.82
}
fn default_cache_entries() -> usize {
    256
}
fn default_cache_ttl() -> u64 {
    600
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            default_model: default_model(),
            fallback_models: Vec::new(),
            max_steps: default_max_steps(),
            approval_mode: ApprovalMode::Ask,
            context_window: default_context_window(),
            compress_at: default_compress_at(),
            system_extra: String::new(),
            memory_enabled: true,
            skills_enabled: true,
            temperature: None,
            max_output_tokens: None,
            cache_entries: default_cache_entries(),
            cache_ttl_secs: default_cache_ttl(),
            autolearn: false,
            learn_every_turns: default_learn_every(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolsConfig {
    #[serde(default = "default_true")]
    pub shell_enabled: bool,
    #[serde(default = "default_true")]
    pub http_enabled: bool,
    /// Root for relative file access. Created on first start.
    #[serde(default = "default_workspace")]
    pub workspace: String,
    #[serde(default = "default_command_timeout")]
    pub command_timeout_secs: u64,
    #[serde(default = "default_output_cap")]
    pub output_cap_bytes: usize,
    /// Extra roots the file tools may touch (absolute paths).
    #[serde(default)]
    pub allowed_roots: Vec<String>,
    /// Commands refused even in auto mode.
    #[serde(default = "default_denied_commands")]
    pub denied_commands: Vec<String>,
    /// Enables the X11 screen tools (capture, click, type, key).
    #[serde(default)]
    pub screen_enabled: bool,
    /// X11 geometry for ffmpeg x11grab, e.g. "1440x900".
    #[serde(default = "default_screen_geometry")]
    pub screen_geometry: String,
    /// SearXNG base URL or `/search` endpoint. Empty disables `web_search`.
    #[serde(default)]
    pub search_url: String,
    /// Default number of search results (1–10).
    #[serde(default = "default_search_results")]
    pub search_results: usize,
}

fn default_screen_geometry() -> String {
    "1440x900".into()
}

fn default_workspace() -> String {
    "~/.hadal/workspace".into()
}
fn default_command_timeout() -> u64 {
    120
}
fn default_output_cap() -> usize {
    64_000
}
fn default_denied_commands() -> Vec<String> {
    vec![
        "rm -rf /".into(),
        "mkfs".into(),
        ":(){".into(),
        "shutdown".into(),
        "reboot".into(),
        "dd if=/dev/zero of=/dev".into(),
    ]
}

impl Default for ToolsConfig {
    fn default() -> Self {
        Self {
            shell_enabled: true,
            http_enabled: true,
            workspace: default_workspace(),
            command_timeout_secs: default_command_timeout(),
            output_cap_bytes: default_output_cap(),
            allowed_roots: Vec::new(),
            denied_commands: default_denied_commands(),
            screen_enabled: false,
            screen_geometry: default_screen_geometry(),
            search_url: String::new(),
            search_results: default_search_results(),
        }
    }
}

fn default_search_results() -> usize {
    5
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct McpServerConfig {
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Filesystem roots advertised to the server for `roots/list`. Values may be
    /// absolute paths or `file://` URIs.
    #[serde(default)]
    pub roots: Vec<String>,
    /// Streamable HTTP endpoint. When set, `command` is ignored.
    #[serde(default)]
    pub url: String,
    /// Header carrying the HTTP token, e.g. `authorization`.
    #[serde(default = "default_auth_header")]
    pub auth_header: String,
    /// Prefix before the token; empty for raw keys.
    #[serde(default = "default_auth_prefix")]
    pub auth_prefix: String,
    /// Environment variable holding the HTTP token.
    #[serde(default)]
    pub auth_env: String,
    /// File holding the HTTP bearer token (mode 0600), used when `auth_env` is
    /// empty or unset.
    #[serde(default)]
    pub auth_file: String,
    /// Generic OAuth refresh endpoint. A 401 triggers one refresh and retry.
    #[serde(default)]
    pub refresh_url: String,
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub client_secret_env: String,
    #[serde(default)]
    pub refresh_token_env: String,
    #[serde(default)]
    pub refresh_token_file: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Timeout for a single tool call, seconds.
    #[serde(default = "default_mcp_timeout")]
    pub timeout_secs: u64,
}

fn default_mcp_timeout() -> u64 {
    60
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotConfig {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub emoji: String,
    #[serde(default)]
    pub description: String,
    /// Appended to the global system prompt for sessions created through this bot.
    #[serde(default)]
    pub system_extra: String,
    /// Empty means "use agent.default_model".
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    /// Empty means every tool; otherwise only these names are exposed.
    #[serde(default)]
    pub allowed_tools: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AguiAgentConfig {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub url: String,
    /// Header carrying the token, e.g. `authorization` or `x-api-key`.
    #[serde(default = "default_auth_header")]
    pub auth_header: String,
    /// Prefix before the token; `Bearer ` for normal bearer auth, empty for raw keys.
    #[serde(default = "default_auth_prefix")]
    pub auth_prefix: String,
    /// Environment variable holding the token. Empty sends no auth header.
    #[serde(default)]
    pub auth_env: String,
    #[serde(default = "default_agui_timeout")]
    pub timeout_secs: u64,
}

fn default_auth_header() -> String {
    "authorization".into()
}
fn default_auth_prefix() -> String {
    "Bearer ".into()
}
fn default_agui_timeout() -> u64 {
    120
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Config {
    #[serde(default)]
    pub agent: AgentConfig,
    #[serde(default)]
    pub tools: ToolsConfig,
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderConfig>,
    /// MCP servers spawned over stdio. Tool names are namespaced `mcp__<server>__<tool>`.
    #[serde(default)]
    pub mcp: BTreeMap<String, McpServerConfig>,
    #[serde(default)]
    pub bots: Vec<BotConfig>,
    /// External AG-UI agents exposed through the `agui_agent` tool.
    #[serde(default)]
    pub agui_agents: Vec<AguiAgentConfig>,
}

#[derive(Debug, Clone)]
pub struct Paths {
    pub home: PathBuf,
    pub config_file: PathBuf,
    pub db_file: PathBuf,
    pub skills_dir: PathBuf,
    pub workspace: PathBuf,
    pub env_file: PathBuf,
    pub plugins_dir: PathBuf,
}

/// The Hadal home directory: `HADAL_HOME` when set, otherwise `~/.hadal`.
/// Every credential/state path must go through this so tests and packaged
/// builds that set `HADAL_HOME` never read or write the real home.
pub fn hadal_home() -> PathBuf {
    std::env::var("HADAL_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into())).join(".hadal")
        })
}

impl Paths {
    pub fn discover() -> Result<Self> {
        Ok(Self::from_home(hadal_home()))
    }

    pub fn from_home(home: PathBuf) -> Self {
        Self {
            config_file: home.join("config.toml"),
            db_file: home.join("hadal.db"),
            skills_dir: home.join("skills"),
            workspace: home.join("workspace"),
            env_file: home.join(".env"),
            plugins_dir: home.join("plugins"),
            home,
        }
    }

    pub fn ensure(&self) -> Result<()> {
        std::fs::create_dir_all(&self.home)?;
        std::fs::create_dir_all(&self.skills_dir)?;
        std::fs::create_dir_all(&self.workspace)?;
        std::fs::create_dir_all(&self.plugins_dir)?;
        Ok(())
    }
}

pub fn default_bots() -> Vec<BotConfig> {
    vec![BotConfig {
        id: "general".into(),
        name: "Hadal".into(),
        emoji: "🐟".into(),
        description: "General workspace agent with file, shell, memory and skill tools.".into(),
        system_extra: String::new(),
        provider: String::new(),
        model: String::new(),
        allowed_tools: Vec::new(),
    }]
}

impl Config {
    pub fn load(paths: &Paths) -> Result<Self> {
        load_dotenv(&paths.env_file);
        if !paths.config_file.exists() {
            let mut cfg = Config::default();
            cfg.providers = crate::provider::catalog::default_providers();
            cfg.bots = default_bots();
            let text = toml::to_string_pretty(&cfg)
                .map_err(|e| HadalError::Config(format!("serialize default config: {e}")))?;
            std::fs::write(&paths.config_file, text)?;
            return Ok(cfg);
        }
        let text = std::fs::read_to_string(&paths.config_file)?;
        let mut cfg: Config = toml::from_str(&text)
            .map_err(|e| HadalError::Config(format!("{}: {e}", paths.config_file.display())))?;
        if cfg.providers.is_empty() {
            cfg.providers = crate::provider::catalog::default_providers();
        }
        Ok(cfg)
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        let text = toml::to_string_pretty(self)
            .map_err(|e| HadalError::Config(format!("serialize config: {e}")))?;
        std::fs::write(&paths.config_file, text)?;
        Ok(())
    }

    pub fn provider(&self, id: &str) -> Option<&ProviderConfig> {
        self.providers.get(id)
    }

    /// Resolve "provider/model", or a bare model id against configured providers.
    pub fn resolve_model(&self, requested: &str) -> Result<(String, String)> {
        if let Some((provider, model)) = requested.split_once('/') {
            // Accept catalog providers that have no config.toml entry: they
            // activate on demand from auth.json or an env var.
            if self.providers.contains_key(provider)
                || crate::provider::catalog::catalog_entry(provider).is_some()
            {
                return Ok((provider.to_string(), model.to_string()));
            }
        }
        for (id, p) in &self.providers {
            if p.default_model == requested || p.models.iter().any(|m| m == requested) {
                return Ok((id.clone(), requested.to_string()));
            }
        }
        let (first_id, first) = self
            .providers
            .iter()
            .find(|(_, p)| p.enabled)
            .ok_or_else(|| HadalError::Config("no providers configured".into()))?;
        let model = if first.default_model.is_empty() {
            first
                .models
                .first()
                .cloned()
                .unwrap_or_else(|| "gpt-4o-mini".into())
        } else {
            first.default_model.clone()
        };
        tracing::warn!(requested, provider = %first_id, model = %model, "model not configured; falling back");
        Ok((first_id.clone(), model))
    }

    pub fn workspace_path(&self) -> PathBuf {
        let configured = self.tools.workspace.trim();
        // Treat the shipped default as a sentinel so HADAL_HOME moves the
        // workspace together with the database, skills and credentials.
        if configured.is_empty() || configured == "~/.hadal/workspace" {
            return crate::config::hadal_home().join("workspace");
        }
        expand_tilde(configured)
    }
}

pub fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        PathBuf::from(home).join(rest)
    } else if path == "~" {
        PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
    } else {
        PathBuf::from(path)
    }
}

fn load_dotenv(path: &Path) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let k = k.trim();
        let v = v.trim().trim_matches('"').trim_matches('\'');
        if std::env::var_os(k).is_none() {
            // SAFETY: single-threaded initialization before the async runtime starts.
            unsafe { std::env::set_var(k, v) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_tilde() {
        let p = expand_tilde("~/x");
        assert!(p.ends_with("x"));
        assert!(!p.to_string_lossy().starts_with('~'));
    }

    #[test]
    fn resolves_prefixed_model() {
        let mut cfg = Config::default();
        cfg.providers.insert(
            "openrouter".into(),
            ProviderConfig {
                kind: ProviderKind::Openai,
                base_url: "https://openrouter.ai/api/v1".into(),
                api_key_env: "OPENROUTER_API_KEY".into(),
                api_key: None,
                api_key_file: String::new(),
                refresh_url: String::new(),
                client_id: String::new(),
                client_secret_env: String::new(),
                refresh_token_env: String::new(),
                refresh_token_file: String::new(),
                api_key_header: String::new(),
                default_model: "a/b".into(),
                models: vec![],
                headers: Default::default(),
                query: Default::default(),
                include_usage: true,
                enabled: true,
            },
        );
        assert_eq!(
            cfg.resolve_model("openrouter/x/y").unwrap(),
            ("openrouter".into(), "x/y".into())
        );
    }
}
