use async_trait::async_trait;
use serde_json::{Value, json};

use crate::error::Result;
use crate::model::ToolSpec;

use super::{Tool, ToolCtx, ToolOutput};

const MAX_BODY: usize = 256 * 1024;

pub struct HttpFetch;

#[async_trait]
impl Tool for HttpFetch {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "http_fetch".into(),
            description: "Fetch a URL (GET, POST, PUT, PATCH, DELETE) and return status, headers and body. Body is capped at 256 KiB.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": {"type": "string"},
                    "method": {"type": "string", "default": "GET"},
                    "headers": {"type": "object", "additionalProperties": {"type": "string"}},
                    "body": {"type": "string"}
                },
                "required": ["url"]
            }),
        }
    }

    fn mutating(&self) -> bool {
        false
    }

    fn is_mutating_call(&self, args: &Value) -> bool {
        let m = args["method"].as_str().unwrap_or("GET").to_uppercase();
        m != "GET" && m != "HEAD"
    }

    async fn execute(&self, ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        let url = args["url"].as_str().unwrap_or_default();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Ok(ToolOutput::err("url must start with http:// or https://"));
        }
        let method = args["method"].as_str().unwrap_or("GET").to_uppercase();
        let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::GET);
        let mut req = ctx.http.request(method, url);
        if let Some(headers) = args["headers"].as_object() {
            for (k, v) in headers {
                if let Some(v) = v.as_str() {
                    req = req.header(k, v);
                }
            }
        }
        if let Some(body) = args["body"].as_str() {
            req = req.body(body.to_string());
        }
        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => return Ok(ToolOutput::err(format!("request failed: {e}"))),
        };
        let status = resp.status();
        let content_type = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        // Stop downloading at the cap instead of buffering a whole large file.
        let mut resp = resp;
        let mut body = Vec::new();
        let mut cut = false;
        loop {
            match resp.chunk().await {
                Ok(Some(chunk)) => body.extend_from_slice(&chunk),
                Ok(None) => break,
                Err(e) => return Ok(ToolOutput::err(format!("read body: {e}"))),
            }
            if body.len() > MAX_BODY {
                body.truncate(MAX_BODY);
                cut = true;
                break;
            }
        }
        let mut body = String::from_utf8_lossy(&body).into_owned();
        if cut {
            body.push_str("… [truncated]");
        }
        Ok(ToolOutput {
            content: format!(
                "status: {}\ncontent-type: {}\n\n{}",
                status.as_u16(),
                content_type,
                body
            ),
            is_error: !status.is_success(),
        })
    }
}
