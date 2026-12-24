//! MCP Streamable HTTP client.
//!
//! Same tool surface as the stdio transport, but the server is remote. The
//! client sends JSON-RPC over POST, keeps the `Mcp-Session-Id` the server
//! returns, and accepts either a JSON response or an SSE stream.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::config::McpServerConfig;
use crate::error::{HadalError, Result};
use crate::model::ToolSpec;
use crate::tools::{Tool, ToolCtx, ToolOutput};

pub struct McpHttpClient {
    name: String,
    url: String,
    auth_header: String,
    auth_prefix: String,
    auth_file: String,
    token: Mutex<Option<String>>,
    refresh: Option<McpRefresh>,
    session: Mutex<Option<String>>,
    next_id: AtomicU64,
    timeout: Duration,
    client: reqwest::Client,
    tools: Vec<ToolSpec>,
    resource: Option<ToolSpec>,
    prompt: Option<ToolSpec>,
}

struct McpRefresh {
    url: String,
    client_id: String,
    client_secret_env: String,
    refresh_token: Mutex<Option<String>>,
    refresh_token_file: String,
}

impl McpHttpClient {
    pub async fn connect(name: &str, cfg: &McpServerConfig) -> Result<Self> {
        let token = read_secret(&cfg.auth_env, &cfg.auth_file);
        let refresh = if cfg.refresh_url.trim().is_empty() {
            None
        } else {
            Some(McpRefresh {
                url: cfg.refresh_url.clone(),
                client_id: cfg.client_id.clone(),
                client_secret_env: cfg.client_secret_env.clone(),
                refresh_token: Mutex::new(read_secret(
                    &cfg.refresh_token_env,
                    &cfg.refresh_token_file,
                )),
                refresh_token_file: cfg.refresh_token_file.clone(),
            })
        };
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(cfg.timeout_secs.max(1)))
            .build()
            .map_err(|e| HadalError::Config(format!("mcp http client: {e}")))?;
        let mut this = Self {
            name: name.to_string(),
            url: cfg.url.trim_end_matches('/').to_string(),
            auth_header: cfg.auth_header.clone(),
            auth_prefix: cfg.auth_prefix.clone(),
            auth_file: cfg.auth_file.clone(),
            token: Mutex::new(token),
            refresh,
            session: Mutex::new(None),
            next_id: AtomicU64::new(1),
            timeout: Duration::from_secs(cfg.timeout_secs.max(1)),
            client,
            tools: Vec::new(),
            resource: None,
            prompt: None,
        };
        let init = this
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": {"name": "hadal", "version": env!("CARGO_PKG_VERSION")}
                }),
            )
            .await?;
        tracing::info!(
            server = name,
            version = init
                .pointer("/serverInfo/version")
                .and_then(|v| v.as_str())
                .unwrap_or("?"),
            "MCP HTTP server connected"
        );
        this.notify("notifications/initialized", json!({})).await?;
        let list = this.request("tools/list", json!({})).await?;
        let mut tools = Vec::new();
        for t in list
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            let raw_name = t.get("name").and_then(Value::as_str).unwrap_or("");
            if raw_name.is_empty() {
                continue;
            }
            tools.push(ToolSpec {
                name: format!("mcp__{}__{}", sanitize(name), sanitize(raw_name)),
                description: t
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                parameters: t
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({"type":"object","properties":{}})),
            });
        }
        this.tools = tools;
        this.resource = discover_resource_http(&this).await;
        this.prompt = discover_prompt_http(&this).await;
        Ok(this)
    }
    async fn request_builder(&self, msg: &Value) -> reqwest::RequestBuilder {
        let mut rb = self
            .client
            .post(&self.url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .json(msg);
        if let Some(session) = self.session.try_lock().ok().and_then(|s| s.clone()) {
            rb = rb.header("mcp-session-id", session);
        }
        let token = self.token.lock().await.clone();
        if let Some(token) = token {
            if !self.auth_header.is_empty() {
                rb = rb.header(&self.auth_header, format!("{}{}", self.auth_prefix, token));
            }
        }
        rb
    }

    async fn refresh_access(&self) -> Result<()> {
        let Some(refresh) = &self.refresh else {
            return Err(HadalError::Config(format!(
                "MCP server '{}' returned 401 and has no refresh_url",
                self.name
            )));
        };
        let token = refresh.refresh_token.lock().await.clone().ok_or_else(|| {
            HadalError::Config(format!(
                "MCP server '{}' returned 401 and has no refresh token",
                self.name
            ))
        })?;
        let mut form = vec![
            ("grant_type".to_string(), "refresh_token".to_string()),
            ("refresh_token".to_string(), token),
        ];
        if !refresh.client_id.is_empty() {
            form.push(("client_id".to_string(), refresh.client_id.clone()));
        }
        if !refresh.client_secret_env.is_empty() {
            if let Ok(secret) = std::env::var(&refresh.client_secret_env) {
                if !secret.trim().is_empty() {
                    form.push(("client_secret".to_string(), secret));
                }
            }
        }
        let response = self
            .client
            .post(&refresh.url)
            .form(&form)
            .send()
            .await
            .map_err(|e| HadalError::Provider {
                provider: format!("mcp:{}", self.name),
                message: format!("token refresh failed: {e}"),
            })?;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(HadalError::Upstream {
                status: status.as_u16(),
                body: format!("token refresh: {body}"),
            });
        }
        let parsed: Value = serde_json::from_str(&body).map_err(|e| HadalError::Provider {
            provider: format!("mcp:{}", self.name),
            message: format!("token refresh returned non-JSON: {e}"),
        })?;
        let access = parsed
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| HadalError::Provider {
                provider: format!("mcp:{}", self.name),
                message: "token refresh response has no access_token".into(),
            })?;
        let rotated = parsed
            .get("refresh_token")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string);
        *self.token.lock().await = Some(access.to_string());
        if !self.auth_file.is_empty() {
            write_private(&expand(&self.auth_file), access).await?;
        }
        if let Some(rotated) = rotated {
            *refresh.refresh_token.lock().await = Some(rotated.clone());
            if !refresh.refresh_token_file.is_empty() {
                write_private(&expand(&refresh.refresh_token_file), &rotated).await?;
            }
        }
        tracing::info!(server = %self.name, "MCP access token refreshed");
        Ok(())
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let msg = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        let mut resp =
            self.request_builder(&msg)
                .await
                .send()
                .await
                .map_err(|e| HadalError::Provider {
                    provider: format!("mcp:{}", self.name),
                    message: e.to_string(),
                })?;
        if resp.status().as_u16() == 401 && self.refresh.is_some() {
            self.refresh_access().await?;
            resp = self.request_builder(&msg).await.send().await.map_err(|e| {
                HadalError::Provider {
                    provider: format!("mcp:{}", self.name),
                    message: e.to_string(),
                }
            })?;
        }
        if let Some(session) = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
        {
            *self.session.lock().await = Some(session);
        }
        let status = resp.status();
        let content_type = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(HadalError::Upstream {
                status: status.as_u16(),
                body: text.chars().take(1000).collect(),
            });
        }
        let value = if content_type.contains("text/event-stream") {
            let mut found: Option<Value> = None;
            for line in text.lines() {
                let Some(data) = line.strip_prefix("data:") else {
                    continue;
                };
                if let Ok(v) = serde_json::from_str::<Value>(data.trim()) {
                    if v.get("id").and_then(Value::as_u64) == Some(id) {
                        found = Some(v);
                        break;
                    }
                }
            }
            found.ok_or_else(|| {
                HadalError::Tool(format!("MCP {} returned no response", self.name))
            })?
        } else {
            serde_json::from_str::<Value>(&text)?
        };
        if let Some(err) = value.get("error") {
            return Err(HadalError::Tool(format!(
                "MCP {} error: {}",
                self.name, err
            )));
        }
        Ok(value.get("result").cloned().unwrap_or(Value::Null))
    }

    async fn notify(&self, method: &str, params: Value) -> Result<()> {
        let msg = json!({"jsonrpc":"2.0","method":method,"params":params});
        let resp =
            self.request_builder(&msg)
                .await
                .send()
                .await
                .map_err(|e| HadalError::Provider {
                    provider: format!("mcp:{}", self.name),
                    message: e.to_string(),
                })?;
        if !resp.status().is_success() && resp.status().as_u16() != 202 {
            return Err(HadalError::Upstream {
                status: resp.status().as_u16(),
                body: resp
                    .text()
                    .await
                    .unwrap_or_default()
                    .chars()
                    .take(500)
                    .collect(),
            });
        }
        Ok(())
    }

    pub fn specs(&self) -> &[ToolSpec] {
        &self.tools
    }

    pub async fn call(&self, tool: &str, args: Value) -> Result<ToolOutput> {
        let result = tokio::time::timeout(
            self.timeout,
            self.request("tools/call", json!({"name": tool, "arguments": args})),
        )
        .await
        .map_err(|_| {
            HadalError::Tool(format!(
                "MCP {} timed out after {:?}",
                self.name, self.timeout
            ))
        })??;
        let is_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut texts = Vec::new();
        if let Some(content) = result.get("content").and_then(Value::as_array) {
            for block in content {
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(t) = block.get("text").and_then(Value::as_str) {
                            texts.push(t.to_string());
                        }
                    }
                    Some("image") => texts.push("[image content]".into()),
                    Some("resource") => texts.push(
                        block
                            .get("resource")
                            .map(|r| r.to_string())
                            .unwrap_or_else(|| "[resource]".into()),
                    ),
                    _ => texts.push(block.to_string()),
                }
            }
        }
        if texts.is_empty() {
            texts.push(result.to_string());
        }
        Ok(ToolOutput {
            content: texts.join("\n"),
            is_error,
        })
    }

    pub fn resource_spec(&self) -> Option<&ToolSpec> {
        self.resource.as_ref()
    }

    pub fn prompt_spec(&self) -> Option<&ToolSpec> {
        self.prompt.as_ref()
    }

    pub async fn read_resource(&self, uri: &str) -> Result<ToolOutput> {
        let result = self.request("resources/read", json!({"uri": uri})).await?;
        Ok(render_resource(&result))
    }

    pub async fn get_prompt(&self, name: &str, arguments: Value) -> Result<ToolOutput> {
        let result = self
            .request("prompts/get", json!({"name": name, "arguments": arguments}))
            .await?;
        Ok(render_prompt(&result))
    }
}

fn render_resource(result: &Value) -> ToolOutput {
    let mut texts = Vec::new();
    if let Some(contents) = result.get("contents").and_then(Value::as_array) {
        for item in contents {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                texts.push(text.to_string());
            } else if let Some(blob) = item.get("blob").and_then(Value::as_str) {
                let mime = item
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .unwrap_or("application/octet-stream");
                texts.push(format!("[binary resource: {mime}, {} bytes]", blob.len()));
            }
        }
    }
    if texts.is_empty() {
        texts.push(result.to_string());
    }
    let mut content = texts.join("\n");
    if content.chars().count() > 64_000 {
        content = content.chars().take(64_000).collect::<String>() + "\n… [resource truncated]";
    }
    ToolOutput::ok(content)
}

fn render_prompt(result: &Value) -> ToolOutput {
    let mut lines = Vec::new();
    if let Some(description) = result.get("description").and_then(Value::as_str) {
        lines.push(description.to_string());
    }
    if let Some(messages) = result.get("messages").and_then(Value::as_array) {
        for message in messages {
            let role = message
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("user");
            let content = &message["content"];
            let text = match content {
                Value::Object(map) => map
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| map.get("resource").map(|r| r.to_string()))
                    .unwrap_or_else(|| content.to_string()),
                Value::Array(blocks) => blocks
                    .iter()
                    .filter_map(|b| b.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n"),
                other => other.to_string(),
            };
            lines.push(format!("[{role}] {text}"));
        }
    }
    if lines.is_empty() {
        lines.push(result.to_string());
    }
    let mut content = lines.join("\n\n");
    if content.chars().count() > 64_000 {
        content = content.chars().take(64_000).collect::<String>() + "\n… [prompt truncated]";
    }
    ToolOutput::ok(content)
}

async fn discover_resource_http(client: &McpHttpClient) -> Option<ToolSpec> {
    let list = client.request("resources/list", json!({})).await.ok()?;
    let resources = list.get("resources")?.as_array()?;
    if resources.is_empty() {
        return None;
    }
    let mut labels = Vec::new();
    let mut uris = Vec::new();
    for resource in resources.iter().take(20) {
        let Some(uri) = resource.get("uri").and_then(Value::as_str) else {
            continue;
        };
        let title = resource
            .get("title")
            .or_else(|| resource.get("name"))
            .and_then(Value::as_str)
            .unwrap_or(uri);
        labels.push(format!("{title} ({uri})"));
        uris.push(uri.to_string());
    }
    if uris.is_empty() {
        return None;
    }
    let description: String = format!(
        "Read a resource from this MCP server. Available: {}",
        labels.join(", ")
    )
    .chars()
    .take(1200)
    .collect();
    Some(ToolSpec {
        name: format!("mcp__{}__read_resource", sanitize(&client.name)),
        description,
        parameters: json!({
            "type": "object",
            "properties": {"uri": {"type": "string", "enum": uris}},
            "required": ["uri"]
        }),
    })
}

async fn discover_prompt_http(client: &McpHttpClient) -> Option<ToolSpec> {
    let list = client.request("prompts/list", json!({})).await.ok()?;
    let prompts = list.get("prompts")?.as_array()?;
    if prompts.is_empty() {
        return None;
    }
    let mut labels = Vec::new();
    let mut names = Vec::new();
    for prompt in prompts.iter().take(20) {
        let Some(name) = prompt.get("name").and_then(Value::as_str) else {
            continue;
        };
        let args: Vec<String> = prompt
            .get("arguments")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.get("name").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let suffix = if args.is_empty() {
            String::new()
        } else {
            format!("({})", args.join(", "))
        };
        labels.push(format!("{name}{suffix}"));
        names.push(name.to_string());
    }
    if names.is_empty() {
        return None;
    }
    let description: String = format!("Render an MCP prompt. Available: {}", labels.join(", "))
        .chars()
        .take(1200)
        .collect();
    Some(ToolSpec {
        name: format!("mcp__{}__get_prompt", sanitize(&client.name)),
        description,
        parameters: json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "enum": names},
                "arguments": {
                    "type": "object",
                    "additionalProperties": {"type": "string"},
                    "description": "Prompt arguments, if the prompt declares any"
                }
            },
            "required": ["name"]
        }),
    })
}

pub struct HttpMcpTool {
    client: Arc<McpHttpClient>,
    spec: ToolSpec,
    remote_name: String,
    mutating: bool,
}

#[async_trait]
impl Tool for HttpMcpTool {
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }
    fn mutating(&self) -> bool {
        self.mutating
    }
    async fn execute(&self, _ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        self.client.call(&self.remote_name, args).await
    }
}

/// Reads one HTTP MCP resource by URI.
pub struct HttpMcpResourceTool {
    client: Arc<McpHttpClient>,
    spec: ToolSpec,
}

#[async_trait]
impl Tool for HttpMcpResourceTool {
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }
    async fn execute(&self, _ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        let uri = args["uri"].as_str().unwrap_or("").trim();
        if uri.is_empty() {
            return Ok(ToolOutput::err("uri is required"));
        }
        self.client.read_resource(uri).await
    }
}

/// Renders one HTTP MCP prompt by name.
pub struct HttpMcpPromptTool {
    client: Arc<McpHttpClient>,
    spec: ToolSpec,
}

#[async_trait]
impl Tool for HttpMcpPromptTool {
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }
    async fn execute(&self, _ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        let name = args["name"].as_str().unwrap_or("").trim();
        if name.is_empty() {
            return Ok(ToolOutput::err("name is required"));
        }
        let arguments = args.get("arguments").cloned().unwrap_or_else(|| json!({}));
        self.client.get_prompt(name, arguments).await
    }
}

/// Connect every enabled HTTP server. Failures are logged and skipped.
pub async fn connect_http_all(servers: &BTreeMap<String, McpServerConfig>) -> Vec<Arc<dyn Tool>> {
    let mut out: Vec<Arc<dyn Tool>> = Vec::new();
    for (name, cfg) in servers {
        if !cfg.enabled || cfg.url.trim().is_empty() {
            continue;
        }
        match McpHttpClient::connect(name, cfg).await {
            Ok(client) => {
                let client = Arc::new(client);
                let specs = client.specs().to_vec();
                let prefix = format!("mcp__{}__", sanitize(name));
                let count = specs.len();
                for spec in specs {
                    let remote = spec
                        .name
                        .strip_prefix(&prefix)
                        .unwrap_or(&spec.name)
                        .to_string();
                    let n = remote.to_lowercase();
                    let mutating = !(n.starts_with("read")
                        || n.starts_with("list")
                        || n.starts_with("get")
                        || n.starts_with("search")
                        || n.starts_with("fetch")
                        || n.contains("readonly"));
                    out.push(Arc::new(HttpMcpTool {
                        client: client.clone(),
                        spec,
                        remote_name: remote,
                        mutating,
                    }));
                }
                if let Some(spec) = client.resource_spec().cloned() {
                    out.push(Arc::new(HttpMcpResourceTool {
                        client: client.clone(),
                        spec,
                    }));
                }
                if let Some(spec) = client.prompt_spec().cloned() {
                    out.push(Arc::new(HttpMcpPromptTool {
                        client: client.clone(),
                        spec,
                    }));
                }
                tracing::info!(server = %name, tools = count, "MCP HTTP tools registered");
            }
            Err(e) => tracing::warn!(server = %name, "MCP HTTP server unavailable: {e}"),
        }
    }
    out
}

fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn read_secret(env_name: &str, file: &str) -> Option<String> {
    if !env_name.is_empty() {
        if let Ok(value) = std::env::var(env_name) {
            if !value.trim().is_empty() {
                return Some(value.trim().to_string());
            }
        }
    }
    if !file.is_empty() {
        if let Ok(value) = std::fs::read_to_string(expand(file)) {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn expand(path: &str) -> std::path::PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return std::path::PathBuf::from(home).join(rest);
        }
    }
    std::path::PathBuf::from(path)
}

async fn write_private(path: &Path, value: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            tokio::fs::create_dir_all(parent).await?;
        }
    }
    let temp = path.with_extension("tmp");
    tokio::fs::write(&temp, value.as_bytes()).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600)).await?;
    }
    tokio::fs::rename(&temp, path).await?;
    Ok(())
}
