use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::Result;
use crate::model::ToolSpec;

use crate::tools::{Tool, ToolCtx, ToolOutput};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryHit {
    pub id: String,
    pub content: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub created_at: String,
    #[serde(default)]
    pub score: f64,
}

#[async_trait]
pub trait MemoryAccess: Send + Sync {
    async fn search(&self, query: &str, limit: usize) -> Result<Vec<MemoryHit>>;
    async fn write(&self, content: &str, tags: &[String]) -> Result<MemoryHit>;
    async fn recent(&self, limit: usize) -> Result<Vec<MemoryHit>>;
}

pub struct MemorySearchTool;

#[async_trait]
impl Tool for MemorySearchTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "memory_search".into(),
            description:
                "Search long-term memory (facts, preferences, lessons) for this workspace.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string"},
                    "limit": {"type": "integer", "default": 8}
                },
                "required": ["query"]
            }),
        }
    }
    async fn execute(&self, ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        let Some(mem) = &ctx.memory else {
            return Ok(ToolOutput::err("memory backend is not available"));
        };
        let query = args["query"].as_str().unwrap_or_default();
        let limit = args["limit"].as_u64().unwrap_or(8).clamp(1, 50) as usize;
        let hits = mem.search(query, limit).await?;
        if hits.is_empty() {
            return Ok(ToolOutput::ok("no memories found"));
        }
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&hits)?))
    }
}

pub struct MemoryWriteTool;

#[async_trait]
impl Tool for MemoryWriteTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "memory_write".into(),
            description: "Persist a durable fact, preference or lesson to long-term memory. Do not store transient task state.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "content": {"type": "string"},
                    "tags": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["content"]
            }),
        }
    }
    fn mutating(&self) -> bool {
        true
    }
    async fn execute(&self, ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        let Some(mem) = &ctx.memory else {
            return Ok(ToolOutput::err("memory backend is not available"));
        };
        let content = args["content"].as_str().unwrap_or_default().trim();
        if content.is_empty() {
            return Ok(ToolOutput::err("content is required"));
        }
        if content.len() > 8000 {
            return Ok(ToolOutput::err("memory entry is too long (max 8000 bytes)"));
        }
        let tags: Vec<String> = args["tags"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let hit = mem.write(content, &tags).await?;
        Ok(ToolOutput::ok(format!("saved memory {}", hit.id)))
    }
}

/// Build the per-session memory block. Called once, at session start, so the
/// provider prefix stays stable for prompt caching.
pub async fn memory_context(mem: Option<Arc<dyn MemoryAccess>>, query: &str) -> String {
    let Some(mem) = mem else {
        return String::new();
    };
    let mut hits = mem.search(query, 6).await.unwrap_or_default();
    if hits.len() < 3 {
        if let Ok(recent) = mem.recent(6).await {
            for h in recent {
                if !hits.iter().any(|x| x.id == h.id) {
                    hits.push(h);
                }
            }
        }
    }
    if hits.is_empty() {
        return String::new();
    }
    let mut out = String::from("\n\n<memory>\nRelevant long-term memory:\n");
    for h in hits.iter().take(8) {
        out.push_str(&format!("- {}\n", h.content.trim()));
    }
    out.push_str("</memory>");
    out
}
