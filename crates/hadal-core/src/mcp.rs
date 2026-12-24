//! MCP (Model Context Protocol) client over stdio.
//!
//! This is Hadal's universal plugin bridge: any MCP server — Claude Desktop,
//! Hermes, OpenClaw, MausBot, or a hand-written one — becomes a set of native
//! tools. Tools are namespaced `mcp__<server>__<tool>` so two servers can expose
//! the same tool name without collision.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::oneshot;

use crate::config::McpServerConfig;
use crate::error::{HadalError, Result};
use crate::model::ToolSpec;
use crate::tools::{Tool, ToolCtx, ToolOutput, ToolRegistry};

struct Pending {
    tx: oneshot::Sender<Value>,
}

struct Inner {
    name: String,
    stdin: tokio::sync::Mutex<Option<ChildStdin>>,
    /// The last thing the server said on stderr, to explain why it failed.
    complaint: Mutex<String>,
    pending: Mutex<HashMap<u64, Pending>>,
    next_id: AtomicU64,
    child: Mutex<Option<Child>>,
    timeout: Duration,
    roots: Vec<String>,
}

pub struct McpClient {
    inner: Arc<Inner>,
    tools: Vec<ToolSpec>,
    resource: Option<ToolSpec>,
    prompt: Option<ToolSpec>,
}

impl McpClient {
    pub async fn spawn(name: &str, cfg: &McpServerConfig) -> Result<Self> {
        let mut cmd = Command::new(resolve_program(&cfg.command));
        cmd.args(&cfg.args)
            .envs(&cfg.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd
            .spawn()
            .map_err(|e| HadalError::Tool(format!("spawn MCP server '{name}': {e}")))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| HadalError::Tool("MCP stdin unavailable".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| HadalError::Tool("MCP stdout unavailable".into()))?;

        let inner = Arc::new(Inner {
            name: name.to_string(),
            stdin: tokio::sync::Mutex::new(Some(stdin)),
            complaint: Mutex::new(String::new()),
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            child: Mutex::new(Some(child)),
            timeout: Duration::from_secs(cfg.timeout_secs.max(1)),
            roots: cfg.roots.clone(),
        });

        // Drain stderr into tracing so a crashing server is diagnosable.
        if let Some(err) = inner
            .child
            .lock()
            .ok()
            .and_then(|mut c| c.as_mut().and_then(|c| c.stderr.take()))
        {
            let inner = inner.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(err).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    tracing::debug!(target: "mcp", "{line}");
                    if !line.trim().is_empty() {
                        if let Ok(mut last) = inner.complaint.lock() {
                            *last = line.trim().chars().take(200).collect();
                        }
                    }
                }
            });
        }

        let mut client = Self {
            inner: inner.clone(),
            tools: Vec::new(),
            resource: None,
            prompt: None,
        };
        tokio::spawn(read_loop(stdout, inner.clone()));

        if let Err(e) = client.handshake(name).await {
            // Give stderr a moment to arrive; it usually says what went wrong.
            tokio::time::sleep(Duration::from_millis(200)).await;
            let said = inner
                .complaint
                .lock()
                .map(|s| s.clone())
                .unwrap_or_default();
            return Err(if said.is_empty() {
                e
            } else {
                HadalError::Tool(said)
            });
        }
        Ok(client)
    }

    /// Initialize and ask what the server offers.
    async fn handshake(&mut self, name: &str) -> Result<()> {
        let client = self;
        let init = client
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
            "MCP server connected"
        );
        client
            .notify("notifications/initialized", json!({}))
            .await?;

        let list = client.request("tools/list", json!({})).await?;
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
            let safe = sanitize(raw_name);
            tools.push(ToolSpec {
                name: format!("mcp__{}__{}", sanitize(name), safe),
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
        client.resource = discover_resource(client).await;
        client.prompt = discover_prompt(client).await;
        client.tools = tools;
        Ok(())
    }
    pub fn specs(&self) -> &[ToolSpec] {
        &self.tools
    }

    pub fn resource_spec(&self) -> Option<&ToolSpec> {
        self.resource.as_ref()
    }

    pub fn prompt_spec(&self) -> Option<&ToolSpec> {
        self.prompt.as_ref()
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self
                .inner
                .pending
                .lock()
                .map_err(|_| HadalError::Tool("MCP pending lock".into()))?;
            pending.insert(id, Pending { tx });
        }
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.write(msg).await?;
        match tokio::time::timeout(self.inner.timeout, rx).await {
            Ok(Ok(v)) => {
                if let Some(err) = v.get("error") {
                    return Err(HadalError::Tool(format!(
                        "MCP {} error: {}",
                        self.inner.name, err
                    )));
                }
                Ok(v.get("result").cloned().unwrap_or(Value::Null))
            }
            Ok(Err(_)) => Err(HadalError::Tool(format!(
                "MCP {} closed the connection",
                self.inner.name
            ))),
            Err(_) => {
                if let Ok(mut p) = self.inner.pending.lock() {
                    p.remove(&id);
                }
                Err(HadalError::Tool(format!(
                    "MCP {} timed out after {:?}",
                    self.inner.name, self.inner.timeout
                )))
            }
        }
    }

    async fn notify(&self, method: &str, params: Value) -> Result<()> {
        self.write(json!({"jsonrpc": "2.0", "method": method, "params": params}))
            .await
    }

    async fn write(&self, msg: Value) -> Result<()> {
        let mut line = serde_json::to_vec(&msg)?;
        line.push(b'\n');
        let mut stdin = self.inner.stdin.lock().await;
        let stdin = stdin
            .as_mut()
            .ok_or_else(|| HadalError::Tool("MCP server closed".into()))?;
        stdin.write_all(&line).await?;
        stdin.flush().await?;
        Ok(())
    }

    pub async fn call(&self, tool: &str, args: Value) -> Result<ToolOutput> {
        let result = self
            .request("tools/call", json!({"name": tool, "arguments": args}))
            .await?;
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
    pub async fn read_resource(&self, uri: &str) -> Result<ToolOutput> {
        let result = self.request("resources/read", json!({"uri": uri})).await?;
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
        Ok(ToolOutput::ok(content))
    }

    pub async fn get_prompt(&self, name: &str, arguments: Value) -> Result<ToolOutput> {
        let result = self
            .request("prompts/get", json!({"name": name, "arguments": arguments}))
            .await?;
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
        Ok(ToolOutput::ok(content))
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        // Closing stdin asks the server to exit; dropping the child kills one
        // that will not. The reader task keeps `inner` alive, so do both here.
        if let Ok(mut stdin) = self.inner.stdin.try_lock() {
            stdin.take();
        }
        if let Ok(mut child) = self.inner.child.lock() {
            child.take();
        }
    }
}

/// `npx` and friends are `.cmd` files on Windows, which a bare name does not
/// find.
fn resolve_program(command: &str) -> PathBuf {
    let plain = PathBuf::from(command);
    if !cfg!(windows) || plain.extension().is_some() {
        return plain;
    }
    let dirs: Vec<PathBuf> = if command.contains(['/', '\\']) {
        vec![PathBuf::new()]
    } else {
        std::env::var_os("PATH")
            .map(|path| std::env::split_paths(&path).collect())
            .unwrap_or_default()
    };
    dirs.iter()
        .flat_map(|dir| ["exe", "cmd", "bat"].map(|ext| dir.join(command).with_extension(ext)))
        .find(|candidate| candidate.is_file())
        .unwrap_or(plain)
}

async fn discover_resource(client: &McpClient) -> Option<ToolSpec> {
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
        name: format!("mcp__{}__read_resource", sanitize(&client.inner.name)),
        description,
        parameters: json!({
            "type": "object",
            "properties": {"uri": {"type": "string", "enum": uris}},
            "required": ["uri"]
        }),
    })
}

async fn discover_prompt(client: &McpClient) -> Option<ToolSpec> {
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
        name: format!("mcp__{}__get_prompt", sanitize(&client.inner.name)),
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

async fn read_loop(stdout: ChildStdout, inner: Arc<Inner>) {
    let mut lines = BufReader::new(stdout).lines();
    loop {
        match lines.next_line().await {
            Ok(Some(line)) => {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(line) else {
                    tracing::debug!(server = %inner.name, "non-JSON MCP output");
                    continue;
                };
                // Server-initiated sampling is refused explicitly. Roots and
                // ping are answered from local state.
                if let Some(id) = v.get("id") {
                    if let Some(method) = v.get("method").and_then(Value::as_str) {
                        let reply = match method {
                            "roots/list" => {
                                let roots: Vec<Value> = inner
                                    .roots
                                    .iter()
                                    .map(|root| {
                                        let uri = if root.contains("://") {
                                            root.clone()
                                        } else {
                                            format!("file://{}", root.replace(' ', "%20"))
                                        };
                                        let name = uri
                                            .trim_end_matches('/')
                                            .rsplit('/')
                                            .next()
                                            .unwrap_or(&uri)
                                            .to_string();
                                        json!({"uri": uri, "name": name})
                                    })
                                    .collect();
                                json!({
                                    "jsonrpc": "2.0", "id": id,
                                    "result": {"roots": roots}
                                })
                            }
                            "ping" => json!({
                                "jsonrpc": "2.0", "id": id, "result": {}
                            }),
                            _ => json!({
                                "jsonrpc": "2.0", "id": id,
                                "error": {"code": -32601, "message": "not supported by hadal"}
                            }),
                        };
                        let mut line = serde_json::to_vec(&reply).unwrap_or_default();
                        line.push(b'\n');
                        if let Some(stdin) = inner.stdin.lock().await.as_mut() {
                            let _ = stdin.write_all(&line).await;
                            let _ = stdin.flush().await;
                        }
                        continue;
                    }
                    if let Some(n) = id.as_u64() {
                        if let Ok(mut pending) = inner.pending.lock() {
                            if let Some(p) = pending.remove(&n) {
                                let _ = p.tx.send(v);
                            }
                        }
                    }
                }
            }
            Ok(None) => break,
            Err(e) => {
                tracing::warn!(server = %inner.name, "MCP read error: {e}");
                break;
            }
        }
    }
    // Fail every waiting call so the agent does not hang.
    if let Ok(mut pending) = inner.pending.lock() {
        for (_, p) in pending.drain() {
            let _ =
                p.tx.send(json!({"error": {"message": "MCP server closed"}}));
        }
    }
    tracing::debug!(server = %inner.name, "MCP server closed");
}

/// Adapt one MCP tool to the native Tool trait.
pub struct McpTool {
    client: Arc<McpClient>,
    spec: ToolSpec,
    /// Raw name on the server (without the namespace prefix).
    remote_name: String,
    mutating: bool,
}

impl McpTool {
    pub fn from_client(client: Arc<McpClient>, spec: ToolSpec, remote_name: String) -> Self {
        // MCP does not declare read-only hints in the common path; treat writes
        // as mutating unless the name says otherwise.
        let n = remote_name.to_lowercase();
        let mutating = !(n.starts_with("read")
            || n.starts_with("list")
            || n.starts_with("get")
            || n.starts_with("search")
            || n.starts_with("fetch")
            || n.contains("readonly"));
        Self {
            client,
            spec,
            remote_name,
            mutating,
        }
    }
}

#[async_trait]
impl Tool for McpTool {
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

/// Adapting an MCP resource collection as one read tool.
pub struct McpResourceTool {
    client: Arc<McpClient>,
    spec: ToolSpec,
}

#[async_trait]
impl Tool for McpResourceTool {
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

/// Renders one MCP prompt by name.
pub struct McpPromptTool {
    client: Arc<McpClient>,
    spec: ToolSpec,
}

#[async_trait]
impl Tool for McpPromptTool {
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

/// Connect one server and return its tools.
pub async fn connect(name: &str, cfg: &McpServerConfig) -> Result<Vec<Arc<dyn Tool>>> {
    if !cfg.url.trim().is_empty() {
        return crate::mcp_http::connect_http(name, cfg).await;
    }
    if cfg.command.trim().is_empty() {
        return Err(HadalError::Config("no command or URL set".into()));
    }
    let client = Arc::new(McpClient::spawn(name, cfg).await?);
    let prefix = format!("mcp__{}__", sanitize(name));
    let mut out: Vec<Arc<dyn Tool>> = Vec::new();
    for spec in client.specs().to_vec() {
        let remote = spec
            .name
            .strip_prefix(&prefix)
            .unwrap_or(&spec.name)
            .to_string();
        out.push(Arc::new(McpTool::from_client(client.clone(), spec, remote)));
    }
    if let Some(spec) = client.resource_spec().cloned() {
        out.push(Arc::new(McpResourceTool {
            client: client.clone(),
            spec,
        }));
    }
    if let Some(spec) = client.prompt_spec().cloned() {
        out.push(Arc::new(McpPromptTool {
            client: client.clone(),
            spec,
        }));
    }
    Ok(out)
}

/// Connect a server into the registry, replacing what it had. The server shows
/// as connecting as soon as this is called; await the result to finish. A
/// failure is recorded and logged: one broken server must not stop the agent.
pub fn attach(
    registry: &Arc<ToolRegistry>,
    name: &str,
    cfg: &McpServerConfig,
) -> impl Future<Output = ()> + Send + use<> {
    let ticket = cfg.enabled.then(|| registry.begin_server(name));
    if ticket.is_none() {
        registry.remove_server(name);
    }
    let (registry, name, cfg) = (registry.clone(), name.to_string(), cfg.clone());
    async move {
        let Some(ticket) = ticket else { return };
        let outcome = connect(&name, &cfg).await.map_err(|e| e.to_string());
        match &outcome {
            Ok(tools) => {
                tracing::info!(server = %name, tools = tools.len(), "MCP tools registered")
            }
            Err(e) => tracing::warn!(server = %name, "MCP server unavailable: {e}"),
        }
        registry.finish_server(&name, ticket, outcome);
    }
}

/// Connect every enabled server at once.
pub async fn attach_all(
    registry: &Arc<ToolRegistry>,
    servers: &std::collections::BTreeMap<String, McpServerConfig>,
) {
    let all = servers
        .iter()
        .map(|(name, cfg)| attach(registry, name, cfg));
    futures_util::future::join_all(all).await;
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
