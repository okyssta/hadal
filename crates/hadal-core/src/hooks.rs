//! Tool hooks supplied by plugins.
//!
//! A hook sees every tool call before it runs (including core, MCP and other
//! plugin tools) and may allow it, rewrite its arguments, or block it. A
//! failing hook blocks the call: plugin code is not allowed to fail open.

use async_trait::async_trait;
use serde_json::Value;
use uuid::Uuid;

use crate::error::Result;
use crate::tools::ToolOutput;

#[derive(Debug, Clone)]
pub struct HookCall {
    pub tool_name: String,
    pub arguments: Value,
    pub session_id: Uuid,
    pub turn_id: Uuid,
    pub call_id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HookDecision {
    Allow,
    Rewrite(Value),
    Block(String),
}

#[async_trait]
pub trait ToolHook: Send + Sync {
    async fn pre_tool_call(&self, call: &HookCall) -> Result<HookDecision>;
    /// May return replacement content for the model-facing tool result.
    async fn post_tool_call(&self, _call: &HookCall, _output: &ToolOutput) -> Option<String> {
        None
    }
    /// Called once after a session row is created. Best-effort: a plugin
    /// failure must not prevent the session from existing.
    async fn on_session_start(&self, _session_id: Uuid) {}
    /// Called before a session is deleted. Best-effort: a plugin failure must
    /// not prevent deletion.
    async fn on_session_end(&self, _session_id: Uuid) {}
}
