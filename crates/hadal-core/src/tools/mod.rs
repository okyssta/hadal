use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;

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
    /// results, including a hook's transformed result.
    pub fn capped(mut self, max_bytes: usize) -> Self {
        if self.content.len() <= max_bytes {
            return self;
        }
        let mut end = max_bytes;
        while end > 0 && !self.content.is_char_boundary(end) {
            end -= 1;
        }
        let omitted = self.content.len() - end;
        self.content.truncate(end);
        self.content.push_str(&format!(
            "\n… [tool result truncated: {omitted} bytes omitted; narrow the request]"
        ));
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
    async fn execute(&self, ctx: &ToolCtx, args: Value) -> Result<ToolOutput>;
}

pub struct ToolRegistry {
    tools: Vec<Arc<dyn Tool>>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self { tools: Vec::new() }
    }

    pub fn register(mut self, tool: Arc<dyn Tool>) -> Self {
        self.tools.push(tool);
        self
    }

    pub fn specs(&self) -> Vec<ToolSpec> {
        self.tools.iter().map(|t| t.spec()).collect()
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.iter().find(|t| t.spec().name == name).cloned()
    }

    pub fn names(&self) -> Vec<String> {
        self.tools.iter().map(|t| t.spec().name).collect()
    }

    pub fn len(&self) -> usize {
        self.tools.len()
    }
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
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
    use super::{default_registry, ToolOutput};

    #[test]
    fn file_editing_tools_are_registered_as_mutating() {
        let registry = default_registry();
        for name in ["edit_file", "apply_patch"] {
            let tool = registry.get(name).unwrap_or_else(|| panic!("{name} must be registered"));
            assert!(tool.mutating(), "{name} changes the workspace");
            assert!(registry.specs().iter().any(|s| s.name == name));
        }
    }

    #[test]
    fn cap_keeps_short_results_and_cuts_long_utf8_safely() {
        let short = ToolOutput::ok("ok").capped(16);
        assert_eq!(short.content, "ok");

        let long = ToolOutput::ok("é".repeat(20)).capped(21);
        assert!(long.content.starts_with("éééééééééé"));
        assert!(long.content.contains("bytes omitted"), "{}", long.content);
        assert!(long.content.len() < 21 + 80);
    }
}
