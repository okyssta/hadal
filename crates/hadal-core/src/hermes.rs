//! Hermes plugin host.
//!
//! A Hermes plugin is a directory with `plugin.yaml` and an `__init__.py` that
//! exposes `register(ctx)`. Hadal loads one plugin per child Python process,
//! captures the tools it registers, and exposes them as native tools with the
//! namespace `hermes__<plugin>__<tool>`.
//!
//! This is a tools-only compatibility layer. Tools and the `pre_tool_call`,
//! `post_tool_call`, `transform_tool_result`, `on_session_start` and
//! `on_session_end` hooks are active; CLI commands, memory providers and
//! channels are reported by the host but not activated. The plugin runs with
//! the gateway user's permissions — native Hermes plugins are arbitrary
//! Python, not a sandbox. See `docs/COMPATIBILITY.md`.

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
use uuid::Uuid;

use crate::error::{HadalError, Result};
use crate::hooks::{HookCall, HookDecision, ToolHook};
use crate::model::ToolSpec;
use crate::tools::{Tool, ToolCtx, ToolOutput};

const HOST_SCRIPT: &str = include_str!("../../../tools/hermes_plugin_host.py");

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

pub struct HermesHost {
    inner: Arc<Inner>,
    tools: Vec<ToolSpec>,
    hooks: Vec<String>,
}

impl HermesHost {
    pub async fn spawn(dir: &Path) -> Result<Self> {
        let python = std::env::var("HADAL_PYTHON").unwrap_or_else(|_| "python3".into());
        let script = host_script()?;
        let mut cmd = tokio::process::Command::new(&python);
        cmd.arg("-u")
            .arg(&script)
            .arg(dir)
            .env("PYTHONUNBUFFERED", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|e| {
            HadalError::Tool(format!("spawn Hermes plugin host for {}: {e}", dir.display()))
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| HadalError::Tool("Hermes host stdin unavailable".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| HadalError::Tool("Hermes host stdout unavailable".into()))?;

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
                    tracing::debug!(target: "hermes_plugin", "{line}");
                }
            });
        }

        let mut reader = BufReader::new(stdout);
        let mut first = String::new();
        let ready = tokio::time::timeout(Duration::from_secs(15), reader.read_line(&mut first))
            .await
            .map_err(|_| {
                HadalError::Tool(format!(
                    "Hermes plugin {} did not answer in 15s",
                    dir.display()
                ))
            })?
            .map_err(|e| HadalError::Tool(format!("Hermes plugin handshake read: {e}")))?;
        if ready == 0 {
            return Err(HadalError::Tool(format!(
                "Hermes plugin {} exited during load",
                dir.display()
            )));
        }
        let handshake: Value = serde_json::from_str(first.trim())
            .map_err(|e| HadalError::Tool(format!("Hermes plugin handshake: {e}")))?;
        if handshake.get("type").and_then(Value::as_str) != Some("ready") {
            return Err(HadalError::Tool(format!(
                "Hermes plugin {}: {}",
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
            tracing::warn!(plugin = %plugin, "{}", warning.as_str().unwrap_or("plugin warning"));
        }
        let version = handshake
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("");
        tracing::info!(plugin = %plugin, version, "Hermes plugin registered");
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
                "Hermes hooks discovered"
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
                name: format!("hermes__{}__{}", plugin, sanitize(name)),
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
                .map_err(|_| HadalError::Tool("Hermes pending lock".into()))?;
            pending.insert(id, Pending { tx });
        }
        msg["id"] = json!(id);
        let mut line = serde_json::to_vec(&msg)
            .map_err(|e| HadalError::Tool(format!("encode Hermes request: {e}")))?;
        line.push(b'\n');
        {
            let mut stdin = self.inner.stdin.lock().await;
            stdin
                .write_all(&line)
                .await
                .map_err(|e| HadalError::Tool(format!("write Hermes request: {e}")))?;
            stdin
                .flush()
                .await
                .map_err(|e| HadalError::Tool(format!("flush Hermes request: {e}")))?;
        }
        match tokio::time::timeout(self.inner.timeout, rx).await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(_)) => Err(HadalError::Tool(format!(
                "Hermes plugin {} closed the connection",
                self.inner.plugin
            ))),
            Err(_) => {
                if let Ok(mut p) = self.inner.pending.lock() {
                    p.remove(&id);
                }
                Err(HadalError::Tool(format!(
                    "Hermes plugin {} timed out after {:?}",
                    self.inner.plugin, self.inner.timeout
                )))
            }
        }
    }

    async fn request(&self, tool: &str, arguments: Value) -> Result<Value> {
        let v = self
            .request_message(json!({"tool": tool, "arguments": arguments}))
            .await?;
        if v.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(v)
        } else {
            Err(HadalError::Tool(format!(
                "Hermes plugin {}: {}",
                self.inner.plugin,
                v.get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("tool failed")
            )))
        }
    }

    pub async fn call_hook(&self, event: &str, payload: Value) -> Result<Value> {
        self.request_message(json!({"hook": event, "payload": payload}))
            .await
    }

    pub async fn call(&self, tool: &str, arguments: Value) -> Result<ToolOutput> {
        let result = self.request(tool, arguments).await?;
        let output = result.get("output").cloned().unwrap_or(Value::Null);
        Ok(ToolOutput::ok(match output {
            Value::String(s) => s,
            other => other.to_string(),
        }))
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
                tracing::warn!(plugin = %inner.plugin, "Hermes read error: {e}");
                break;
            }
        }
    }
    if let Ok(mut pending) = inner.pending.lock() {
        for (_, p) in pending.drain() {
            let _ = p.tx.send(json!({"ok": false, "error": "plugin closed"}));
        }
    }
    tracing::debug!(plugin = %inner.plugin, "Hermes plugin host closed");
}

/// One tool registered by a Hermes plugin.
pub struct HermesTool {
    host: Arc<HermesHost>,
    spec: ToolSpec,
    remote_name: String,
    mutating: bool,
}

impl HermesTool {
    fn new(host: Arc<HermesHost>, spec: ToolSpec, remote_name: String) -> Self {
        let n = remote_name.to_lowercase();
        let mutating = !(n.starts_with("read")
            || n.starts_with("list")
            || n.starts_with("get")
            || n.starts_with("search")
            || n.starts_with("fetch")
            || n.starts_with("status")
            || n.contains("readonly"));
        Self {
            host,
            spec,
            remote_name,
            mutating,
        }
    }
}

#[async_trait]
impl Tool for HermesTool {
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

/// Adapts a plugin's `pre_tool_call`/`post_tool_call` hooks to the Agent's
/// global hook chain. A hook error blocks the call (fail closed).
pub struct HermesHooks {
    host: Arc<HermesHost>,
}

#[async_trait]
impl ToolHook for HermesHooks {
    async fn pre_tool_call(&self, call: &HookCall) -> Result<HookDecision> {
        let payload = json!({
            "tool_name": call.tool_name,
            "args": call.arguments,
            "tool_call_id": call.call_id,
            "session_id": call.session_id.to_string(),
            "turn_id": call.turn_id.to_string(),
        });
        let response = self.host.call_hook("pre_tool_call", payload).await?;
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
            if result.as_bool() == Some(false) {
                return Ok(HookDecision::Block("blocked by plugin".into()));
            }
            if result.get("allow").and_then(Value::as_bool) == Some(false) {
                let reason = result
                    .get("reason")
                    .or_else(|| result.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("blocked by plugin");
                return Ok(HookDecision::Block(reason.to_string()));
            }
            match result.get("action").and_then(Value::as_str) {
                Some("block") => {
                    let message = result
                        .get("message")
                        .or_else(|| result.get("reason"))
                        .and_then(Value::as_str)
                        .unwrap_or("blocked by plugin");
                    return Ok(HookDecision::Block(message.to_string()));
                }
                Some("modify") => {
                    if let Some(next) = result.get("args").filter(|v| v.is_object()) {
                        args = next.clone();
                        changed = true;
                    }
                }
                _ => {}
            }
        }
        Ok(if changed {
            HookDecision::Rewrite(args)
        } else {
            HookDecision::Allow
        })
    }

    async fn post_tool_call(&self, call: &HookCall, output: &ToolOutput) -> Option<String> {
        let payload = json!({
            "tool_name": call.tool_name,
            "args": call.arguments,
            "tool_call_id": call.call_id,
            "session_id": call.session_id.to_string(),
            "turn_id": call.turn_id.to_string(),
            "result": output.content,
            "is_error": output.is_error,
        });
        if let Err(e) = self.host.call_hook("post_tool_call", payload.clone()).await {
            tracing::warn!(plugin = %self.host.inner.plugin, "post_tool_call failed: {e}");
        }
        if !self.host.has_hook("transform_tool_result") {
            return None;
        }
        match self.host.call_hook("transform_tool_result", payload).await {
            Ok(response) => {
                for result in response
                    .get("results")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                {
                    if let Some(text) = result.as_str() {
                        if !text.is_empty() {
                            return Some(text.to_string());
                        }
                    }
                    if let Some(text) = result
                        .get("result")
                        .or_else(|| result.get("content"))
                        .and_then(Value::as_str)
                    {
                        if !text.is_empty() {
                            return Some(text.to_string());
                        }
                    }
                }
                None
            }
            Err(e) => {
                tracing::warn!(plugin = %self.host.inner.plugin, "transform_tool_result failed: {e}");
                None
            }
        }
    }

    async fn on_session_start(&self, session_id: Uuid) {
        self.lifecycle("on_session_start", session_id).await;
    }

    async fn on_session_end(&self, session_id: Uuid) {
        self.lifecycle("on_session_end", session_id).await;
    }
}

impl HermesHooks {
    async fn lifecycle(&self, event: &str, session_id: Uuid) {
        if !self.host.has_hook(event) {
            return;
        }
        let payload = json!({
            "session_id": session_id.to_string(),
            "event": event,
        });
        if let Err(e) = self.host.call_hook(event, payload).await {
            tracing::warn!(plugin = %self.host.inner.plugin, "{event} failed: {e}");
        }
    }
}

/// The directory Hadal scans by default. Users can copy or symlink Hermes
/// plugin directories here; `HADAL_HERMES_PLUGINS` overrides it.
pub fn default_dir(home: &Path) -> PathBuf {
    std::env::var("HADAL_HERMES_PLUGINS")
        .map(PathBuf::from)
        .unwrap_or_else(|_| home.join("plugins").join("hermes"))
}

/// Load every plugin directory. A broken plugin is logged and skipped so one
/// bad package cannot keep the agent offline.
pub async fn connect_all(dir: &Path) -> Vec<Arc<dyn Tool>> {
    connect_all_with_hooks(dir).await.0
}

/// Load tools and the hook adapters registered by the same plugins.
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
        .filter(|p| p.join("plugin.yaml").exists() || p.join("plugin.yml").exists())
        .collect();
    dirs.sort();

    let mut out: Vec<Arc<dyn Tool>> = Vec::new();
    let mut hooks_out: Vec<Arc<dyn ToolHook>> = Vec::new();
    for plugin_dir in dirs {
        match HermesHost::spawn(&plugin_dir).await {
            Ok(host) => {
                let host = Arc::new(host);
                let specs = host.specs().to_vec();
                let prefix = format!(
                    "hermes__{}__",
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
                    out.push(Arc::new(HermesTool::new(
                        host.clone(),
                        spec,
                        remote,
                    )));
                }
                if host.has_hook("pre_tool_call") || host.has_hook("post_tool_call") {
                    hooks_out.push(Arc::new(HermesHooks { host: host.clone() }));
                }
                tracing::info!(
                    plugin = %plugin_dir.display(),
                    tools = count,
                    "Hermes plugin loaded"
                );
            }
            Err(e) => tracing::warn!(
                plugin = %plugin_dir.display(),
                "Hermes plugin unavailable: {e}"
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

/// Write the embedded host once per Hadal home. Passing a 9 KiB script through
/// `python -c` worked, but it exposes the whole program in `ps` and can hit
/// argv limits as the host grows.
fn host_script() -> Result<PathBuf> {
    let home = std::env::var("HADAL_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("hadal"));
    let runtime = home.join("runtime");
    std::fs::create_dir_all(&runtime)
        .map_err(|e| HadalError::Tool(format!("create Hermes runtime dir: {e}")))?;
    let path = runtime.join("hermes_plugin_host.py");
    let current = std::fs::read_to_string(&path).unwrap_or_default();
    if current != HOST_SCRIPT {
        std::fs::write(&path, HOST_SCRIPT)
            .map_err(|e| HadalError::Tool(format!("write Hermes host: {e}")))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
    }
    Ok(path)
}
