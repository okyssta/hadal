use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::Result;
use crate::model::{ChatMessage, Usage};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: Uuid,
    pub title: String,
    pub provider: String,
    pub model: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub total_input_tokens: u64,
    #[serde(default)]
    pub total_output_tokens: u64,
    /// Bot-specific instructions appended to the global system prompt.
    #[serde(default)]
    pub system_extra: String,
    /// Reasoning effort for this session. Auto keeps provider defaults.
    #[serde(default)]
    pub effort: crate::model::Effort,
    /// Per-session working directory for tools. Empty uses the global workspace.
    #[serde(default)]
    pub directory: String,
    /// Empty means every tool; otherwise only these tool names are visible.
    #[serde(default)]
    pub allowed_tools: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub session_id: Uuid,
    pub session_title: String,
    pub message_id: Uuid,
    pub role: String,
    pub snippet: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Schedule {
    pub id: Uuid,
    pub name: String,
    pub prompt: String,
    pub every_secs: i64,
    pub bot_id: Option<String>,
    pub session_id: Option<Uuid>,
    pub enabled: bool,
    pub next_run_at: DateTime<Utc>,
    pub last_run_at: Option<DateTime<Utc>>,
    pub last_status: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Turn {
    pub id: Uuid,
    pub session_id: Uuid,
    pub text: String,
    pub status: String,
    #[serde(default)]
    pub idempotency_key: Option<String>,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub finished_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolAudit {
    pub id: String,
    pub session_id: Uuid,
    pub turn_id: Uuid,
    pub call_id: String,
    pub tool: String,
    /// `allowed`, `denied`, `blocked` or `unknown`.
    pub decision: String,
    pub ok: bool,
    pub duration_ms: u64,
    /// Redacted, capped JSON arguments.
    pub arguments: String,
    pub created_at: DateTime<Utc>,
}

#[async_trait]
pub trait ConversationStore: Send + Sync {
    async fn create_session(&self, title: &str, provider: &str, model: &str) -> Result<Session>;
    /// Copy a session's messages up to and including `up_to` (or the end) into
    /// a new session. New message and tool-call IDs keep the copy independent.
    async fn fork_session(
        &self,
        source: Uuid,
        up_to: Option<Uuid>,
        title: &str,
    ) -> Result<(Session, usize)>;
    async fn get_session(&self, id: Uuid) -> Result<Option<Session>>;
    async fn list_sessions(&self, limit: usize) -> Result<Vec<Session>>;
    async fn list_messages(&self, session: Uuid) -> Result<Vec<ChatMessage>>;
    /// What the user last wrote in any session, newest first.
    async fn recent_prompts(&self, limit: usize) -> Result<Vec<String>>;
    /// Remove the last user message and everything after it. Returns the text
    /// that should be regenerated, if the session had a user turn.
    async fn rewind_last_turn(&self, session: Uuid) -> Result<Option<String>>;
    /// Full-text search across every session's messages.
    async fn search_messages(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>>;
    async fn create_schedule(
        &self,
        name: &str,
        prompt: &str,
        every_secs: i64,
        bot_id: Option<&str>,
        session_id: Option<Uuid>,
    ) -> Result<Schedule>;
    async fn list_schedules(&self) -> Result<Vec<Schedule>>;
    async fn delete_schedule(&self, id: Uuid) -> Result<bool>;
    async fn set_schedule_enabled(&self, id: Uuid, enabled: bool) -> Result<bool>;
    /// Atomically claim the next due schedule and advance its next run.
    async fn claim_due_schedule(&self, now: DateTime<Utc>) -> Result<Option<Schedule>>;
    async fn finish_schedule(&self, id: Uuid, status: &str) -> Result<()>;
    async fn append_message(&self, session: Uuid, msg: &ChatMessage) -> Result<()>;
    async fn update_title(&self, session: Uuid, title: &str) -> Result<()>;
    /// Change the provider/model route a session uses for its next turn.
    async fn update_route(&self, session: Uuid, provider: &str, model: &str) -> Result<bool>;
    async fn set_session_system(&self, session: Uuid, system_extra: &str) -> Result<()>;
    /// Persist the session's reasoning effort.
    async fn set_session_effort(&self, session: Uuid, effort: crate::model::Effort) -> Result<()>;
    /// Persist the session's working directory (empty clears it).
    async fn set_session_directory(&self, session: Uuid, directory: &str) -> Result<()>;
    async fn set_summary(&self, session: Uuid, summary: &str) -> Result<()>;
    /// Persist a per-session tool allowlist. Empty means every tool.
    async fn set_allowed_tools(&self, session: Uuid, tools: &[String]) -> Result<()>;
    async fn add_usage(&self, session: Uuid, usage: &Usage) -> Result<()>;
    /// Append one tool-call audit row. Never contains raw credentials.
    async fn record_tool_audit(&self, entry: &ToolAudit) -> Result<()>;
    async fn list_tool_audit(&self, session: Option<Uuid>, limit: usize) -> Result<Vec<ToolAudit>>;
    async fn delete_session(&self, session: Uuid) -> Result<()>;
    /// Replace history with a summary marker plus the retained tail.
    async fn compact(&self, session: Uuid, summary: &str, keep: &[ChatMessage]) -> Result<()>;
}
