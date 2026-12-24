use async_trait::async_trait;
use serde_json::{Value, json};

use crate::error::{HadalError, Result};
use crate::model::ToolSpec;
use crate::tools::{Tool, ToolCtx, ToolOutput};

/// Searches a self-hosted SearXNG instance over its JSON API. The endpoint is
/// operator-configured; no search provider key is embedded.
pub struct WebSearchTool {
    endpoint: String,
    default_limit: usize,
}

impl WebSearchTool {
    pub fn new(base: &str, default_limit: usize) -> Self {
        let trimmed = base.trim().trim_end_matches('/');
        let endpoint = if trimmed.ends_with("/search") {
            trimmed.to_string()
        } else {
            format!("{trimmed}/search")
        };
        Self {
            endpoint,
            default_limit: default_limit.clamp(1, 10),
        }
    }
}

#[async_trait]
impl Tool for WebSearchTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "web_search".into(),
            description: "Search the web through the configured SearXNG instance. Returns titles, URLs and snippets."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Search query"},
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 10,
                        "description": "Number of results (default 5)"
                    }
                },
                "required": ["query"]
            }),
        }
    }

    async fn execute(&self, _ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        let query = args["query"].as_str().unwrap_or("").trim();
        if query.is_empty() {
            return Ok(ToolOutput::err("query is required"));
        }
        let limit = args["limit"]
            .as_u64()
            .map(|n| n as usize)
            .unwrap_or(self.default_limit)
            .clamp(1, 10);
        let response = reqwest::Client::new()
            .get(&self.endpoint)
            .query(&[("q", query), ("format", "json")])
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| HadalError::Tool(format!("web search failed: {e}")))?;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Ok(ToolOutput::err(format!(
                "search endpoint returned HTTP {status}: {}",
                body.chars().take(300).collect::<String>()
            )));
        }
        let parsed: Value = serde_json::from_str(&body)
            .map_err(|e| HadalError::Tool(format!("search endpoint returned non-JSON: {e}")))?;
        let results = parsed["results"].as_array().cloned().unwrap_or_default();
        if results.is_empty() {
            return Ok(ToolOutput::ok(format!("No results for “{query}”.")));
        }
        let mut content = String::new();
        for (i, item) in results.iter().take(limit).enumerate() {
            let title = item["title"].as_str().unwrap_or("(untitled)");
            let url = item["url"].as_str().unwrap_or("");
            let snippet = item["content"]
                .as_str()
                .or_else(|| item["snippet"].as_str())
                .unwrap_or("");
            let snippet = snippet.split_whitespace().collect::<Vec<_>>().join(" ");
            content.push_str(&format!(
                "[{}] {}\n    {}\n    {}\n\n",
                i + 1,
                title,
                url,
                snippet.chars().take(400).collect::<String>()
            ));
        }
        if content.chars().count() > 12_000 {
            content = content.chars().take(12_000).collect::<String>() + "\n… [results truncated]";
        }
        Ok(ToolOutput::ok(content.trim_end().to_string()))
    }
}
