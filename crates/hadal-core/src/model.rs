use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

/// Reasoning effort the user picked for a session. `Auto` keeps today's
/// behaviour and sends no effort field at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    /// Send no effort field at all (provider default).
    #[default]
    Auto,
    /// Explicitly disable thinking for models that support a disable field.
    Off,
    Low,
    Medium,
    High,
    Max,
}

impl Effort {
    pub fn label(self) -> &'static str {
        match self {
            Effort::Auto => "Auto",
            Effort::Off => "Off",
            Effort::Low => "Low",
            Effort::Medium => "Medium",
            Effort::High => "High",
            Effort::Max => "Max",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Effort::Auto => "auto",
            Effort::Off => "off",
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::Max => "max",
        }
    }

    /// Parse a command /settings argument. Empty means Auto.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Some(Effort::Auto),
            "off" | "none" | "no" | "0" => Some(Effort::Off),
            "low" | "l" => Some(Effort::Low),
            "medium" | "med" | "m" => Some(Effort::Medium),
            "high" | "h" => Some(Effort::High),
            "max" | "x" | "xhigh" => Some(Effort::Max),
            _ => None,
        }
    }

    /// OpenAI-compatible Chat Completions `reasoning_effort`. Auto omits it.
    /// Off asks the provider to disable thinking where it understands `none`.
    /// Max maps to `high`, the strongest documented value.
    pub fn openai(self) -> Option<&'static str> {
        match self {
            Effort::Auto => None,
            Effort::Off => Some("none"),
            Effort::Low => Some("low"),
            Effort::Medium => Some("medium"),
            Effort::High | Effort::Max => Some("high"),
        }
    }

    /// Token budget for Anthropic thinking and Gemini thinkingConfig.
    pub fn budget(self) -> Option<u32> {
        match self {
            Effort::Auto => None,
            Effort::Off => Some(0),
            Effort::Low => Some(1024),
            Effort::Medium => Some(4096),
            Effort::High => Some(8192),
            Effort::Max => Some(16384),
        }
    }
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        }
    }
}

/// Canonical, provider-neutral message. Providers translate this into their wire format.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Attachment {
    /// Absolute path under HADAL_HOME/attachments.
    pub path: String,
    /// Original filename shown in the transcript.
    pub filename: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
}

/// A reply in the provider's own wire form. Signed thinking blocks and thought
/// signatures have to be sent back exactly as received, which the neutral
/// fields cannot rebuild. Only kept for the turn that is running.
#[derive(Debug, Clone)]
pub enum Replay {
    Anthropic(Vec<serde_json::Value>),
    Gemini(Vec<serde_json::Value>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: Uuid,
    pub role: Role,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Image metadata and on-disk paths. Bytes never live in the message text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    /// Reasoning text of an assistant reply. DeepSeek and Kimi require it back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    #[serde(skip)]
    pub replay: Option<Replay>,
    pub created_at: DateTime<Utc>,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self::new(Role::System, content)
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self::new(Role::User, content)
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self::new(Role::Assistant, content)
    }
    pub fn tool(
        call_id: impl Into<String>,
        name: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        let mut m = Self::new(Role::Tool, content);
        m.tool_call_id = Some(call_id.into());
        m.name = Some(name.into());
        m
    }
    fn new(role: Role, content: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4(),
            role,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
            attachments: Vec::new(),
            reasoning: None,
            replay: None,
            created_at: Utc::now(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// JSON-encoded arguments exactly as the model produced them.
    pub arguments: String,
}

impl ToolCall {
    pub fn parsed_args(&self) -> crate::Result<serde_json::Value> {
        if self.arguments.trim().is_empty() {
            return Ok(serde_json::json!({}));
        }
        serde_json::from_str(&self.arguments).map_err(|e| {
            crate::HadalError::Tool(format!("invalid JSON arguments for {}: {e}", self.name))
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
}

impl Usage {
    pub fn merge(&mut self, other: &Usage) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cached_tokens += other.cached_tokens;
    }
}

/// What a provider that runs its own tools (Claude Code) may do with them.
#[derive(Debug, Clone)]
pub struct LocalAgent {
    pub workspace: std::path::PathBuf,
    pub allow_edits: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub tools: Vec<ToolSpec>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    /// Opaque provider hint, e.g. Anthropic prompt-cache breakpoints.
    #[serde(default)]
    pub cache_hint: bool,
    /// Reasoning effort chosen for this turn. `None` (or Auto) sends nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<Effort>,
    #[serde(skip)]
    pub local_agent: Option<LocalAgent>,
}

#[derive(Debug, Clone, Default)]
pub struct ChatOutcome {
    pub content: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Usage,
    pub model: String,
    pub finish_reason: String,
    /// Raw provider response id, for tracing.
    pub response_id: Option<String>,
    pub replay: Option<Replay>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub provider: String,
    #[serde(default)]
    pub context_window: Option<u64>,
    #[serde(default)]
    pub supports_tools: bool,
    #[serde(default)]
    pub supports_vision: bool,
}

#[derive(Debug, Clone)]
pub enum ProviderEvent {
    TextDelta(String),
    ReasoningDelta(String),
}
