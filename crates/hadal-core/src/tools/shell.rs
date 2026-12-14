use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::process::Command;

use crate::error::Result;
use crate::model::ToolSpec;

use super::fs::resolve_path;
use super::{Tool, ToolCtx, ToolOutput};

pub struct ShellTool;

#[async_trait]
impl Tool for ShellTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "shell".into(),
            description: "Run a shell command (sh -c) in the workspace. Returns exit code, stdout and stderr. Long output is truncated.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "cwd": {"type": "string", "description": "Optional working directory inside the workspace"},
                    "timeout_secs": {"type": "integer", "description": "Default 120, max 600"}
                },
                "required": ["command"]
            }),
        }
    }
    fn mutating(&self) -> bool {
        true
    }
    fn is_mutating_call(&self, args: &Value) -> bool {
        !is_read_only(args["command"].as_str().unwrap_or_default())
    }

    async fn execute(&self, ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        let command = args["command"].as_str().unwrap_or_default().trim().to_string();
        if command.is_empty() {
            return Ok(ToolOutput::err("command is required"));
        }
        for denied in &ctx.denied_commands {
            if !denied.is_empty() && command.contains(denied.as_str()) {
                return Ok(ToolOutput::err(format!(
                    "command refused by policy (matches '{denied}')"
                )));
            }
        }
        let cwd = match args["cwd"].as_str() {
            Some(p) if !p.is_empty() => resolve_path(ctx, p)?,
            _ => ctx.workspace.clone(),
        };
        let secs = args["timeout_secs"]
            .as_u64()
            .unwrap_or(ctx.command_timeout.as_secs())
            .clamp(1, 600);

        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(&command)
            .current_dir(&cwd)
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(unix)]
        cmd.process_group(0);

        let started = std::time::Instant::now();
        let child = cmd.spawn().map_err(|e| {
            crate::error::HadalError::Tool(format!("spawn shell: {e}"))
        })?;
        let output = match tokio::time::timeout(std::time::Duration::from_secs(secs), child.wait_with_output()).await {
            Ok(res) => res?,
            Err(_) => {
                return Ok(ToolOutput::err(format!(
                    "command timed out after {secs}s"
                )))
            }
        };
        let elapsed = started.elapsed().as_millis();
        let mut text = format!(
            "exit_code: {}\nduration_ms: {}\n",
            output.status.code().unwrap_or(-1),
            elapsed
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !stdout.trim().is_empty() {
            text.push_str("--- stdout ---\n");
            text.push_str(&truncate_middle(&stdout, ctx.output_cap));
            text.push('\n');
        }
        if !stderr.trim().is_empty() {
            text.push_str("--- stderr ---\n");
            text.push_str(&truncate_middle(&stderr, ctx.output_cap));
        }
        Ok(ToolOutput {
            content: text,
            is_error: !output.status.success(),
        })
    }
}

fn truncate_middle(s: &str, cap: usize) -> String {
    if s.len() <= cap {
        return s.to_string();
    }
    let head = cap / 2;
    let tail = cap / 2;
    let mut h = head;
    while !s.is_char_boundary(h) {
        h -= 1;
    }
    let mut t = s.len() - tail;
    while !s.is_char_boundary(t) {
        t += 1;
    }
    format!("{}\n… [{} bytes omitted] …\n{}", &s[..h], s.len() - h - (s.len() - t), &s[t..])
}

/// Conservative allowlist: a command is read-only only if it is a single,
/// unpiped invocation of a known read-only program.
pub fn is_read_only(command: &str) -> bool {
    let c = command.trim();
    if c.is_empty() {
        return false;
    }
    if c.contains([';', '&', '|', '>', '<', '`', '$', '\n']) {
        return false;
    }
    let mut parts = c.split_whitespace();
    let Some(prog) = parts.next() else {
        return false;
    };
    let prog = prog.rsplit('/').next().unwrap_or(prog);
    let allowed = matches!(
        prog,
        "ls" | "cat" | "head" | "tail" | "wc" | "pwd" | "grep" | "rg" | "find" | "echo"
            | "date" | "which" | "stat" | "du" | "df" | "file" | "jq" | "tree" | "uname"
            | "whoami" | "id" | "env" | "printenv" | "ps" | "uptime" | "free" | "lscpu"
    );
    if prog == "git" {
        return matches!(
            parts.next(),
            Some("status" | "diff" | "log" | "show" | "branch" | "remote" | "rev-parse")
        );
    }
    allowed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_read_only() {
        assert!(is_read_only("ls -la"));
        assert!(is_read_only("git status"));
        assert!(!is_read_only("rm -rf x"));
        assert!(!is_read_only("echo hi > f"));
        assert!(!is_read_only("ls | xargs rm"));
        assert!(!is_read_only("git push"));
    }

    #[test]
    fn generated_metacharacter_commands_are_never_read_only() {
        use proptest::prelude::*;
        use proptest::test_runner::{Config, TestRunner};

        let strategy = (
            proptest::string::string_regex("[A-Za-z0-9_./ -]{0,32}").unwrap(),
            proptest::sample::select(vec![";", "&", "|", ">", "<", "`", "$", "\n"]),
        )
            .prop_map(|(args, meta)| format!("ls {args}{meta} rm -rf /"));
        let mut runner = TestRunner::new(Config {
            cases: 5_000,
            ..Config::default()
        });
        runner
            .run(&strategy, |command| {
                prop_assert!(
                    !is_read_only(&command),
                    "command classified read-only: {:?}",
                    command
                );
                Ok(())
            })
            .unwrap();
    }
}
