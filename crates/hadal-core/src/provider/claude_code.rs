//! A Claude account through the user's own Claude Code CLI.
//!
//! Anthropic does not let other apps offer Claude.ai sign-in or reuse its
//! tokens, so Hadal never sees a credential: it runs the unmodified `claude`
//! binary, which the user has logged in themselves. Claude Code works with its
//! own tools; Hadal shows its output and decides whether it may edit files.

use std::path::PathBuf;
use std::process::Stdio;

use async_trait::async_trait;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

use crate::config::{ProviderConfig, ProviderKind};
use crate::error::{HadalError, Result};
use crate::model::{ChatMessage, ChatOutcome, ChatRequest, ProviderEvent, Role, Usage};

pub const INSTALL_HINT: &str = "install Claude Code, then run `claude auth login`";

/// The `claude` executable on PATH.
pub fn binary() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["claude.exe", "claude.cmd"]
    } else {
        &["claude"]
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|p| p.is_file())
}

pub struct ClaudeCodeProvider {
    id: String,
    models: Vec<String>,
    default_model: String,
    binary: Option<PathBuf>,
}

impl ClaudeCodeProvider {
    pub fn new(id: &str, pc: &ProviderConfig) -> Self {
        Self {
            id: id.to_string(),
            models: pc.models.clone(),
            default_model: pc.default_model.clone(),
            binary: binary(),
        }
    }

    fn error(&self, message: impl Into<String>) -> HadalError {
        HadalError::Provider {
            provider: self.id.clone(),
            message: message.into(),
        }
    }
}

/// The CLI keeps no state between our calls, so each one carries the
/// conversation. Tool traffic from other providers is left out.
fn prompt_from(messages: &[ChatMessage]) -> String {
    let turns: Vec<&ChatMessage> = messages
        .iter()
        .filter(|m| matches!(m.role, Role::User | Role::Assistant) && !m.content.is_empty())
        .collect();
    let Some((last, earlier)) = turns.split_last() else {
        return String::new();
    };
    if earlier.is_empty() {
        return last.content.clone();
    }
    let mut out = String::from("Conversation so far:\n");
    for m in earlier {
        let who = if m.role == Role::User {
            "User"
        } else {
            "Assistant"
        };
        out.push_str(&format!("\n{who}: {}\n", m.content));
    }
    out.push_str("\nCurrent request:\n");
    out.push_str(&last.content);
    out
}

#[async_trait]
impl super::Provider for ClaudeCodeProvider {
    fn id(&self) -> &str {
        &self.id
    }
    fn kind(&self) -> ProviderKind {
        ProviderKind::Anthropic
    }
    fn models(&self) -> Vec<String> {
        self.models.clone()
    }
    fn default_model(&self) -> String {
        self.default_model.clone()
    }
    fn runs_own_tools(&self) -> bool {
        true
    }
    // The CLI has no listing; its aliases always mean the newest models.
    async fn list_models(&self) -> Result<Vec<String>> {
        Ok(self.models.clone())
    }

    async fn stream_chat(
        &self,
        req: ChatRequest,
        tx: mpsc::Sender<ProviderEvent>,
    ) -> Result<ChatOutcome> {
        let binary = self
            .binary
            .as_ref()
            .ok_or_else(|| self.error(format!("`claude` is not on PATH: {INSTALL_HINT}")))?;
        let mut command = Command::new(binary);
        command.args([
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--model",
            &req.model,
        ]);
        match &req.local_agent {
            Some(local) => {
                command.current_dir(&local.workspace).args([
                    "--permission-mode",
                    if local.allow_edits {
                        "acceptEdits"
                    } else {
                        "plan"
                    },
                    // Nobody can answer a prompt from a headless run.
                    "--permission-prompts",
                    "none",
                ]);
            }
            // Summaries and titles need no tools at all.
            None => {
                command.args(["--tools", ""]);
            }
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Cancelling the turn drops this future.
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| self.error(format!("could not start claude: {e}")))?;
        let mut stderr = child.stderr.take().expect("piped stderr");
        let errors = tokio::spawn(async move {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text).await;
            text
        });
        let prompt = prompt_from(&req.messages);
        if let Some(mut stdin) = child.stdin.take() {
            // If claude quits early, its own message says more than a broken pipe.
            let _ = stdin.write_all(prompt.as_bytes()).await;
        }

        let mut out = ChatOutcome {
            model: req.model.clone(),
            finish_reason: "stop".into(),
            ..Default::default()
        };
        let mut failure = None;
        let mut result = None;
        let mut lines = BufReader::new(child.stdout.take().expect("piped stdout")).lines();
        while let Some(line) = lines.next_line().await? {
            let Ok(event) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            // Subagents inside Claude Code report under their parent call.
            if event["parent_tool_use_id"].is_string() {
                continue;
            }
            match event["type"].as_str() {
                Some("stream_event") => {
                    let inner = &event["event"];
                    // Keep the text of successive steps apart.
                    if inner["type"] == "content_block_start"
                        && inner["content_block"]["type"] == "text"
                        && !out.content.is_empty()
                        && !out.content.ends_with('\n')
                    {
                        out.content.push_str("\n\n");
                        let _ = tx.send(ProviderEvent::TextDelta("\n\n".into())).await;
                    }
                    if let Some(text) = inner["delta"]["text"].as_str() {
                        out.content.push_str(text);
                        let _ = tx.send(ProviderEvent::TextDelta(text.to_string())).await;
                    }
                    if let Some(text) = inner["delta"]["thinking"].as_str() {
                        out.reasoning.push_str(text);
                        let _ = tx
                            .send(ProviderEvent::ReasoningDelta(text.to_string()))
                            .await;
                    }
                }
                Some("assistant") => {
                    for block in event["message"]["content"].as_array().into_iter().flatten() {
                        if block["type"] == "tool_use" {
                            let note = tool_note(block);
                            out.reasoning.push_str(&note);
                            let _ = tx.send(ProviderEvent::ReasoningDelta(note)).await;
                        }
                    }
                }
                Some("result") => {
                    let usage = &event["usage"];
                    let count = |k: &str| usage[k].as_u64().unwrap_or(0);
                    out.usage = Usage {
                        input_tokens: count("input_tokens")
                            + count("cache_read_input_tokens")
                            + count("cache_creation_input_tokens"),
                        output_tokens: count("output_tokens"),
                        cached_tokens: count("cache_read_input_tokens"),
                    };
                    let text = event["result"].as_str().unwrap_or_default().to_string();
                    if event["is_error"] == true {
                        failure = Some(if text.is_empty() {
                            event["subtype"].as_str().unwrap_or("error").to_string()
                        } else {
                            text
                        });
                    } else {
                        result = Some(text);
                    }
                }
                _ => {}
            }
        }
        let status = child.wait().await?;
        if let Some(message) = failure {
            return Err(self.error(message));
        }
        if result.is_none() && !status.success() {
            let text = errors.await.unwrap_or_default();
            let last = text
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("claude exited without a reply");
            return Err(self.error(super::truncate(last, 500)));
        }
        if out.content.is_empty() {
            out.content = result.unwrap_or_default();
            let _ = tx.send(ProviderEvent::TextDelta(out.content.clone())).await;
        }
        Ok(out)
    }
}

/// One line saying what Claude Code is doing.
fn tool_note(block: &Value) -> String {
    let name = block["name"].as_str().unwrap_or("tool");
    let input = &block["input"];
    let target = ["command", "file_path", "path", "pattern", "description"]
        .iter()
        .find_map(|k| input[k].as_str())
        .unwrap_or_default();
    format!("→ {name} {}\n", super::truncate(target, 120))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_message_is_sent_as_is_and_history_is_labelled() {
        let system = ChatMessage::system("rules");
        let first = ChatMessage::user("hi");
        assert_eq!(prompt_from(&[system.clone(), first.clone()]), "hi");
        let prompt = prompt_from(&[
            system,
            first,
            ChatMessage::assistant("hello"),
            ChatMessage::user("again"),
        ]);
        assert!(prompt.contains("User: hi") && prompt.contains("Assistant: hello"));
        assert!(prompt.ends_with("Current request:\nagain"));
        assert!(!prompt.contains("rules"));
    }
}
