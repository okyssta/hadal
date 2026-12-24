use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;

use crate::config::ToolsConfig;
use crate::error::Result;
use crate::memory::MemoryAccess;
use crate::model::ToolSpec;
use crate::skills::SkillRegistry;

pub mod fs;
pub mod http;
pub mod screen;
pub mod search;
pub mod shell;

#[derive(Debug, Clone)]
pub struct ToolOutput {
    pub content: String,
    pub is_error: bool,
}

impl ToolOutput {
    pub fn ok(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: false,
        }
    }
    pub fn err(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: true,
        }
    }

    /// Bound what one tool can put into the model's context. Shell output is
    /// already capped by the tool; this catches read_file, MCP and plugin
    /// results, including a hook's transformed result. The end is kept too,
    /// which is where a long output usually says what went wrong.
    pub fn capped(mut self, max_bytes: usize) -> Self {
        if self.content.len() <= max_bytes {
            return self;
        }
        let head = self.content.floor_char_boundary(max_bytes / 4 * 3);
        let tail = self
            .content
            .ceil_char_boundary(self.content.len() - max_bytes / 4);
        let note = format!(
            "\n… [tool result truncated: {} bytes omitted; narrow the request] …\n",
            tail - head
        );
        self.content.replace_range(head..tail, &note);
        self
    }
}

#[derive(Clone)]
pub struct ToolCtx {
    pub workspace: PathBuf,
    pub allowed_roots: Vec<PathBuf>,
    pub output_cap: usize,
    pub command_timeout: Duration,
    pub denied_commands: Vec<String>,
    pub http: reqwest::Client,
    pub memory: Option<Arc<dyn MemoryAccess>>,
    pub skills: Option<Arc<SkillRegistry>>,
}

impl ToolCtx {
    pub fn new(
        workspace: PathBuf,
        allowed_roots: Vec<PathBuf>,
        output_cap: usize,
        command_timeout: Duration,
        denied_commands: Vec<String>,
    ) -> Self {
        Self {
            workspace,
            allowed_roots,
            output_cap,
            command_timeout,
            denied_commands,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .user_agent("hadal-tool/0.1")
                .build()
                .unwrap_or_default(),
            memory: None,
            skills: None,
        }
    }
}

#[async_trait]
pub trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    /// True when the call can change state outside the conversation.
    fn mutating(&self) -> bool {
        false
    }
    /// Optional per-call refinement of `mutating`.
    fn is_mutating_call(&self, _args: &Value) -> bool {
        self.mutating()
    }
    /// Whether this call waits for approval. Override when the answer depends
    /// on where the call runs.
    fn needs_approval(&self, _ctx: &ToolCtx, args: &Value) -> bool {
        self.is_mutating_call(args)
    }
    async fn execute(&self, ctx: &ToolCtx, args: Value) -> Result<ToolOutput>;
}

pub struct ToolRegistry {
    tools: Vec<Arc<dyn Tool>>,
    /// Registered tools the user has switched off.
    disabled: RwLock<Vec<&'static str>>,
    /// Tools of MCP servers, which can be added and removed while running.
    servers: RwLock<BTreeMap<String, Server>>,
    /// Counts server changes, so a screen knows when to redraw.
    changes: AtomicU64,
}

enum Server {
    Connecting(u64),
    Ready(Vec<Arc<dyn Tool>>),
    Failed(String),
}

/// How one MCP server is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerStatus {
    Connecting,
    /// Connected, offering this many tools.
    Ready(usize),
    Failed(String),
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self {
            tools: Vec::new(),
            disabled: RwLock::new(Vec::new()),
            servers: RwLock::new(BTreeMap::new()),
            changes: AtomicU64::new(0),
        }
    }

    fn servers(&self) -> std::sync::RwLockReadGuard<'_, BTreeMap<String, Server>> {
        self.servers.read().unwrap_or_else(|e| e.into_inner())
    }

    fn change_servers(&self, edit: impl FnOnce(&mut BTreeMap<String, Server>, u64)) -> u64 {
        let mut servers = self.servers.write().unwrap_or_else(|e| e.into_inner());
        let change = self.changes.fetch_add(1, Ordering::SeqCst) + 1;
        edit(&mut servers, change);
        change
    }

    /// Mark a server as connecting. Its old tools are dropped at once. Returns
    /// the ticket that `finish_server` must present.
    pub fn begin_server(&self, name: &str) -> u64 {
        self.change_servers(|servers, ticket| {
            servers.insert(name.to_string(), Server::Connecting(ticket));
        })
    }

    /// Record how connecting went, unless the server was removed or restarted
    /// in the meantime.
    pub fn finish_server(
        &self,
        name: &str,
        ticket: u64,
        outcome: std::result::Result<Vec<Arc<dyn Tool>>, String>,
    ) {
        self.change_servers(|servers, _| {
            if matches!(servers.get(name), Some(Server::Connecting(t)) if *t == ticket) {
                let state = match outcome {
                    Ok(tools) => Server::Ready(tools),
                    Err(e) => Server::Failed(e),
                };
                servers.insert(name.to_string(), state);
            }
        });
    }

    pub fn remove_server(&self, name: &str) {
        self.change_servers(|servers, _| {
            servers.remove(name);
        });
    }

    pub fn server_status(&self, name: &str) -> Option<ServerStatus> {
        self.servers().get(name).map(|server| match server {
            Server::Connecting(_) => ServerStatus::Connecting,
            Server::Ready(tools) => ServerStatus::Ready(tools.len()),
            Server::Failed(e) => ServerStatus::Failed(e.clone()),
        })
    }

    pub fn server_changes(&self) -> u64 {
        self.changes.load(Ordering::SeqCst)
    }

    /// Built-in and plugin tools, then every connected server's.
    fn all(&self) -> Vec<Arc<dyn Tool>> {
        let mut out = self.tools.clone();
        for server in self.servers().values() {
            if let Server::Ready(tools) = server {
                out.extend(tools.iter().cloned());
            }
        }
        out
    }

    pub fn register(mut self, tool: Arc<dyn Tool>) -> Self {
        self.tools.push(tool);
        self
    }

    /// Apply the `[tools]` Shell and HTTP switches. Takes effect on the next
    /// model request and tool call, without a restart.
    pub fn apply_config(&self, cfg: &ToolsConfig) {
        let mut disabled = self.disabled.write().unwrap_or_else(|e| e.into_inner());
        disabled.clear();
        if !cfg.shell_enabled {
            disabled.push("shell");
        }
        if !cfg.http_enabled {
            disabled.push("http_fetch");
        }
    }

    fn enabled(&self, name: &str) -> bool {
        let disabled = self.disabled.read().unwrap_or_else(|e| e.into_inner());
        !disabled.contains(&name)
    }

    /// Specs of the enabled tools, as offered to the model.
    pub fn specs(&self) -> Vec<ToolSpec> {
        self.all()
            .iter()
            .map(|t| t.spec())
            .filter(|s| self.enabled(&s.name))
            .collect()
    }

    /// An enabled tool by name. A switched-off tool cannot be called.
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        if !self.enabled(name) {
            return None;
        }
        self.all().into_iter().find(|t| t.spec().name == name)
    }

    pub fn names(&self) -> Vec<String> {
        self.all().iter().map(|t| t.spec().name).collect()
    }

    pub fn len(&self) -> usize {
        self.all().len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// The default toolset: files, shell, http, memory, skills.
pub fn default_registry() -> ToolRegistry {
    ToolRegistry::new()
        .register(Arc::new(fs::ReadFile))
        .register(Arc::new(fs::WriteFile))
        .register(Arc::new(fs::EditFile))
        .register(Arc::new(fs::ApplyPatch))
        .register(Arc::new(fs::ListDir))
        .register(Arc::new(fs::SearchFiles))
        .register(Arc::new(shell::ShellTool))
        .register(Arc::new(http::HttpFetch))
        .register(Arc::new(crate::memory::MemorySearchTool))
        .register(Arc::new(crate::memory::MemoryWriteTool))
        .register(Arc::new(crate::skills::SkillListTool))
        .register(Arc::new(crate::skills::SkillViewTool))
}

#[cfg(test)]
mod tests {
    use super::{ToolOutput, default_registry};
    use crate::config::ToolsConfig;

    #[test]
    fn switched_off_tools_are_hidden_and_refused() {
        let registry = default_registry();
        let off = ToolsConfig {
            shell_enabled: false,
            http_enabled: false,
            ..Default::default()
        };
        registry.apply_config(&off);
        for name in ["shell", "http_fetch"] {
            assert!(registry.get(name).is_none(), "{name} is still callable");
            assert!(!registry.specs().iter().any(|s| s.name == name));
        }
        assert!(registry.get("read_file").is_some());

        registry.apply_config(&ToolsConfig::default());
        for name in ["shell", "http_fetch"] {
            assert!(registry.get(name).is_some(), "{name} did not come back");
        }
    }

    #[test]
    fn file_editing_tools_are_registered_as_mutating() {
        let registry = default_registry();
        for name in ["edit_file", "apply_patch"] {
            let tool = registry
                .get(name)
                .unwrap_or_else(|| panic!("{name} must be registered"));
            assert!(tool.mutating(), "{name} changes the workspace");
            assert!(registry.specs().iter().any(|s| s.name == name));
        }
    }

    #[test]
    fn cap_keeps_short_results_and_cuts_long_utf8_safely() {
        let short = ToolOutput::ok("ok").capped(16);
        assert_eq!(short.content, "ok");

        let long = ToolOutput::ok(format!("start{}the end", "é".repeat(200))).capped(41);
        assert!(long.content.starts_with("start"), "{}", long.content);
        assert!(long.content.ends_with("the end"), "{}", long.content);
        assert!(long.content.contains("bytes omitted"), "{}", long.content);
        assert!(long.content.len() < 41 + 90);
    }
}
