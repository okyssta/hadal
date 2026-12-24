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

/// How a provider authenticates. `Stored` resolves the key from the
/// credential store / environment; `None` sends no Authorization header at
/// all, which is what local OpenAI-compatible servers expect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AuthMode {
    #[default]
    Stored,
    None,
}

/// One independently resolvable model capability. `None` means unknown: never
/// infer a capability from a model name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCapabilities {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_tools: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_vision: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_effort: Option<bool>,
}

impl ModelCapabilities {
    pub fn is_empty(&self) -> bool {
        self.context_window.is_none()
            && self.max_output_tokens.is_none()
            && self.supports_tools.is_none()
            && self.supports_vision.is_none()
            && self.supports_effort.is_none()
    }
}

/// Per-model metadata for one provider. `detected` is what discovery reported
/// (cached here so it survives a restart); `overrides` is what the user set in
/// the model editor and always wins.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelEntry {
    #[serde(default)]
    pub manual: bool,
    #[serde(default)]
    pub detected: ModelCapabilities,
    #[serde(default)]
    pub overrides: ModelCapabilities,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProviderConfig {
    #[serde(default)]
    pub kind: ProviderKind,
    /// True for providers added inside the TUI wizard (not a pinned preset).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub custom: bool,
    /// Human name shown in pickers. Empty falls back to the provider ID.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub display_name: String,
    /// `stored` (default) or `none` (local servers without a key).
    #[serde(default, skip_serializing_if = "is_stored_auth")]
    pub auth_mode: AuthMode,
    /// Per-model capability and override map, keyed by the full model ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_map: BTreeMap<String, ModelEntry>,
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

fn is_stored_auth(mode: &AuthMode) -> bool {
    *mode == AuthMode::Stored
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ServerConfig {
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    /// Public origin used in pairing links, e.g. https://hadal.example.com
    #[serde(default)]
    pub public_url: String,
    /// Loopback requests are trusted without a device token when true.
    #[serde(default = "default_true")]
    pub trust_loopback: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: default_host(),
            port: default_port(),
            public_url: String::new(),
            trust_loopback: true,
        }
    }
}

fn default_host() -> String {
    "127.0.0.1".into()
}
fn default_port() -> u16 {
    8787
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
    /// Default reasoning effort for new sessions. Auto sends nothing.
    #[serde(default)]
    pub effort: crate::model::Effort,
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
            effort: crate::model::Effort::Auto,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlackConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_slack_bot_env")]
    pub bot_token_env: String,
    #[serde(default = "default_slack_secret_env")]
    pub signing_secret_env: String,
    /// Empty allows every channel the bot is invited to.
    #[serde(default)]
    pub allowed_channels: Vec<String>,
    /// Slack API base, override for tests or a proxy.
    #[serde(default = "default_slack_api")]
    pub api_base: String,
}

impl Default for SlackConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bot_token_env: default_slack_bot_env(),
            signing_secret_env: default_slack_secret_env(),
            allowed_channels: Vec::new(),
            api_base: default_slack_api(),
        }
    }
}

fn default_slack_api() -> String {
    "https://slack.com/api".into()
}

fn default_slack_bot_env() -> String {
    "SLACK_BOT_TOKEN".into()
}
fn default_slack_secret_env() -> String {
    "SLACK_SIGNING_SECRET".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DiscordConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_discord_public_env")]
    pub public_key_env: String,
    /// Empty allows every channel the bot is invited to.
    #[serde(default)]
    pub allowed_channels: Vec<String>,
    /// Discord API base, override for tests or a proxy.
    #[serde(default = "default_discord_api")]
    pub api_base: String,
}

impl Default for DiscordConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            public_key_env: default_discord_public_env(),
            allowed_channels: Vec::new(),
            api_base: default_discord_api(),
        }
    }
}

fn default_discord_public_env() -> String {
    "DISCORD_PUBLIC_KEY".into()
}
fn default_discord_api() -> String {
    "https://discord.com/api/v10".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WhatsAppConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_whatsapp_verify_env")]
    pub verify_token_env: String,
    #[serde(default = "default_whatsapp_access_env")]
    pub access_token_env: String,
    #[serde(default = "default_whatsapp_secret_env")]
    pub app_secret_env: String,
    /// Graph API phone number id used to send replies. Empty skips outbound.
    #[serde(default)]
    pub phone_number_id: String,
    /// Empty allows every sender.
    #[serde(default)]
    pub allowed_numbers: Vec<String>,
    #[serde(default = "default_whatsapp_api")]
    pub api_base: String,
}

impl Default for WhatsAppConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            verify_token_env: default_whatsapp_verify_env(),
            access_token_env: default_whatsapp_access_env(),
            app_secret_env: default_whatsapp_secret_env(),
            phone_number_id: String::new(),
            allowed_numbers: Vec::new(),
            api_base: default_whatsapp_api(),
        }
    }
}

fn default_whatsapp_verify_env() -> String {
    "WHATSAPP_VERIFY_TOKEN".into()
}
fn default_whatsapp_access_env() -> String {
    "WHATSAPP_ACCESS_TOKEN".into()
}
fn default_whatsapp_secret_env() -> String {
    "WHATSAPP_APP_SECRET".into()
}
fn default_whatsapp_api() -> String {
    "https://graph.facebook.com/v20.0".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ChannelsConfig {
    #[serde(default)]
    pub telegram: TelegramConfig,
    #[serde(default)]
    pub webhook: WebhookConfig,
    #[serde(default)]
    pub slack: SlackConfig,
    #[serde(default)]
    pub discord: DiscordConfig,
    #[serde(default)]
    pub whatsapp: WhatsAppConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TelegramConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_telegram_token_env")]
    pub token_env: String,
    /// Header value Telegram must send; read from this env var. Empty disables the check.
    #[serde(default = "default_telegram_secret_env")]
    pub secret_env: String,
    /// Empty allows any chat; otherwise only these chat ids may talk to the bot.
    #[serde(default)]
    pub allowed_chat_ids: Vec<String>,
    /// Telegram Bot API base, override for tests or a proxy.
    #[serde(default = "default_telegram_api")]
    pub api_base: String,
}

impl Default for TelegramConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            token_env: default_telegram_token_env(),
            secret_env: default_telegram_secret_env(),
            allowed_chat_ids: Vec::new(),
            api_base: default_telegram_api(),
        }
    }
}

fn default_telegram_api() -> String {
    "https://api.telegram.org".into()
}

fn default_telegram_token_env() -> String {
    "TELEGRAM_BOT_TOKEN".into()
}
fn default_telegram_secret_env() -> String {
    "TELEGRAM_WEBHOOK_SECRET".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WebhookConfig {
    #[serde(default)]
    pub enabled: bool,
    /// Header value required on `POST /channels/webhook`; empty allows any caller.
    #[serde(default = "default_webhook_secret_env")]
    pub secret_env: String,
}

impl Default for WebhookConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            secret_env: default_webhook_secret_env(),
        }
    }
}

fn default_webhook_secret_env() -> String {
    "HADAL_WEBHOOK_SECRET".into()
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

/// Sparse UI overlay persisted in config.toml under `[ui.overrides]`. Every
/// field is optional so a missing key inherits the built-in or env value.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct UiConfig {
    #[serde(default, skip_serializing_if = "UiOverrides::is_empty")]
    pub overrides: UiOverrides,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct UiOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contrast: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub animations: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// Last effort the user picked; new sessions inherit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tabs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_tabs: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_unread: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_timeout_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter_to_send: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multiline_paste_confirm: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_hints: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_level: Option<String>,
}

impl UiOverrides {
    pub fn is_empty(&self) -> bool {
        self.theme.is_none()
            && self.contrast.is_none()
            && self.animations.is_none()
            && self.default_provider.is_none()
            && self.default_model.is_none()
            && self.effort.is_none()
            && self.tabs.is_none()
            && self.restore_tabs.is_none()
            && self.show_unread.is_none()
            && self.approval_mode.is_none()
            && self.shell.is_none()
            && self.http.is_none()
            && self.command_timeout_secs.is_none()
            && self.enter_to_send.is_none()
            && self.multiline_paste_confirm.is_none()
            && self.key_hints.is_none()
            && self.log_level.is_none()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Config {
    #[serde(default, skip_serializing_if = "is_default_value")]
    pub server: ServerConfig,
    #[serde(default)]
    pub agent: AgentConfig,
    #[serde(default)]
    pub tools: ToolsConfig,
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderConfig>,
    /// Sparse UI overlay. Unknown keys elsewhere in the file are preserved on
    /// save by patching only the keys this document owns.
    #[serde(default, skip_serializing_if = "is_default_value")]
    pub ui: UiConfig,
    /// MCP servers spawned over stdio. Tool names are namespaced `mcp__<server>__<tool>`.
    #[serde(default)]
    pub mcp: BTreeMap<String, McpServerConfig>,
    #[serde(default, skip_serializing_if = "is_default_value")]
    pub channels: ChannelsConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bots: Vec<BotConfig>,
    /// External AG-UI agents exposed through the `agui_agent` tool.
    #[serde(default)]
    pub agui_agents: Vec<AguiAgentConfig>,
}

fn is_default_value<T: Default + PartialEq>(v: &T) -> bool {
    v == &T::default()
}

/// The user's home directory. Windows sessions often have no `HOME`, so
/// `USERPROFILE` is the fallback; the current directory is the last resort.
pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Hadal's state directory: `HADAL_HOME` when set, else `<home>/.hadal`.
pub fn hadal_home() -> PathBuf {
    std::env::var_os("HADAL_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".hadal"))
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

impl Paths {
    pub fn discover() -> Result<Self> {
        Ok(Self::from_home(crate::config::hadal_home()))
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
            cfg.tools.workspace = paths.workspace.to_string_lossy().to_string();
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
        let overlay = toml::Value::try_from(self)
            .map_err(|e| HadalError::Config(format!("serialize config: {e}")))?;
        // Patch only the keys this typed document owns: read the existing
        // file as a generic TOML value, merge known keys, and leave unknown
        // keys untouched so a newer Hadal (or a hand edit) is not erased.
        let mut doc = if paths.config_file.exists() {
            let text = std::fs::read_to_string(&paths.config_file)?;
            toml::from_str::<toml::Value>(&text)
                .map_err(|e| HadalError::Config(format!("{}: {e}", paths.config_file.display())))?
        } else {
            toml::Value::Table(Default::default())
        };
        merge_toml(&mut doc, &overlay);
        let text = toml::to_string_pretty(&doc)
            .map_err(|e| HadalError::Config(format!("serialize config: {e}")))?;
        // Validate before touching the real file. A malformed document must
        // never replace a working config.
        let _: Config = toml::from_str(&text)
            .map_err(|e| HadalError::Config(format!("validate config: {e}")))?;
        write_atomic(&paths.config_file, text.as_bytes())
    }

    pub fn provider(&self, id: &str) -> Option<&ProviderConfig> {
        self.providers.get(id)
    }

    /// Resolve "provider/model", or a bare model id against configured providers.
    pub fn resolve_model(&self, requested: &str) -> Result<(String, String)> {
        if let Some((provider, model)) = requested.split_once('/') {
            if self.providers.contains_key(provider) {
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
        expand_tilde(&self.tools.workspace)
    }
}

pub fn expand_tilde(path: &str) -> PathBuf {
    // `~/.hadal` must follow HADAL_HOME, not the literal home directory.
    if let Some(rest) = path.strip_prefix("~/.hadal") {
        let rest = rest.trim_start_matches(['/', '\\']);
        return if rest.is_empty() {
            hadal_home()
        } else {
            hadal_home().join(rest)
        };
    }
    if let Some(rest) = path.strip_prefix("~/") {
        home_dir().join(rest)
    } else if path == "~" {
        home_dir()
    } else {
        PathBuf::from(path)
    }
}

/// Deep-merge `overlay` into `base`: tables merge recursively, everything else
/// replaces. Keys present only in `base` survive.
fn merge_toml(base: &mut toml::Value, overlay: &toml::Value) {
    match (base, overlay) {
        (toml::Value::Table(base), toml::Value::Table(overlay)) => {
            for (key, value) in overlay {
                match base.get_mut(key) {
                    Some(existing @ toml::Value::Table(_)) if value.is_table() => {
                        merge_toml(existing, value);
                    }
                    _ => {
                        base.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (slot, value) => *slot = value.clone(),
    }
}

/// Write a same-directory temporary file, flush it, then replace the target.
/// On Windows `rename` refuses to overwrite, so the target is removed first.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "config".into());
    let tmp = parent.join(format!(".{name}.tmp-{}", std::process::id()));
    {
        use std::io::Write;
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    #[cfg(windows)]
    {
        if path.exists() {
            std::fs::remove_file(path)?;
        }
    }
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(HadalError::Config(format!(
                "replace {}: {e}",
                path.display()
            )))
        }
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
    fn legacy_tables_parse_but_fresh_config_omits_them() {
        let legacy = r#"
[server]
host = "0.0.0.0"
port = 9000
trust_loopback = false

[channels.telegram]
enabled = true
token_env = "TG_TOKEN"

[[bots]]
id = "b"
name = "B"
"#;
        let cfg: Config = toml::from_str(legacy).unwrap();
        assert_eq!(cfg.server.port, 9000);
        assert!(cfg.channels.telegram.enabled);
        assert_eq!(cfg.bots.len(), 1);

        let fresh = toml::to_string_pretty(&Config::default()).unwrap();
        assert!(
            !fresh.contains("[server]"),
            "fresh config still writes [server]"
        );
        assert!(
            !fresh.contains("[channels"),
            "fresh config still writes channels"
        );
        assert!(
            !fresh.contains("[[bots]]"),
            "fresh config still writes bots"
        );
    }

    #[test]
    fn resolves_prefixed_model() {
        let mut cfg = Config::default();
        cfg.providers.insert(
            "openrouter".into(),
            ProviderConfig {
                kind: ProviderKind::Openai,
                custom: false,
                display_name: String::new(),
                auth_mode: AuthMode::Stored,
                model_map: BTreeMap::new(),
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

#[cfg(test)]
mod patch_tests {
    use super::*;

    #[test]
    fn save_preserves_unknown_keys_and_replaces_owned_ones() {
        let dir = std::env::temp_dir().join(format!("hadal-config-patch-{}", uuid_like()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::from_home(dir.clone());
        std::fs::write(
            &paths.config_file,
            r#"
[agent]
default_model = "openai/gpt-4o-mini"
unknown_agent_key = 7

[providers.desk]
kind = "openai"
base_url = "http://127.0.0.1:1234/v1"
future_field = "keep me"

[future_table]
answer = 42
"#,
        )
        .unwrap();

        let mut cfg = Config::load(&paths).unwrap();
        cfg.agent.default_model = "openai/gpt-4o".into();
        cfg.save(&paths).unwrap();

        let text = std::fs::read_to_string(&paths.config_file).unwrap();
        let doc: toml::Value = toml::from_str(&text).unwrap();
        assert_eq!(
            doc["agent"]["default_model"].as_str(),
            Some("openai/gpt-4o")
        );
        assert_eq!(doc["agent"]["unknown_agent_key"].as_integer(), Some(7));
        assert_eq!(
            doc["providers"]["desk"]["future_field"].as_str(),
            Some("keep me")
        );
        assert_eq!(doc["future_table"]["answer"].as_integer(), Some(42));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_write_leaves_no_temp_file() {
        let dir = std::env::temp_dir().join(format!("hadal-config-atomic-{}", uuid_like()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        write_atomic(&path, b"x = 1\n").unwrap();
        write_atomic(&path, b"x = 2\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "x = 2\n");
        let leftovers = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .count();
        assert_eq!(leftovers, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn uuid_like() -> String {
        format!(
            "{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )
    }
}
