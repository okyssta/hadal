//! OpenClaw plugin host.
//!
//! An OpenClaw plugin is a directory with `openclaw.plugin.json` and an
//! `index.ts`/`index.js` that registers tools through `register(api)`. Hadal
//! loads the plugin in a Node child, captures the basic `registerTool` surface,
//! and exposes tools as `openclaw__<plugin>__<tool>`.
//!
//! Compatibility is deliberately narrow: entry helpers and basic tool
//! registration. Deep SDK imports, channels, providers and gateway methods are
//! reported as warnings, not silently accepted. This is not a sandbox.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::oneshot;

use crate::error::{HadalError, Result};
use crate::hooks::{HookCall, HookDecision, ToolHook};
use crate::model::ToolSpec;
use crate::tools::{Tool, ToolCtx, ToolOutput};

const HOST_SCRIPT: &str = include_str!("../../../tools/openclaw_plugin_host.mjs");

struct Pending {
    tx: oneshot::Sender<Value>,
}

struct Inner {
    plugin: String,
    stdin: tokio::sync::Mutex<ChildStdin>,
    pending: Mutex<HashMap<u64, Pending>>,
    next_id: AtomicU64,
    _child: Mutex<Option<Child>>,
    timeout: Duration,
}

pub struct OpenClawHost {
    inner: Arc<Inner>,
    tools: Vec<ToolSpec>,
    hooks: Vec<String>,
}

impl OpenClawHost {
    pub async fn spawn(dir: &Path) -> Result<Self> {
        let node = std::env::var("HADAL_NODE").unwrap_or_else(|_| "node".into());
        let script = host_script()?;
        let mut cmd = tokio::process::Command::new(&node);
        cmd.arg("--no-warnings")
            .arg(&script)
            .arg(dir)
            .env("NODE_NO_WARNINGS", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|e| {
            HadalError::Tool(format!("spawn OpenClaw plugin host for {}: {e}", dir.display()))
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| HadalError::Tool("OpenClaw host stdin unavailable".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| HadalError::Tool("OpenClaw host stdout unavailable".into()))?;

        let inner = Arc::new(Inner {
            plugin: sanitize(
                dir.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("plugin"),
            ),
            stdin: tokio::sync::Mutex::new(stdin),
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            _child: Mutex::new(Some(child)),
            timeout: Duration::from_secs(60),
        });

        if let Some(err) = inner
            ._child
            .lock()
            .ok()
            .and_then(|mut c| c.as_mut().and_then(|c| c.stderr.take()))
        {
            tokio::spawn(async move {
                let mut lines = BufReader::new(err).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    tracing::debug!(target: "openclaw_plugin", "{line}");
                }
            });
        }

        let mut reader = BufReader::new(stdout);
        let mut first = String::new();
        let ready = tokio::time::timeout(Duration::from_secs(20), reader.read_line(&mut first))
            .await
            .map_err(|_| {
                HadalError::Tool(format!(
                    "OpenClaw plugin {} did not answer in 20s",
                    dir.display()
                ))
            })?
            .map_err(|e| HadalError::Tool(format!("OpenClaw handshake read: {e}")))?;
        if ready == 0 {
            return Err(HadalError::Tool(format!(
                "OpenClaw plugin {} exited during load",
                dir.display()
            )));
        }
        let handshake: Value = serde_json::from_str(first.trim())
            .map_err(|e| HadalError::Tool(format!("OpenClaw handshake: {e}")))?;
        if handshake.get("type").and_then(Value::as_str) != Some("ready") {
            return Err(HadalError::Tool(format!(
                "OpenClaw plugin {}: {}",
                dir.display(),
                handshake
            )));
        }

        let plugin = inner.plugin.clone();
        for warning in handshake
            .get("warnings")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            tracing::warn!(
                plugin = %plugin,
                "{}",
                warning.as_str().unwrap_or("plugin warning")
            );
        }
        let version = handshake
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("");
        let hooks = handshake
            .get("hooks")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let hook_names: Vec<String> = hooks
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        if !hook_names.is_empty() {
            tracing::info!(
                plugin = %plugin,
                hooks = hook_names.len(),
                "OpenClaw hooks discovered"
            );
        }

        let mut tools = Vec::new();
        for raw in handshake
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            let name = raw.get("name").and_then(Value::as_str).unwrap_or("");
            if name.is_empty() {
                continue;
            }
            tools.push(ToolSpec {
                name: format!("openclaw__{}__{}", plugin, sanitize(name)),
                description: raw
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                parameters: raw
                    .get("parameters")
                    .cloned()
                    .unwrap_or_else(|| json!({"type":"object","properties":{}})),
            });
        }
        tracing::info!(plugin = %plugin, version, tools = tools.len(), "OpenClaw plugin registered");

        let host = Self {
            inner: inner.clone(),
            tools,
            hooks: hook_names,
        };
        tokio::spawn(read_loop(reader, inner));
        Ok(host)
    }

    pub fn specs(&self) -> &[ToolSpec] {
        &self.tools
    }

    pub fn has_hook(&self, name: &str) -> bool {
        self.hooks.iter().any(|h| h == name)
    }

    async fn request_message(&self, mut msg: Value) -> Result<Value> {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self
                .inner
                .pending
                .lock()
                .map_err(|_| HadalError::Tool("OpenClaw pending lock".into()))?;
            pending.insert(id, Pending { tx });
        }
        msg["id"] = json!(id);
        let mut line = serde_json::to_vec(&msg)
            .map_err(|e| HadalError::Tool(format!("encode OpenClaw request: {e}")))?;
        line.push(b'\n');
        {
            let mut stdin = self.inner.stdin.lock().await;
            stdin
                .write_all(&line)
                .await
                .map_err(|e| HadalError::Tool(format!("write OpenClaw request: {e}")))?;
            stdin
                .flush()
                .await
                .map_err(|e| HadalError::Tool(format!("flush OpenClaw request: {e}")))?;
        }
        match tokio::time::timeout(self.inner.timeout, rx).await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(_)) => Err(HadalError::Tool(format!(
                "OpenClaw plugin {} closed the connection",
                self.inner.plugin
            ))),
            Err(_) => {
                if let Ok(mut p) = self.inner.pending.lock() {
                    p.remove(&id);
                }
                Err(HadalError::Tool(format!(
                    "OpenClaw plugin {} timed out after {:?}",
                    self.inner.plugin, self.inner.timeout
                )))
            }
        }
    }

    async fn request(&self, tool: &str, arguments: Value) -> Result<Value> {
        self.request_message(json!({"tool": tool, "arguments": arguments}))
            .await
    }

    pub async fn call_hook(&self, event: &str, event_payload: Value, ctx: Value) -> Result<Value> {
        self.request_message(json!({
            "hook": event,
            "event": event_payload,
            "ctx": ctx,
        }))
        .await
    }

    pub async fn call(&self, tool: &str, arguments: Value) -> Result<ToolOutput> {
        let result = self.request(tool, arguments).await?;
        let output = result.get("output").cloned().unwrap_or(Value::Null);
        let text = match output {
            Value::String(s) => s,
            other => other.to_string(),
        };
        if result.get("ok").and_then(Value::as_bool) == Some(false) {
            let reason = result
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or(&text);
            return Ok(ToolOutput::err(reason.to_string()));
        }
        Ok(ToolOutput::ok(text))
    }
}

async fn read_loop(mut reader: BufReader<tokio::process::ChildStdout>, inner: Arc<Inner>) {
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line).await {
            Ok(0) => break,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                if let Some(id) = v.get("id").and_then(Value::as_u64) {
                    if let Ok(mut pending) = inner.pending.lock() {
                        if let Some(p) = pending.remove(&id) {
                            let _ = p.tx.send(v);
                        }
                    }
                }
            }
            Err(e) => {
                tracing::warn!(plugin = %inner.plugin, "OpenClaw read error: {e}");
                break;
            }
        }
    }
    if let Ok(mut pending) = inner.pending.lock() {
        for (_, p) in pending.drain() {
            let _ = p.tx.send(json!({"ok": false, "error": "plugin closed"}));
        }
    }
    tracing::debug!(plugin = %inner.plugin, "OpenClaw plugin host closed");
}

pub struct OpenClawTool {
    host: Arc<OpenClawHost>,
    spec: ToolSpec,
    remote_name: String,
    mutating: bool,
}

impl OpenClawTool {
    fn new(host: Arc<OpenClawHost>, spec: ToolSpec, remote_name: String, declared: Option<bool>) -> Self {
        let n = remote_name.to_lowercase();
        let mutating = declared.unwrap_or_else(|| {
            !(n.starts_with("read")
                || n.starts_with("list")
                || n.starts_with("get")
                || n.starts_with("search")
                || n.starts_with("fetch")
                || n.starts_with("status")
                || n.contains("readonly"))
        });
        Self {
            host,
            spec,
            remote_name,
            mutating,
        }
    }
}

#[async_trait]
impl Tool for OpenClawTool {
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }
    fn mutating(&self) -> bool {
        self.mutating
    }
    async fn execute(&self, _ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        self.host.call(&self.remote_name, args).await
    }
}

/// Adapts OpenClaw `before_tool_call` / `after_tool_call` hooks to Hadal's
/// global hook chain. Block wins; `params` rewrites; `requireApproval` is
/// treated as a block for now because the hook chain has no approval broker.
pub struct OpenClawHooks {
    host: Arc<OpenClawHost>,
}

#[async_trait]
impl ToolHook for OpenClawHooks {
    async fn pre_tool_call(&self, call: &HookCall) -> Result<HookDecision> {
        let event = json!({
            "toolName": call.tool_name,
            "params": call.arguments,
            "toolCallId": call.call_id,
            "runId": call.turn_id.to_string(),
        });
        let ctx = json!({
            "sessionId": call.session_id.to_string(),
            "sessionKey": call.session_id.to_string(),
            "agentId": "hadal",
            "runId": call.turn_id.to_string(),
        });
        let response = self.host.call_hook("before_tool_call", event, ctx).await?;
        let results = response
            .get("results")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut args = call.arguments.clone();
        let mut changed = false;
        for result in results {
            if let Some(error) = result.get("error").and_then(Value::as_str) {
                return Ok(HookDecision::Block(format!("plugin hook failed: {error}")));
            }
            if result.get("block").and_then(Value::as_bool) == Some(true) {
                let reason = result
                    .get("blockReason")
                    .and_then(Value::as_str)
                    .unwrap_or("blocked by OpenClaw plugin");
                return Ok(HookDecision::Block(reason.to_string()));
            }
            if let Some(approval) = result.get("requireApproval") {
                let title = approval
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("tool call");
                return Ok(HookDecision::Block(format!(
                    "OpenClaw plugin requires approval: {title}"
                )));
            }
            if let Some(next) = result.get("params").filter(|v| v.is_object()) {
                args = next.clone();
                changed = true;
            }
        }
        Ok(if changed {
            HookDecision::Rewrite(args)
        } else {
            HookDecision::Allow
        })
    }

    async fn post_tool_call(&self, call: &HookCall, output: &ToolOutput) -> Option<String> {
        let event = json!({
            "toolName": call.tool_name,
            "params": call.arguments,
            "toolCallId": call.call_id,
            "result": output.content,
            "isError": output.is_error,
        });
        let ctx = json!({
            "sessionId": call.session_id.to_string(),
            "sessionKey": call.session_id.to_string(),
            "agentId": "hadal",
            "runId": call.turn_id.to_string(),
        });
        if let Err(e) = self
            .host
            .call_hook("after_tool_call", event, ctx)
            .await
        {
            tracing::warn!(plugin = %self.host.inner.plugin, "after_tool_call failed: {e}");
        }
        None
    }
}

pub fn default_dir(home: &Path) -> PathBuf {
    std::env::var("HADAL_OPENCLAW_PLUGINS")
        .map(PathBuf::from)
        .unwrap_or_else(|_| home.join("plugins").join("openclaw"))
}

pub async fn connect_all(dir: &Path) -> Vec<Arc<dyn Tool>> {
    connect_all_with_hooks(dir).await.0
}

pub async fn connect_all_with_hooks(
    dir: &Path,
) -> (Vec<Arc<dyn Tool>>, Vec<Arc<dyn ToolHook>>) {
    let empty = (Vec::new(), Vec::new());
    let Ok(entries) = std::fs::read_dir(dir) else {
        return empty;
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .filter(|p| p.join("openclaw.plugin.json").exists())
        .collect();
    dirs.sort();

    let mut out: Vec<Arc<dyn Tool>> = Vec::new();
    let mut hooks_out: Vec<Arc<dyn ToolHook>> = Vec::new();
    for plugin_dir in dirs {
        match OpenClawHost::spawn(&plugin_dir).await {
            Ok(host) => {
                let host = Arc::new(host);
                let specs = host.specs().to_vec();
                let prefix = format!(
                    "openclaw__{}__",
                    sanitize(
                        plugin_dir
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("plugin")
                    )
                );
                let count = specs.len();
                for spec in specs {
                    let remote = spec
                        .name
                        .strip_prefix(&prefix)
                        .unwrap_or(&spec.name)
                        .to_string();
                    out.push(Arc::new(OpenClawTool::new(
                        host.clone(),
                        spec,
                        remote,
                        None,
                    )));
                }
                if host.has_hook("before_tool_call") || host.has_hook("after_tool_call") {
                    hooks_out.push(Arc::new(OpenClawHooks { host: host.clone() }));
                }
                tracing::info!(
                    plugin = %plugin_dir.display(),
                    tools = count,
                    "OpenClaw plugin loaded"
                );
            }
            Err(e) => tracing::warn!(
                plugin = %plugin_dir.display(),
                "OpenClaw plugin unavailable: {e}"
            ),
        }
    }
    (out, hooks_out)
}

fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect()
}

fn host_script() -> Result<PathBuf> {
    let home = std::env::var("HADAL_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("hadal"));
    let runtime = home.join("runtime");
    std::fs::create_dir_all(&runtime)
        .map_err(|e| HadalError::Tool(format!("create OpenClaw runtime dir: {e}")))?;
    let path = runtime.join("openclaw_plugin_host.mjs");
    let current = std::fs::read_to_string(&path).unwrap_or_default();
    if current != HOST_SCRIPT {
        std::fs::write(&path, HOST_SCRIPT)
            .map_err(|e| HadalError::Tool(format!("write OpenClaw host: {e}")))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
    }
    Ok(path)
}
