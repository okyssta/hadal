use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::model::Usage;

/// Streamed to every connected client of a session. Serialized with a `type` tag.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    TurnStarted {
        turn_id: Uuid,
        session_id: Uuid,
    },
    Delta {
        turn_id: Uuid,
        text: String,
    },
    Reasoning {
        turn_id: Uuid,
        text: String,
    },
    ToolCall {
        turn_id: Uuid,
        call_id: String,
        name: String,
        arguments: serde_json::Value,
    },
    ToolResult {
        turn_id: Uuid,
        call_id: String,
        name: String,
        output: String,
        is_error: bool,
        duration_ms: u64,
    },
    ApprovalRequest {
        turn_id: Uuid,
        approval_id: String,
        call_id: String,
        name: String,
        arguments: serde_json::Value,
        reason: String,
    },
    Usage {
        turn_id: Uuid,
        usage: Usage,
        /// How long the model call took.
        #[serde(default)]
        duration_ms: u64,
    },
    TurnFinished {
        turn_id: Uuid,
        message_id: Uuid,
        finish_reason: String,
        usage: Usage,
        duration_ms: u64,
        #[serde(default)]
        steps: u32,
    },
    Error {
        turn_id: Uuid,
        message: String,
    },
    /// Session title was derived from the first user message.
    Title {
        session_id: Uuid,
        title: String,
    },
}

/// Why a turn ended before the model was finished, if it did.
pub fn cut_short(finish_reason: &str, steps: u32) -> Option<String> {
    match finish_reason.to_ascii_lowercase().as_str() {
        "max_steps" => Some(format!(
            "Stopped at the limit of {steps} steps, so the work may be unfinished. \
             Send \"continue\" to carry on."
        )),
        "length" | "max_tokens" | "max_output_tokens" => Some(
            "The reply was cut off at the model's output limit. Send \"continue\" to get the rest."
                .into(),
        ),
        _ => None,
    }
}

impl AgentEvent {
    pub fn type_name(&self) -> &'static str {
        match self {
            AgentEvent::TurnStarted { .. } => "turn_started",
            AgentEvent::Delta { .. } => "delta",
            AgentEvent::Reasoning { .. } => "reasoning",
            AgentEvent::ToolCall { .. } => "tool_call",
            AgentEvent::ToolResult { .. } => "tool_result",
            AgentEvent::ApprovalRequest { .. } => "approval_request",
            AgentEvent::Usage { .. } => "usage",
            AgentEvent::TurnFinished { .. } => "turn_finished",
            AgentEvent::Error { .. } => "error",
            AgentEvent::Title { .. } => "title",
        }
    }
}
