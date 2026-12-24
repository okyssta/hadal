//! AG-UI client tool.
//!
//! Exposes an external AG-UI agent as a normal Hadal tool. Hadal sends a
//! `RunAgentInput`, consumes the SSE event stream, and returns the assistant
//! text plus the tool names the remote agent used. The remote agent's tools run
//! on the remote side; Hadal does not execute or approve them.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::config::AguiAgentConfig;
use crate::error::{HadalError, Result};
use crate::model::ToolSpec;
use crate::provider::sse::SseDecoder;
use crate::tools::{Tool, ToolCtx, ToolOutput, ToolRegistry};

pub struct AguiAgentTool {
    agents: Vec<AguiAgentConfig>,
}

pub fn register(registry: ToolRegistry, agents: &[AguiAgentConfig]) -> ToolRegistry {
    if agents.is_empty() {
        return registry;
    }
    registry.register(Arc::new(AguiAgentTool {
        agents: agents.to_vec(),
    }))
}

#[async_trait]
impl Tool for AguiAgentTool {
    fn spec(&self) -> ToolSpec {
        let ids = self
            .agents
            .iter()
            .map(|a| a.id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        ToolSpec {
            name: "agui_agent".into(),
            description: format!(
                "Send a prompt to an external AG-UI agent and return its answer. Available agents: {ids}."
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "agent": {"type": "string", "description": "Configured agent id; optional when only one exists"},
                    "prompt": {"type": "string"}
                },
                "required": ["prompt"]
            }),
        }
    }

    async fn execute(&self, _ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        let prompt = args["prompt"].as_str().unwrap_or_default().trim();
        if prompt.is_empty() {
            return Ok(ToolOutput::err("prompt is required"));
        }
        let requested = args["agent"].as_str().unwrap_or_default().trim();
        let agent = if requested.is_empty() {
            if self.agents.len() == 1 {
                &self.agents[0]
            } else {
                return Ok(ToolOutput::err(format!(
                    "agent is required; choose one of: {}",
                    self.agents
                        .iter()
                        .map(|a| a.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
        } else {
            match self.agents.iter().find(|a| a.id == requested) {
                Some(a) => a,
                None => {
                    return Ok(ToolOutput::err(format!(
                        "unknown AG-UI agent '{requested}'"
                    )));
                }
            }
        };
        if agent.url.trim().is_empty() {
            return Ok(ToolOutput::err(format!("agent '{}' has no url", agent.id)));
        }

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(agent.timeout_secs.max(1)))
            .build()
            .map_err(|e| HadalError::Config(format!("agui client: {e}")))?;
        let body = json!({
            "threadId": format!("hadal-{}", Uuid::new_v4()),
            "runId": Uuid::new_v4().to_string(),
            "messages": [{"role": "user", "content": prompt}],
            "tools": [],
            "context": [],
            "state": {},
            "forwardedProps": {}
        });
        let mut req = client
            .post(&agent.url)
            .header("content-type", "application/json")
            .header("accept", "text/event-stream")
            .json(&body);
        if !agent.auth_env.is_empty() {
            let token = std::env::var(&agent.auth_env)
                .map_err(|_| HadalError::Config(format!("{} is not set", agent.auth_env)))?;
            if !token.trim().is_empty() && !agent.auth_header.is_empty() {
                req = req.header(
                    &agent.auth_header,
                    format!("{}{}", agent.auth_prefix, token.trim()),
                );
            }
        }
        let resp = req.send().await.map_err(|e| HadalError::Provider {
            provider: agent.id.clone(),
            message: e.to_string(),
        })?;
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            return Ok(ToolOutput::err(format!(
                "AG-UI agent '{}' returned {status}: {}",
                agent.id,
                text.chars().take(500).collect::<String>()
            )));
        }

        let mut stream = resp.bytes_stream();
        let mut decoder = SseDecoder::new();
        let mut text = String::new();
        let mut tools: Vec<String> = Vec::new();
        let mut error: Option<String> = None;
        let mut finished = false;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| HadalError::Provider {
                provider: agent.id.clone(),
                message: e.to_string(),
            })?;
            for event in decoder.push(&chunk) {
                let Ok(value) = serde_json::from_str::<Value>(&event.data) else {
                    continue;
                };
                match value["type"].as_str().unwrap_or_default() {
                    "TEXT_MESSAGE_CONTENT" => {
                        if let Some(delta) = value["delta"].as_str() {
                            text.push_str(delta);
                        }
                    }
                    "TOOL_CALL_START" => {
                        if let Some(name) = value["toolCallName"].as_str() {
                            if !tools.iter().any(|t| t == name) {
                                tools.push(name.to_string());
                            }
                        }
                    }
                    "RUN_ERROR" => {
                        error = Some(
                            value["message"]
                                .as_str()
                                .unwrap_or("remote agent failed")
                                .to_string(),
                        );
                    }
                    "RUN_FINISHED" => finished = true,
                    _ => {}
                }
            }
            if finished || error.is_some() {
                break;
            }
        }
        if let Some(e) = error {
            return Ok(ToolOutput::err(format!("AG-UI agent '{}': {e}", agent.id)));
        }
        if text.trim().is_empty() {
            return Ok(ToolOutput::err(format!(
                "AG-UI agent '{}' returned no text{}",
                agent.id,
                if tools.is_empty() {
                    String::new()
                } else {
                    format!(" (tools: {})", tools.join(", "))
                }
            )));
        }
        let mut out = text.trim().to_string();
        if !tools.is_empty() {
            out.push_str(&format!("\n\n[remote tools: {}]", tools.join(", ")));
        }
        Ok(ToolOutput::ok(out))
    }
}
