//! The `/mcp` screen: add, edit and remove MCP servers without a config file.

use hadal_core::config::McpServerConfig;
use hadal_core::tools::ServerStatus;

use super::*;
use crate::picker::Row;

/// Which page of the screen is open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) enum View {
    #[default]
    List,
    Server(String),
}

/// What the one-line text box is collecting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Field {
    Add,
    Target(String),
    Variable(String),
    Token(String),
}

fn row(label: &str, detail: impl Into<String>, id: &str) -> Row {
    Row::item(label, detail, (id.to_string(), String::new()), false)
}

/// Split a pasted command line. Quotes group words; backslashes are kept, so
/// Windows paths survive.
fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut started = false;
    for ch in line.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => word.push(ch),
            // An apostrophe inside a word is part of it.
            None if ch == '"' || (ch == '\'' && !started) => {
                quote = Some(ch);
                started = true;
            }
            None if ch.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            None => {
                word.push(ch);
                started = true;
            }
        }
    }
    if started {
        out.push(word);
    }
    out
}

fn is_url(text: &str) -> bool {
    text.starts_with("http://") || text.starts_with("https://")
}

/// A short name for a server, taken from its package or host.
fn server_name(words: &[String]) -> String {
    let first = words.first().map(String::as_str).unwrap_or("");
    let raw = if is_url(first) {
        let host = first.split("//").nth(1).unwrap_or("");
        let host = host.split(['/', ':']).next().unwrap_or("");
        host.split('.')
            .find(|label| !matches!(*label, "www" | "mcp" | "api"))
            .filter(|label| !label.chars().all(|c| c.is_ascii_digit()))
            .unwrap_or("")
    } else if first.ends_with("docker") {
        words.last().map(String::as_str).unwrap_or("")
    } else {
        words
            .iter()
            .skip(1)
            .map(String::as_str)
            .find(|w| !w.starts_with('-') && !matches!(*w, "run" | "exec"))
            .unwrap_or(first)
    };
    let mut parts = raw.rsplit(['/', '\\']);
    let last = parts.next().unwrap_or("");
    // `package@1.2.3` is the package.
    let mut last = match last.find('@') {
        Some(at) if at > 0 => &last[..at],
        _ => last,
    };
    // `@playwright/mcp` is named by its scope.
    if matches!(last, "mcp" | "server") {
        last = parts.next().map_or(last, |p| p.trim_start_matches('@'));
    }
    let mut name = last.to_ascii_lowercase().replace('_', "-");
    for ext in [".js", ".mjs", ".py", ".exe", ".cmd", ":latest"] {
        name = name.strip_suffix(ext).unwrap_or(&name).to_string();
    }
    for prefix in ["mcp-server-", "server-", "mcp-"] {
        name = name.strip_prefix(prefix).unwrap_or(&name).to_string();
    }
    for suffix in ["-mcp-server", "-mcp", "-server"] {
        name = name.strip_suffix(suffix).unwrap_or(&name).to_string();
    }
    name.retain(|c| c.is_ascii_alphanumeric() || c == '-');
    match name.trim_matches('-') {
        "" => "server".to_string(),
        name => name.to_string(),
    }
}

/// Point a server at a URL or a command line. False when the line has neither.
fn set_target(cfg: &mut McpServerConfig, line: &str) -> bool {
    let mut parts = words(line);
    if parts.is_empty() {
        return false;
    }
    if is_url(&parts[0]) {
        cfg.url = parts.swap_remove(0);
        cfg.command.clear();
        cfg.args.clear();
    } else {
        cfg.command = parts.remove(0);
        cfg.args = parts;
        cfg.url.clear();
    }
    true
}

/// The line that `set_target` would read back.
fn target_line(cfg: &McpServerConfig) -> String {
    if !cfg.url.is_empty() {
        return cfg.url.clone();
    }
    std::iter::once(&cfg.command)
        .chain(&cfg.args)
        .map(|w| {
            if w.is_empty() || w.contains(char::is_whitespace) {
                format!("\"{w}\"")
            } else {
                w.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn env_name(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with(|c: char| c.is_ascii_digit())
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl App {
    pub(super) fn open_mcp(&mut self) {
        self.open_dialog(Dialog::Mcp, "");
        self.show_mcp(View::List, "__add");
    }

    fn show_mcp(&mut self, view: View, select: &str) {
        self.mcp_view = view;
        self.pending_delete = None;
        self.dialog = Dialog::Mcp;
        self.dialog_query.clear();
        let rows = self.mcp_rows();
        self.dialog_index = rows
            .iter()
            .position(|r| r.route.as_ref().is_some_and(|(id, _)| id == select))
            .unwrap_or_else(|| crate::picker::first_selectable(&rows));
        self.dialog_scroll = 0;
    }

    pub(super) fn mcp_title(&self) -> &'static str {
        match self.mcp_view {
            View::List => "MCP servers",
            View::Server(_) => "Edit server",
        }
    }

    fn mcp_status(&self, name: &str) -> String {
        if self.config.mcp.get(name).is_some_and(|c| !c.enabled) {
            return "off".into();
        }
        match self.agent.tools.server_status(name) {
            Some(ServerStatus::Connecting) => "connecting…".into(),
            Some(ServerStatus::Ready(1)) => "1 tool".into(),
            Some(ServerStatus::Ready(n)) => format!("{n} tools"),
            Some(ServerStatus::Failed(_)) => "failed".into(),
            None => "not connected".into(),
        }
    }

    pub(super) fn mcp_rows(&self) -> Vec<Row> {
        let mut out = Vec::new();
        match &self.mcp_view {
            View::List => {
                for name in self.config.mcp.keys() {
                    out.push(row(name, self.mcp_status(name), name));
                }
                if self.config.mcp.is_empty() {
                    out.push(Row::note("None yet: servers give the agent more tools"));
                }
                out.push(row("Add a server", "paste its command or URL", "__add"));
            }
            View::Server(name) => {
                let Some(cfg) = self.config.mcp.get(name) else {
                    return vec![row("Back", "", "__back")];
                };
                out.push(Row::heading(format!("{name} · {}", self.mcp_status(name))));
                out.push(Row::note(target_line(cfg)));
                if let Some(ServerStatus::Failed(why)) = self.agent.tools.server_status(name) {
                    out.push(Row::note(why));
                }
                out.push(row(
                    "Enabled",
                    if cfg.enabled { "yes" } else { "no" },
                    "__enabled",
                ));
                let pending = self.pending_delete.as_deref();
                if cfg.url.is_empty() {
                    out.push(row("Change command", "", "__target"));
                    for key in cfg.env.keys() {
                        let id = format!("env:{key}");
                        let detail = if pending == Some(&id) {
                            "press Enter again to remove"
                        } else {
                            "set"
                        };
                        out.push(row(key, detail, &id));
                    }
                    out.push(row("Add a variable", "such as an API key", "__variable"));
                } else {
                    out.push(row("Change URL", "", "__target"));
                    let token = !cfg.auth_file.is_empty() || !cfg.auth_env.is_empty();
                    out.push(row(
                        "Access token",
                        if token { "set" } else { "none" },
                        "__token",
                    ));
                }
                out.push(row("Reconnect", "", "__reconnect"));
                let confirm = pending == Some("__remove");
                out.push(row(
                    "Remove",
                    if confirm { "press Enter again" } else { "" },
                    "__remove",
                ));
                out.push(row("Back", "", "__back"));
            }
        }
        let q = self.dialog_query.to_lowercase();
        if !q.is_empty() {
            out.retain(|r| r.selectable() && r.label.to_lowercase().contains(&q));
            if out.is_empty() {
                out.push(Row::note("No results · clear search"));
            }
        }
        out
    }

    /// Enter or click on a row of the screen.
    pub(super) fn pick_mcp(&mut self) {
        let rows = self.mcp_rows();
        let Some((id, _)) = crate::picker::selected_route(&rows, self.dialog_index) else {
            return;
        };
        let View::Server(name) = self.mcp_view.clone() else {
            if id == "__add" {
                self.edit_mcp_text(Field::Add, String::new());
            } else {
                self.show_mcp(View::Server(id), "__enabled");
            }
            return;
        };
        // Removing takes a second Enter on the same row.
        let confirmed = self.pending_delete.take().as_deref() == Some(id.as_str());
        match id.as_str() {
            "__enabled" => {
                if let Some(cfg) = self.config.mcp.get_mut(&name) {
                    cfg.enabled ^= true;
                }
                self.apply_mcp(&name);
            }
            "__target" => {
                let line = self.config.mcp.get(&name).map(target_line);
                self.edit_mcp_text(Field::Target(name), line.unwrap_or_default());
            }
            "__variable" => self.edit_mcp_text(Field::Variable(name), String::new()),
            "__token" => self.edit_mcp_text(Field::Token(name), String::new()),
            "__reconnect" => self.apply_mcp(&name),
            "__remove" if confirmed => {
                self.drop_token_file(&name);
                self.config.mcp.remove(&name);
                self.apply_mcp(&name);
                self.show_mcp(View::List, "__add");
            }
            "__remove" => self.pending_delete = Some(id),
            variable if variable.starts_with("env:") => {
                if confirmed {
                    if let Some(cfg) = self.config.mcp.get_mut(&name) {
                        cfg.env.remove(&variable["env:".len()..]);
                    }
                    self.apply_mcp(&name);
                } else {
                    self.pending_delete = Some(id);
                }
            }
            _ => self.show_mcp(View::List, &name),
        }
    }

    /// Save the config and bring the running server in line with it.
    fn apply_mcp(&mut self, name: &str) {
        if let Err(e) = self.config.save(&self.paths) {
            self.push("error", format!("could not save: {e}"));
        }
        match self.config.mcp.get(name) {
            Some(cfg) => {
                tokio::spawn(hadal_core::mcp::attach(&self.agent.tools, name, cfg));
            }
            None => self.agent.tools.remove_server(name),
        }
    }

    fn edit_mcp_text(&mut self, field: Field, current: String) {
        self.mcp_field = Some(field);
        self.dialog = Dialog::McpText;
        self.dialog_query = current;
    }

    pub(super) fn mcp_text_prompt(&self) -> (&'static str, &'static str) {
        match self.mcp_field {
            Some(Field::Variable(_)) => ("NAME=value · ", "saved in config.toml"),
            Some(Field::Token(_)) => ("access token · ", "empty removes it"),
            _ => (
                "command or URL · ",
                "npx -y <package>   or   https://host/mcp",
            ),
        }
    }

    /// What the box shows: secrets as dots.
    pub(super) fn mcp_text_shown(&self) -> String {
        let text = &self.dialog_query;
        let dots = |s: &str| "•".repeat(s.chars().count().min(40));
        match (&self.mcp_field, text.split_once('=')) {
            (Some(Field::Token(_)), _) => dots(text),
            (Some(Field::Variable(_)), Some((key, value))) => format!("{key}={}", dots(value)),
            _ => text.clone(),
        }
    }

    pub(super) fn submit_mcp_text(&mut self) {
        let text = self.dialog_query.trim().to_string();
        let Some(field) = self.mcp_field.clone() else {
            return self.show_mcp(View::List, "__add");
        };
        let name = match field {
            Field::Add => {
                let mut cfg = McpServerConfig::default();
                if !set_target(&mut cfg, &text) {
                    return;
                }
                let wanted = server_name(&words(&text));
                let name = std::iter::once(wanted.clone())
                    .chain((2..).map(|n| format!("{wanted}-{n}")))
                    .find(|name| !self.config.mcp.contains_key(name))
                    .expect("an unused name");
                self.config.mcp.insert(name.clone(), cfg);
                name
            }
            Field::Target(name) => {
                let Some(cfg) = self.config.mcp.get_mut(&name) else {
                    return self.show_mcp(View::List, "__add");
                };
                if !set_target(cfg, &text) {
                    return;
                }
                name
            }
            Field::Variable(name) => {
                // Stay in the box until it reads as NAME=value.
                let Some((key, value)) = text.split_once('=') else {
                    return;
                };
                let key = key.trim();
                if !env_name(key) {
                    return;
                }
                if let Some(cfg) = self.config.mcp.get_mut(&name) {
                    cfg.env.insert(key.to_string(), value.trim().to_string());
                }
                name
            }
            Field::Token(name) => {
                if let Err(e) = self.set_token(&name, &text) {
                    self.push("error", format!("could not save the token: {e}"));
                }
                name
            }
        };
        self.mcp_field = None;
        self.apply_mcp(&name);
        self.show_mcp(View::Server(name), "__back");
    }

    fn token_file(&self, name: &str) -> std::path::PathBuf {
        let safe: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        self.paths.home.join("mcp").join(format!("{safe}.token"))
    }

    /// Delete the token file, but only one this screen wrote.
    fn drop_token_file(&self, name: &str) {
        let ours = self.token_file(name);
        let used = self.config.mcp.get(name).map(|c| c.auth_file.as_str());
        if used == Some(ours.to_string_lossy().as_ref()) {
            let _ = std::fs::remove_file(ours);
        }
    }

    /// Tokens go in a private file, never in config.toml.
    fn set_token(&mut self, name: &str, token: &str) -> std::result::Result<(), String> {
        let path = self.token_file(name);
        if token.is_empty() {
            self.drop_token_file(name);
        } else {
            hadal_core::config::write_atomic(&path, token.as_bytes()).map_err(|e| e.to_string())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                    .map_err(|e| e.to_string())?;
            }
        }
        if let Some(cfg) = self.config.mcp.get_mut(name) {
            cfg.auth_env.clear();
            cfg.auth_file = if token.is_empty() {
                String::new()
            } else {
                path.to_string_lossy().into_owned()
            };
        }
        Ok(())
    }

    /// Esc on this screen goes back one step before it closes.
    pub(super) fn escape_mcp(&mut self) {
        match (self.dialog == Dialog::McpText, self.mcp_field.take()) {
            (true, Some(Field::Target(n) | Field::Variable(n) | Field::Token(n))) => {
                self.show_mcp(View::Server(n), "__enabled");
            }
            (true, _) => self.show_mcp(View::List, "__add"),
            _ if self.mcp_view != View::List => self.show_mcp(View::List, "__add"),
            _ => self.close_dialog(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pasted_line_becomes_a_command_or_a_url() {
        let mut cfg = McpServerConfig::default();
        let line = r#"npx -y @modelcontextprotocol/server-filesystem "C:\My Code""#;
        assert!(set_target(&mut cfg, line));
        assert_eq!(cfg.command, "npx");
        assert_eq!(cfg.args[2], r"C:\My Code");
        assert_eq!(target_line(&cfg), line);
        assert!(set_target(&mut cfg, "https://mcp.linear.app/mcp"));
        assert!(cfg.command.is_empty() && cfg.args.is_empty());
        assert!(cfg.enabled && cfg.timeout_secs == 60);
        assert!(!set_target(&mut cfg, "   "));
    }

    #[test]
    fn servers_are_named_after_their_package_or_host() {
        for (line, name) in [
            (
                "npx -y @modelcontextprotocol/server-filesystem .",
                "filesystem",
            ),
            ("uvx mcp-server-fetch", "fetch"),
            ("python -m mcp_server_git", "git"),
            ("npx -y @playwright/mcp@latest", "playwright"),
            ("docker run -i --rm -e TOKEN mcp/github", "github"),
            ("https://mcp.linear.app/mcp", "linear"),
            ("http://127.0.0.1:8000/mcp", "server"),
            ("my-tool", "my-tool"),
        ] {
            assert_eq!(server_name(&words(line)), name, "{line}");
        }
    }
}
