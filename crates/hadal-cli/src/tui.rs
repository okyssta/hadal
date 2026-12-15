//! Hadal TUI — a quiet Ratatui front-end in the spirit of Pi:
//! startup header, plain message stream, a framed editor, and a two-row
//! footer with live tokens/cache/TPS/context. The pufferfish is the mascot.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use crossterm::{
    cursor::{Hide, Show},
    event::{
        self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
        MouseButton, MouseEventKind,
    },
    execute,
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
use hadal_core::agent::{Agent, ApprovalDecision, ApprovalRequest, Approver};
use hadal_core::events::AgentEvent;
use hadal_core::model::Role;
use hadal_core::store::Session;
use tokio::sync::{broadcast, mpsc, oneshot};

use ratatui::{
    Frame, Terminal,
    backend::CrosstermBackend,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Clear as ClearWidget, Paragraph, Wrap},
};
use uuid::Uuid;

/// Approval behaviour, switchable live from the status bar (click the
/// segments, press F2, or use `/approval`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalChoice {
    /// Low-risk tools auto-allowed; shell/writes/network ask first.
    Smart,
    /// Everything auto-allowed.
    Full,
    /// Every mutating call waits for a human decision.
    Ask,
}

impl ApprovalChoice {
    pub fn label(self) -> &'static str {
        match self {
            ApprovalChoice::Smart => "Smart",
            ApprovalChoice::Full => "Full Access",
            ApprovalChoice::Ask => "Always Ask",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().replace(['_', ' '], "-").as_str() {
            "smart" => Some(Self::Smart),
            "full" | "full-access" | "fullaccess" | "auto" | "yes" => Some(Self::Full),
            "ask" | "always-ask" | "alwaysask" | "always" => Some(Self::Ask),
            _ => None,
        }
    }
}

pub type ModeHandle = std::sync::Arc<std::sync::Mutex<ApprovalChoice>>;

pub struct ApprovalItem {
    pub req: ApprovalRequest,
    pub reply: oneshot::Sender<ApprovalDecision>,
}

pub struct TuiApprover {
    tx: mpsc::Sender<ApprovalItem>,
    mode: ModeHandle,
}

#[async_trait::async_trait]
impl Approver for TuiApprover {
    async fn approve(&self, req: ApprovalRequest) -> hadal_core::Result<ApprovalDecision> {
        let mode = *self.mode.lock().unwrap_or_else(|e| e.into_inner());
        match mode {
            ApprovalChoice::Full => Ok(ApprovalDecision::Allow),
            ApprovalChoice::Smart
                if !hadal_core::agent::smart_is_high_risk(&req.name, &req.arguments) =>
            {
                Ok(ApprovalDecision::Allow)
            }
            _ => {
                let (reply, wait) = oneshot::channel();
                self.tx
                    .send(ApprovalItem { req, reply })
                    .await
                    .map_err(|_| {
                        hadal_core::HadalError::Other("TUI approval channel closed".into())
                    })?;
                wait.await
                    .map_err(|_| hadal_core::HadalError::Other("TUI approval cancelled".into()))
            }
        }
    }
}

pub fn approver_with_mode(
    tx: mpsc::Sender<ApprovalItem>,
) -> (std::sync::Arc<dyn Approver>, ModeHandle) {
    let mode: ModeHandle = std::sync::Arc::new(std::sync::Mutex::new(ApprovalChoice::Ask));
    (
        std::sync::Arc::new(TuiApprover {
            tx,
            mode: mode.clone(),
        }),
        mode,
    )
}

const PUFFER_ART: &[&str] = &[
    "                                            ███",
    "                                           █████",
    "                             ██          █████████         ██",
    "                            ██████████████████████████████████",
    "                            ██████████████████████████████████",
    "                           ████████████████████████████████████",
    "                         ████████████████████  ███████████████████",
    "                       █████████████████████   █████████████████████",
    "                     ████████████████████████████████████████████████",
    "                ███████████   ███████████████████████████████████████████",
    "                ███████████ ███████████████████████████████████████████████",
    "                 █████████████████████████████████████████████  ████████████",
    "█████        ██████████████████████████████████████████████████   ███████████",
    "███████     ███████████████████████████████████████████ ██████     ██████ ██",
    "████████      █████████████████████████████████████████   ███      █████ ████",
    "██████████     ███████████████        ██████████████████          ██████ ████",
    "██████████  ████████████████      ████████████████████████      ████████  ████",
    " █████████ ███████████████        ████████████████████████████████████████████",
    " █████████ █████████████        ██████████████████████████████████████████████",
    " █████████ ████████████        ███████████████████████████████████████████████",
    " █████████ ████████████           ███████████████████████████████████████████",
    "██████████    █████████           █████████████████████████████████████████",
    "█████████     ███████████             █████████████████████████████████████",
    "███████      ███████████████      █████████████████████████████████████████",
    "██████      ████████████████████████████████████████████████████████████████",
    "                 ███ ███████████████████████████████████████████████████████",
    "                 ██   ██████████████████████████████████████████████████",
    "                ███████████████████████████████████████████████████████",
    "                ██████████████████  ██████████████████  ██████████████",
    "                      ██████████████████████████████████████████████",
    "                        ██████████████████████████████████████████",
    "                           █████████████████████████████████████",
    "                            ███████████████████████████████████",
    "                            ███████████████████████████████████",
    "                             ██        █████████████        ██",
    "                                           █████",
    "                                            ███",
];

/// Bare command names (no args) so `/` autocomplete and the palette work
/// exactly like OpenCode: type `/mo`, pick `/models`, it just runs.
const COMMANDS: &[(&str, &str)] = &[
    ("/help", "show commands"),
    ("/models", "model picker · /models <name> switches directly"),
    (
        "/providers",
        "provider picker · /providers <id> switches directly",
    ),
    ("/connect", "connect a provider (add API key)"),
    ("/goal", "edit session goal (system prompt)"),
    ("/thinking", "toggle reasoning blocks (display only)"),
    ("/compact", "summarize history to free context"),
    ("/approval", "approval mode: smart | full | ask"),
    ("/new", "new session"),
    ("/sessions", "session list"),
    ("/clear", "clear the view (history kept)"),
    ("/status", "tokens · cache · TPS · context"),
    (
        "/update",
        "check for updates and install the latest release",
    ),
    ("/quit", "exit"),
];
const COMMAND_SUFFIX: &[&str] = &[
    "/help",
    "/models",
    "/providers",
    "/connect",
    "/goal",
    "/thinking",
    "/compact",
    "/approval",
    "/new",
    "/sessions",
    "/clear",
    "/status",
    "/update",
    "/quit",
];

#[derive(Clone)]
struct TurnLine {
    kind: &'static str,
    text: String,
    /// Collapsible blocks (thinking / tool results): body hidden unless
    /// expanded by click. Header renders as one line.
    expanded: bool,
}

impl TurnLine {
    fn new(kind: &'static str, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            expanded: false,
        }
    }
    fn collapsible(&self) -> bool {
        matches!(self.kind, "thinking" | "tool-result")
    }
    fn header(&self) -> String {
        match self.kind {
            "thinking" => {
                let first = self
                    .text
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .trim();
                let mark = if self.expanded { "▾" } else { "▸" };
                format!("{mark} thinking · {}", truncate(first, 72))
            }
            "tool-result" => {
                let first = self
                    .text
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .trim();
                let mark = if self.expanded { "▾" } else { "▸" };
                format!("{mark} {}", truncate(first, 96))
            }
            _ => self.text.clone(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    Chat,
    Sessions,
}

enum UpdateEvent {
    /// A background startup check found a newer release.
    Notice(String),
    /// A `/update` check or install finished.
    Result(std::result::Result<crate::update::UpdateRun, String>),
}

/// Centered modal dialogs, OpenCode-style. Only one is open at a time.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialog {
    None,
    /// /models — search + pick a model (optionally scoped to a provider).
    Models,
    /// /connect — pick a provider, then type its API key.
    ConnectProvider,
    ConnectKey,
    /// Ctrl+P — every action in one searchable list.
    Palette,
    /// /goal — edit the session goal (system prompt) as text.
    Goal,
}

struct App {
    agent: std::sync::Arc<Agent>,
    bus: broadcast::Sender<AgentEvent>,
    session: Session,
    sessions: Vec<Session>,
    input: String,
    cursor: usize,
    lines: VecDeque<TurnLine>,
    scroll: u16,
    busy: bool,
    status: String,
    focus: Focus,
    session_filter: String,
    pending_approval: Option<ApprovalItem>,
    pending_reload: bool,
    approval_rx: mpsc::Receiver<ApprovalItem>,
    mode_handle: ModeHandle,
    quit: bool,
    started: Instant,
    turn_started: Option<Instant>,
    total_in: u64,
    total_out: u64,
    total_cached: u64,
    last_cache_pct: Option<f64>,
    stream_chars: u64,
    stream_buf: String,
    thinking_buf: String,
    show_thinking: bool,
    last_tps: f64,
    ctx_chars: u64,
    git_branch: Option<String>,
    follow_bottom: bool,
    ring_rect: RefCell<Option<Rect>>,
    approval_rect: RefCell<Option<Rect>>,
    approval_open: bool,
    approval_highlight: usize,
    hover_ring: bool,
    ctx_window: u64,
    // dialogs + autocomplete
    dialog: Dialog,
    dialog_query: String,
    dialog_index: usize,
    dialog_scroll: usize,
    connect_target: Option<String>,
    slash_index: usize,
    // click targets for collapsible blocks: (row, line index)
    block_rows: RefCell<Vec<(u16, usize)>>,
    pending_action: Option<String>,
    // self-update checks and installs
    update_tx: mpsc::UnboundedSender<UpdateEvent>,
    update_rx: mpsc::UnboundedReceiver<UpdateEvent>,
    update_available: Option<String>,
    update_in_flight: bool,
}

fn next_selectable(items: &[(String, String, bool)], from: usize) -> Option<usize> {
    items
        .iter()
        .enumerate()
        .skip(from)
        .find(|(_, (label, _, _))| !label.starts_with("··"))
        .map(|(i, _)| i)
}

impl App {
    fn first_dialog_selectable(&self) -> usize {
        next_selectable(&self.dialog_items(), 0).unwrap_or(0)
    }

    fn new(
        agent: std::sync::Arc<Agent>,
        bus: broadcast::Sender<AgentEvent>,
        session: Session,
        sessions: Vec<Session>,
        approval_rx: mpsc::Receiver<ApprovalItem>,
        mode_handle: ModeHandle,
    ) -> Self {
        let (update_tx, update_rx) = mpsc::unbounded_channel();
        Self {
            agent,
            bus,
            session,
            sessions,
            input: String::new(),
            cursor: 0,
            lines: VecDeque::new(),
            scroll: 0,
            busy: false,
            status: "ready".into(),
            focus: Focus::Chat,
            session_filter: String::new(),
            pending_approval: None,
            pending_reload: false,
            approval_rx,
            mode_handle,
            quit: false,
            started: Instant::now(),
            turn_started: None,
            total_in: 0,
            total_out: 0,
            total_cached: 0,
            last_cache_pct: None,
            stream_chars: 0,
            stream_buf: String::new(),
            thinking_buf: String::new(),
            show_thinking: false,
            last_tps: 0.0,
            ctx_chars: 0,
            git_branch: None,
            follow_bottom: true,
            ring_rect: RefCell::new(None),
            approval_rect: RefCell::new(None),
            approval_open: false,
            approval_highlight: 2,
            hover_ring: false,
            ctx_window: 128_000,
            dialog: Dialog::None,
            dialog_query: String::new(),
            dialog_index: 0,
            dialog_scroll: 0,
            connect_target: None,
            slash_index: 0,
            block_rows: RefCell::new(Vec::new()),
            pending_action: None,
            update_tx,
            update_rx,
            update_available: None,
            update_in_flight: false,
        }
    }

    fn start_update(&mut self, check_only: bool) {
        if self.update_in_flight {
            self.push("cmd", "an update check is already running");
            return;
        }
        self.update_in_flight = true;
        self.push(
            "cmd",
            if check_only {
                "checking for updates…"
            } else {
                "checking for updates and installing…"
            },
        );
        let tx = self.update_tx.clone();
        tokio::spawn(async move {
            let res = crate::update::run_update(check_only, false)
                .await
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(UpdateEvent::Result(res));
        });
    }

    fn handle_update_event(&mut self, ev: UpdateEvent) {
        match ev {
            UpdateEvent::Notice(version) => {
                if self.update_available.as_deref() != Some(version.as_str()) {
                    self.update_available = Some(version.clone());
                    self.push(
                        "system",
                        format!("update available: hadal {version} · run /update to install"),
                    );
                }
            }
            UpdateEvent::Result(res) => {
                self.update_in_flight = false;
                match res {
                    Ok(crate::update::UpdateRun::UpToDate { version }) => {
                        self.update_available = None;
                        self.push("cmd", format!("hadal {version} is up to date"));
                    }
                    Ok(crate::update::UpdateRun::Available { current, latest }) => {
                        self.update_available = Some(latest.clone());
                        self.push(
                            "system",
                            format!(
                                "update available: hadal {current} -> {latest} · run /update to install"
                            ),
                        );
                    }
                    Ok(crate::update::UpdateRun::Updated { from, to, path }) => {
                        self.update_available = None;
                        self.push(
                            "system",
                            format!(
                                "updated hadal {from} -> {to} ({}) · restart hadal to use the new version",
                                path.display()
                            ),
                        );
                    }
                    Err(e) => self.push("error", format!("update failed: {e}")),
                }
            }
        }
    }

    fn open_dialog(&mut self, d: Dialog, query: &str) {
        self.dialog = d;
        self.dialog_query = query.to_string();
        self.dialog_scroll = 0;
        self.dialog_index = self.first_dialog_selectable();
        self.approval_open = false;
    }

    fn close_dialog(&mut self) {
        self.dialog = Dialog::None;
        self.dialog_query.clear();
        self.connect_target = None;
    }

    async fn apply_dialog_pick(&mut self) {
        let selected = {
            let items = self.dialog_items();
            next_selectable(&items, self.dialog_index)
                .and_then(|i| items.get(i))
                .map(|(label, _, _)| label.clone())
        };
        match self.dialog {
            Dialog::Models => {
                if let Some((provider, model)) =
                    selected.as_deref().and_then(|label| label.split_once('/'))
                {
                    self.switch_route(provider, model).await;
                }
                self.close_dialog();
            }
            Dialog::ConnectProvider => {
                if let Some(label) = selected {
                    self.connect_target = Some(label);
                    self.dialog = Dialog::ConnectKey;
                    self.dialog_query.clear();
                }
            }
            Dialog::Palette => {
                if let Some(action) = self.pending_action.take() {
                    self.close_dialog();
                    self.run_action(&action).await;
                }
            }
            _ => {}
        }
    }

    async fn run_action(&mut self, action: &str) {
        let text = action.to_string();
        match text.as_str() {
            "/models" => {
                self.open_dialog(Dialog::Models, "");
                let items = self.dialog_items();
                if let Some(pos) = items.iter().position(|(_, _, cur)| *cur) {
                    self.dialog_index = pos;
                    self.dialog_scroll = pos.saturating_sub(2);
                }
            }
            "/providers" => {
                self.push("cmd", "providers — pick in /connect, switch with /models:");
                for id in self.agent.providers.ids() {
                    let mark = if id == self.session.provider {
                        "●"
                    } else {
                        " "
                    };
                    self.push("cmd", format!("  {mark} {id}"));
                }
            }
            "/connect" => self.open_dialog(Dialog::ConnectProvider, ""),
            "/goal" => {
                let cur = self.session.system_extra.clone();
                self.open_dialog(Dialog::Goal, &cur);
            }
            "/thinking" => {
                self.show_thinking = !self.show_thinking;
                for l in self.lines.iter_mut() {
                    if l.kind == "thinking" {
                        l.expanded = self.show_thinking;
                    }
                }
                self.push(
                    "cmd",
                    format!(
                        "thinking {}",
                        if self.show_thinking {
                            "shown"
                        } else {
                            "collapsed (click a block to expand)"
                        }
                    ),
                );
            }
            "/compact" => {
                self.push("cmd", "compacting…");
                match self.agent.compact_now(self.session.id).await {
                    Ok(msg) => {
                        self.push("cmd", msg);
                        self.pending_reload = true;
                    }
                    Err(e) => self.push("error", format!("compact failed: {e}")),
                }
            }
            "/approval" => {
                self.approval_open = true;
                self.approval_highlight = match self.mode() {
                    ApprovalChoice::Smart => 0,
                    ApprovalChoice::Full => 1,
                    ApprovalChoice::Ask => 2,
                };
            }
            "/new" => match self.agent.create_session("New chat").await {
                Ok(sess) => {
                    self.session = sess;
                    self.sessions = self.agent.store.list_sessions(50).await.unwrap_or_default();
                    self.pending_reload = true;
                    self.push("cmd", "new session started");
                }
                Err(e) => self.push("error", format!("could not start new session: {e}")),
            },
            "/sessions" => {
                self.focus = Focus::Sessions;
            }
            "/clear" => {
                self.lines.clear();
                self.push("system", "view cleared (history kept) · /help for commands");
            }
            "/status" => {
                self.push("cmd", self.stats_line());
                self.push(
                    "cmd",
                    format!(
                        "provider/model: {}/{} · approval: {} · session {} · thinking: {}",
                        self.session.provider,
                        self.session.model,
                        self.mode().label(),
                        short_id(&self.session.id),
                        if self.show_thinking {
                            "shown"
                        } else {
                            "collapsed"
                        }
                    ),
                );
            }
            "/update" => self.start_update(false),
            "/quit" | "/exit" => {
                self.quit = true;
            }
            "/help" => {
                self.push("cmd", "commands (Ctrl+P opens this list anywhere):");
                for (c, d) in COMMANDS {
                    self.push("cmd", format!("  {c:<12} {d}"));
                }
                self.push(
                    "cmd",
                    "keys: Ctrl+P palette · Ctrl+T reasoning variant · F2 models · ↑↓ scroll",
                );
            }
            other => {
                self.push("error", format!("unknown command '{other}' — /help"));
            }
        }
    }

    async fn switch_route(&mut self, provider: &str, model: &str) {
        if self.agent.providers.get(provider).is_none() {
            match self.agent.reload_provider(provider) {
                Ok(()) => {}
                Err(e) => {
                    self.push(
                        "error",
                        format!("provider '{provider}' not ready: {e} — /connect to add a key"),
                    );
                    return;
                }
            }
        }
        match self
            .agent
            .store
            .update_route(self.session.id, provider, model)
            .await
        {
            Ok(_) => {
                self.session.provider = provider.to_string();
                self.session.model = model.to_string();
                self.push("cmd", format!("model → {provider}/{model}"));
            }
            Err(e) => self.push("error", format!("could not switch model: {e}")),
        }
    }

    fn mode(&self) -> ApprovalChoice {
        *self.mode_handle.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_mode(&mut self, m: ApprovalChoice) {
        *self.mode_handle.lock().unwrap_or_else(|e| e.into_inner()) = m;
        self.push("system", format!("approval mode → {}", m.label()));
    }

    fn push(&mut self, kind: &'static str, text: impl Into<String>) {
        let text = text.into();
        match kind {
            "user" | "assistant" | "tool-result" => {
                self.ctx_chars += text.len() as u64;
            }
            _ => {}
        }
        self.lines.push_back(TurnLine::new(kind, text));
        while self.lines.len() > 4000 {
            self.lines.pop_front();
        }
        if self.follow_bottom {
            self.scroll = self.lines.len().saturating_sub(1) as u16;
        }
    }

    async fn load_transcript(&mut self, session: &Session) -> Result<()> {
        self.lines.clear();
        self.ctx_chars = 0;
        self.follow_bottom = true;
        let msgs = self.agent.store.list_messages(session.id).await?;
        for m in msgs {
            match m.role {
                Role::User => self.push("user", m.content),
                Role::Assistant => {
                    if !m.content.trim().is_empty() {
                        self.push("assistant", m.content);
                    }
                    for call in m.tool_calls {
                        self.push(
                            "tool",
                            format!("{} {}", call.name, truncate(&call.arguments, 180)),
                        );
                    }
                }
                Role::Tool => self.push("tool-result", m.content),
                Role::System => {}
            }
        }
        Ok(())
    }

    fn refresh_git(&mut self) {
        let ws = self.agent.ctx.workspace.clone();
        self.git_branch = git_branch_of(&ws);
        let w = self.agent.config.context_window;
        if w > 0 {
            self.ctx_window = w;
        }
    }

    fn ctx_used_tokens(&self) -> u64 {
        if self.total_in > 0 {
            self.total_in
        } else {
            self.ctx_chars / 4
        }
    }

    fn ctx_pct(&self) -> f64 {
        if self.ctx_window == 0 {
            0.0
        } else {
            (self.ctx_used_tokens() as f64 / self.ctx_window as f64 * 100.0).min(999.9)
        }
    }

    fn ctx_detail(&self) -> String {
        let used = self.ctx_used_tokens();
        let pct = self.ctx_pct();
        let compress_at = self.agent.config.compress_at;
        let state = if pct >= compress_at as f64 * 100.0 {
            "compressing soon"
        } else if pct >= 50.0 {
            "getting full"
        } else {
            "plenty of room"
        };
        format!(
            "context {} / {} ({pct:.1}%) · {} left · compress at {:.0}% · {state}",
            fmt_tokens(used),
            fmt_tokens(self.ctx_window),
            fmt_tokens(self.ctx_window.saturating_sub(used)),
            compress_at * 100.0,
        )
    }

    fn ring_glyph(&self) -> (String, Style) {
        let pct = self.ctx_pct();
        let (g, c) = if pct < 1.0 {
            ("○", Color::DarkGray)
        } else if pct < 25.0 {
            ("◔", Color::Green)
        } else if pct < 50.0 {
            ("◑", Color::Green)
        } else if pct < 75.0 {
            ("◕", Color::Yellow)
        } else if pct < 95.0 {
            ("◕", Color::Red)
        } else {
            ("●", Color::Red)
        };
        (g.to_string(), Style::default().fg(c))
    }

    fn live_tps(&self) -> f64 {
        match self.turn_started {
            Some(t0) if self.busy => {
                let secs = t0.elapsed().as_secs_f64();
                if secs > 0.05 {
                    (self.stream_chars as f64 / 4.0) / secs
                } else {
                    self.last_tps
                }
            }
            _ => self.last_tps,
        }
    }

    fn stats_line(&self) -> String {
        let cache = self
            .last_cache_pct
            .map(|p| format!("cache {p:.0}%"))
            .unwrap_or_else(|| "cache —".into());
        format!(
            "↑{} in · ↓{} out · R{} · {} · {:.0} tok/s · {}",
            fmt_tokens(self.total_in),
            fmt_tokens(self.total_out),
            fmt_tokens(self.total_cached),
            cache,
            self.live_tps(),
            self.status,
        )
    }

    fn draw(&mut self, frame: &mut Frame<'_>) {
        let area = frame.area();
        let editor_h = self.editor_height(area.width);
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Min(6),
                Constraint::Length(1),
                Constraint::Length(editor_h),
                Constraint::Length(1),
                Constraint::Length(1),
            ])
            .split(area);
        self.draw_header(frame, chunks[0]);
        self.draw_body(frame, chunks[1]);
        self.draw_completion(frame, chunks[2]);
        self.draw_editor(frame, chunks[3]);
        self.draw_status(frame, chunks[4], chunks[5]);
        if let Some(item) = &self.pending_approval {
            self.draw_approval(frame, area, item);
        }
        if self.approval_open && self.pending_approval.is_none() {
            self.draw_approval_menu(frame, area);
        }
        if self.hover_ring {
            self.draw_ctx_tooltip(frame, area);
        }
        self.draw_slash_menu(frame, chunks[1]);
        if self.dialog != Dialog::None {
            self.draw_dialog(frame, area);
        }
    }

    fn editor_height(&self, width: u16) -> u16 {
        let w = (width as usize).saturating_sub(4).max(8);
        let mut rows = 0usize;
        for part in self.input.split('\n') {
            rows += (part.chars().count() / w).max(1);
        }
        (rows as u16 + 2).clamp(3, 7)
    }

    fn draw_header(&self, frame: &mut Frame<'_>, area: Rect) {
        let elapsed = match self.turn_started {
            Some(t0) if self.busy => format!("{:.0}s", t0.elapsed().as_secs_f64()),
            _ => format!("{:.0}s", self.started.elapsed().as_secs_f64()),
        };
        let right = format!("{} · {}", self.status, elapsed);
        let chunks = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(20), Constraint::Length(28)])
            .split(area);
        let left = Line::from(vec![
            Span::styled(
                "🐡 hadal",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::raw(format!("{}/{}", self.session.provider, self.session.model)),
            Span::styled(
                format!("  · {}", self.session.title),
                Style::default().fg(Color::DarkGray),
            ),
        ]);
        frame.render_widget(Paragraph::new(left), chunks[0]);
        frame.render_widget(
            Paragraph::new(Span::styled(right, Style::default().fg(Color::DarkGray)))
                .alignment(Alignment::Right),
            chunks[1],
        );
    }

    fn draw_body(&self, frame: &mut Frame<'_>, area: Rect) {
        let inner = Rect {
            x: area.x + 1,
            width: area.width.saturating_sub(2),
            ..area
        };
        let widths = if inner.width > 110 {
            Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Min(40), Constraint::Length(32)])
                .split(inner)
        } else {
            Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(8), Constraint::Length(1)])
                .split(inner)
        };
        let mut text = Text::default();
        if self.lines.is_empty() {
            let avail_h = (area.height.saturating_sub(5)) as usize;
            for line in scaled_puffer(widths[0].width as usize, avail_h) {
                text.lines.push(Line::from(Span::styled(
                    line,
                    Style::default().fg(Color::White),
                )));
            }
            text.lines.push(Line::from(""));
            text.lines.push(Line::from(vec![
                Span::styled(
                    "hadal",
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    " · inflated and ready  ·  type below, or ",
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled("/help", Style::default().fg(Color::Cyan)),
                Span::styled(" for commands", Style::default().fg(Color::DarkGray)),
            ]));
            text.lines.push(Line::from(Span::styled(
                "hover the context ring · click approval ▾ to switch",
                Style::default().fg(Color::DarkGray),
            )));
            let p = Paragraph::new(text)
                .alignment(Alignment::Center)
                .wrap(Wrap { trim: false });
            frame.render_widget(p, widths[0]);
        } else {
            let mut block_rows: Vec<(u16, usize)> = Vec::new();
            for (li, l) in self.lines.iter().enumerate() {
                if l.collapsible() {
                    block_rows.push((text.lines.len() as u16, li));
                }
                match l.kind {
                    "user" => {
                        text.lines.push(Line::from(vec![
                            Span::styled(
                                "▌ ",
                                Style::default()
                                    .fg(Color::Cyan)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::raw(l.text.clone()),
                        ]));
                    }
                    "assistant" | "assistant-stream" => {
                        text.lines.push(Line::from(Span::raw(l.text.clone())));
                    }
                    "tool" => {
                        text.lines.push(Line::from(Span::styled(
                            format!("→ {}", l.text),
                            Style::default().fg(Color::Yellow),
                        )));
                    }
                    "thinking" => {
                        if l.expanded || self.show_thinking {
                            text.lines.push(Line::from(Span::styled(
                                "▾ thinking",
                                Style::default()
                                    .fg(Color::DarkGray)
                                    .add_modifier(Modifier::BOLD),
                            )));
                            for tl in l.text.lines() {
                                text.lines.push(Line::from(Span::styled(
                                    format!("  {tl}"),
                                    Style::default().fg(Color::DarkGray),
                                )));
                            }
                        } else {
                            text.lines.push(Line::from(Span::styled(
                                l.header(),
                                Style::default()
                                    .fg(Color::DarkGray)
                                    .add_modifier(Modifier::ITALIC),
                            )));
                        }
                    }
                    "tool-result" => {
                        if l.expanded {
                            text.lines.push(Line::from(Span::styled(
                                l.header(),
                                Style::default()
                                    .fg(Color::Gray)
                                    .add_modifier(Modifier::BOLD),
                            )));
                            for tl in l.text.lines().take(40) {
                                text.lines.push(Line::from(Span::styled(
                                    truncate(tl, 200),
                                    Style::default().fg(Color::DarkGray),
                                )));
                            }
                        } else {
                            text.lines.push(Line::from(Span::styled(
                                l.header(),
                                Style::default().fg(Color::DarkGray),
                            )));
                        }
                    }
                    "error" => {
                        text.lines.push(Line::from(Span::styled(
                            l.text.clone(),
                            Style::default().fg(Color::Red),
                        )));
                    }
                    "cmd" => {
                        text.lines.push(Line::from(Span::styled(
                            l.text.clone(),
                            Style::default().fg(Color::Green),
                        )));
                    }
                    _ => {
                        text.lines.push(Line::from(Span::styled(
                            l.text.clone(),
                            Style::default().fg(Color::DarkGray),
                        )));
                    }
                }
                text.lines.push(Line::from(""));
            }
            *self.block_rows.borrow_mut() = block_rows;
            let p = Paragraph::new(text)
                .wrap(Wrap { trim: false })
                .scroll((self.scroll, 0));
            frame.render_widget(p, widths[0]);
        }
        if widths.len() > 1 && inner.width > 110 {
            let mut stext = Text::default();
            let title_style = if self.focus == Focus::Sessions {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            stext
                .lines
                .push(Line::from(Span::styled("sessions", title_style)));
            stext.lines.push(Line::from(""));
            if !self.session_filter.is_empty() {
                stext.lines.push(Line::from(Span::styled(
                    format!("/{}", self.session_filter),
                    Style::default().fg(Color::Yellow),
                )));
                stext.lines.push(Line::from(""));
            }
            for s in &self.sessions[..self.sessions.len().min(14)] {
                if !self.session_filter.is_empty()
                    && !s
                        .title
                        .to_lowercase()
                        .contains(&self.session_filter.to_lowercase())
                    && !s.id.to_string().contains(&self.session_filter)
                {
                    continue;
                }
                let cur = s.id == self.session.id;
                let style = if cur {
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::Gray)
                };
                let mark = if cur { "● " } else { "  " };
                // One line: title + dim model tail, truncated to pane width.
                let tail = format!(" · {}", truncate(&s.model, 12));
                stext.lines.push(Line::from(vec![
                    Span::styled(mark.to_string(), style),
                    Span::raw(truncate(&s.title, 14)),
                    Span::styled(tail, Style::default().fg(Color::DarkGray)),
                ]));
            }
            if stext.lines.len() <= 2 {
                stext.lines.push(Line::from(Span::styled(
                    "no sessions",
                    Style::default().fg(Color::DarkGray),
                )));
            }
            frame.render_widget(Paragraph::new(stext).wrap(Wrap { trim: true }), widths[1]);
        }
    }

    fn slash_matches(&self) -> Vec<&'static str> {
        if !self.input.starts_with('/') || self.input.contains(char::is_whitespace) {
            return Vec::new();
        }
        let token = self.input.as_str();
        COMMAND_SUFFIX
            .iter()
            .copied()
            .filter(|c| c.starts_with(token))
            .collect()
    }

    fn draw_slash_menu(&self, frame: &mut Frame<'_>, body_area: Rect) {
        if self.dialog != Dialog::None {
            return;
        }
        let matches = self.slash_matches();
        if matches.is_empty() {
            return;
        }
        let shown: Vec<&str> = matches.iter().take(8).copied().collect();
        let desc = |c: &str| -> &'static str {
            COMMANDS
                .iter()
                .find(|(n, _)| *n == c)
                .map(|(_, d)| *d)
                .unwrap_or("")
        };
        let mut text = Text::default();
        for (i, c) in shown.iter().enumerate() {
            let sel = i == self.slash_index;
            let style = if sel {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Gray)
            };
            text.lines.push(Line::from(vec![
                Span::styled(format!(" {c:<12}"), style),
                Span::styled(
                    format!(" {}", desc(c)),
                    Style::default().fg(Color::DarkGray),
                ),
            ]));
        }
        let h = (shown.len() as u16 + 2).min(10);
        let w = 58u16.min(body_area.width.saturating_sub(2));
        if body_area.height < h + 1 || w < 20 {
            return;
        }
        let rect = Rect {
            x: body_area.x + 1,
            y: body_area.y + body_area.height.saturating_sub(h + 1),
            width: w,
            height: h,
        };
        frame.render_widget(ClearWidget, rect);
        frame.render_widget(
            Paragraph::new(text)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(Color::Cyan)),
                )
                .wrap(Wrap { trim: false }),
            rect,
        );
    }

    fn draw_completion(&self, _frame: &mut Frame<'_>, _area: Rect) {}

    fn dialog_rect(&self, area: Rect) -> Rect {
        // OpenCode: width 88 (size "large") capped at term_width-2;
        // top gap = height/4 (not centered vertically).
        let w = 88u16.min(area.width.saturating_sub(2)).max(1);
        let x = area.x + area.width.saturating_sub(w) / 2;
        let y = area.y + area.height / 4;
        let h = area.height.saturating_sub(y + 1).max(1);
        Rect {
            x,
            y,
            width: w,
            height: h,
        }
    }

    fn dialog_items(&self) -> Vec<(String, String, bool)> {
        // (label, hint, current)
        match self.dialog {
            Dialog::Models => self.model_items(),
            Dialog::ConnectProvider => {
                let q = self.dialog_query.to_lowercase();
                let mut out: Vec<(String, String, bool)> = Vec::new();
                let ready: std::collections::HashSet<String> =
                    self.agent.providers.ready_ids().into_iter().collect();
                let mut last_group = String::new();
                for e in hadal_core::provider::catalog_data::CATALOG {
                    if !q.is_empty() && !e.id.to_lowercase().contains(&q) {
                        continue;
                    }
                    let g = provider_group(e.id);
                    if g != last_group {
                        out.push((format!("·· {g}"), String::new(), false));
                        last_group = g.to_string();
                    }
                    let has = ready.contains(e.id);
                    let models_n = self
                        .agent
                        .providers
                        .get(e.id)
                        .map(|p| p.models().len())
                        .filter(|n| *n > 0)
                        .unwrap_or(e.models.len());
                    let hint = if has {
                        "connected".into()
                    } else if models_n == 1 {
                        "1 model".to_string()
                    } else {
                        format!("{models_n} models")
                    };
                    out.push((e.id.to_string(), hint, has));
                }
                out
            }
            Dialog::Palette => {
                let q = self.dialog_query.to_lowercase();
                COMMANDS
                    .iter()
                    .filter(|(n, d)| {
                        q.is_empty() || n.contains(&q) || d.to_lowercase().contains(&q)
                    })
                    .map(|(n, d)| (n.to_string(), d.to_string(), false))
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    fn model_items(&self) -> Vec<(String, String, bool)> {
        // Full catalog (models.dev / commandcode / pi sets), grouped by
        // provider — not just credentialed providers — so the current model
        // is always findable. Picking one auto-connects its provider.
        let q = self.dialog_query.to_lowercase();
        let mut out: Vec<(String, String, bool)> = Vec::new();
        let registry = self.agent.providers.clone();
        let ready: std::collections::HashSet<String> = registry.ready_ids().into_iter().collect();
        for e in hadal_core::provider::catalog_data::CATALOG {
            let pid = e.id;
            let is_ready = ready.contains(pid);
            // models.dev first; fall back to curated preset models.
            let mut models: Vec<(String, u64)> = e
                .models
                .iter()
                .zip(e.context_windows.iter())
                .map(|(m, c)| (m.to_string(), *c))
                .collect();
            if models.is_empty() {
                let pc = hadal_core::provider::catalog::catalog_provider_config_for(pid);
                if let Some(pc) = pc {
                    models = pc.models.iter().map(|m| (m.clone(), 0)).collect();
                }
            }
            if registry.get(pid).is_some() {
                // Prefer live registry list (auth.json-added providers).
                if let Some(p) = registry.get(pid) {
                    let live: Vec<String> = p.models();
                    if !live.is_empty() {
                        models = live.into_iter().map(|m| (m, 0)).collect();
                    }
                }
            }
            let mut group_rows: Vec<(String, String, bool)> = Vec::new();
            for (mid, cw) in &models {
                if !q.is_empty()
                    && !mid.to_lowercase().contains(&q)
                    && !pid.to_lowercase().contains(&q)
                {
                    continue;
                }
                let cur = pid == self.session.provider && mid == &self.session.model;
                let hint = if *cw > 0 {
                    format!("{} ctx", fmt_tokens(*cw))
                } else if is_ready {
                    "connected".to_string()
                } else {
                    String::new()
                };
                group_rows.push((mid.clone(), hint, cur));
            }
            if group_rows.is_empty() {
                continue;
            }
            out.push((format!("·· {pid}"), String::new(), false));
            out.extend(group_rows);
        }
        // Drop empty group headers (header immediately followed by header/end).
        let mut cleaned: Vec<(String, String, bool)> = Vec::new();
        for it in out {
            if it.0.starts_with("··")
                && let Some(last) = cleaned.last()
                && last.0.starts_with("··")
            {
                cleaned.pop();
            }
            cleaned.push(it);
        }
        if matches!(cleaned.last().map(|l| l.0.starts_with("··")), Some(true)) {
            cleaned.pop();
        }
        cleaned
    }

    fn draw_dialog(&mut self, frame: &mut Frame<'_>, area: Rect) {
        // OpenCode backdrop: RGBA(0,0,0,150) — we approximate by blanking
        // outside cells to black (terminal alpha compositing equivalent).
        let rect = self.dialog_rect(area);
        let buf = frame.buffer_mut();
        for yy in area.y..area.y + area.height {
            for xx in area.x..area.x + area.width {
                let inside = xx >= rect.x
                    && xx < rect.x + rect.width
                    && yy >= rect.y
                    && yy < rect.y + rect.height;
                if !inside {
                    let cell = &mut buf[(xx, yy)];
                    cell.set_symbol(" ");
                    cell.set_style(Style::default().bg(Color::Black));
                }
            }
        }
        // Borderless panel on theme background (black), 1-cell top padding.
        let panel = Block::default().style(Style::default().bg(Color::Black).fg(Color::Gray));
        frame.render_widget(ClearWidget, rect);
        frame.render_widget(panel, rect);
        let inner = Rect {
            x: rect.x + 3,
            y: rect.y + 1,
            width: rect.width.saturating_sub(6),
            height: rect.height.saturating_sub(2),
        };
        if inner.width < 8 || inner.height < 3 {
            return;
        }
        match self.dialog {
            Dialog::ConnectKey => {
                let target = self.connect_target.clone().unwrap_or_default();
                let masked = "•".repeat(self.dialog_query.chars().count().min(48));
                let lines = vec![
                    Line::from(vec![
                        Span::styled(
                            format!("{target}  "),
                            Style::default()
                                .fg(Color::White)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::raw(masked),
                    ]),
                    Line::from(""),
                    Line::from(Span::styled(
                        "paste key · Enter save · Esc cancel",
                        Style::default().fg(Color::DarkGray),
                    )),
                ];
                frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
                return;
            }
            Dialog::Goal => {
                let lines = vec![
                    Line::from(vec![
                        Span::raw(self.dialog_query.clone()),
                        Span::styled("▌", Style::default().fg(Color::White)),
                    ]),
                    Line::from(""),
                    Line::from(Span::styled(
                        "session goal (system prompt) · Enter save · Esc cancel · empty clears",
                        Style::default().fg(Color::DarkGray),
                    )),
                ];
                frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
                return;
            }
            _ => {}
        }
        // Header: search input replaces title (new-designs), esc at right.
        let items = self.dialog_items();
        let title = match self.dialog {
            Dialog::Models => "Select model",
            Dialog::ConnectProvider => "Connect a provider",
            Dialog::Palette => "Commands",
            _ => "",
        };
        let _ = title;
        let limit = (area.height / 2).saturating_sub(6).max(1) as usize;
        let list_h = limit.min(inner.height.saturating_sub(4) as usize).max(1);
        if self.dialog_index >= items.len() && !items.is_empty() {
            self.dialog_index = items.len() - 1;
        }
        if self.dialog_index < self.dialog_scroll {
            self.dialog_scroll = self.dialog_index;
        }
        if self.dialog_index >= self.dialog_scroll + list_h {
            self.dialog_scroll = self.dialog_index + 1 - list_h;
        }
        let mut text = Text::default();
        // Search row: query + block cursor; placeholder muted when empty.
        if self.dialog_query.is_empty() {
            let ph = match self.dialog {
                Dialog::Models => "Search models",
                Dialog::ConnectProvider => "Search providers",
                Dialog::Palette => "Search commands",
                _ => "Search",
            };
            text.lines.push(Line::from(vec![
                Span::styled(ph.to_string(), Style::default().fg(Color::DarkGray)),
                Span::styled("▌", Style::default().fg(Color::White)),
            ]));
        } else {
            text.lines.push(Line::from(vec![
                Span::raw(self.dialog_query.clone()),
                Span::styled("▌", Style::default().fg(Color::White)),
            ]));
        }
        text.lines.push(Line::from(""));
        let mut flat_idx = 0usize;
        for (label, hint, cur) in items.iter().skip(self.dialog_scroll).take(list_h) {
            if label.starts_with("··") {
                text.lines.push(Line::from(Span::styled(
                    label[2..].trim_start().to_string(),
                    Style::default()
                        .fg(Color::DarkGray)
                        .add_modifier(Modifier::BOLD),
                )));
                continue;
            }
            let sel = flat_idx == self.dialog_index;
            let cur = *cur;
            // Legacy row: [● marker] title description...footer. Selected:
            // bold white on accent bg with leading bar (new-designs ┃).
            let (row_style, marker) = if sel {
                (
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::White)
                        .add_modifier(Modifier::BOLD),
                    "┃",
                )
            } else if cur {
                (
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                    "●",
                )
            } else {
                (Style::default().fg(Color::Gray), " ")
            };
            let mut spans = vec![
                Span::styled(format!("{marker} "), row_style),
                Span::styled(label.clone(), row_style),
            ];
            if !hint.is_empty() {
                let hs = if sel {
                    row_style
                } else {
                    Style::default().fg(Color::DarkGray)
                };
                spans.push(Span::styled(format!("  {hint}"), hs));
            }
            text.lines.push(Line::from(spans));
            flat_idx += 1;
        }
        if items.is_empty() {
            text.lines.push(Line::from(Span::styled(
                "No results found",
                Style::default().fg(Color::DarkGray),
            )));
        }
        // Raised footer band (new-designs): secondary left, primary right.
        while text.lines.len() < (inner.height as usize).saturating_sub(2) {
            text.lines.push(Line::from(""));
        }
        let (left_hint, right_hint) = match self.dialog {
            Dialog::Models => ("ctrl+a connect", "enter select"),
            Dialog::ConnectProvider => ("", "enter connect"),
            Dialog::Palette => ("", "enter run"),
            _ => ("", ""),
        };
        let mut foot_spans: Vec<Span> = Vec::new();
        if !left_hint.is_empty() {
            foot_spans.push(Span::styled(
                format!(" {left_hint} "),
                Style::default().fg(Color::Gray),
            ));
        }
        let foot_right = format!(" {right_hint} ");
        let inner_w = inner.width as usize;
        let used = foot_spans
            .iter()
            .map(|sp| sp.content.chars().count())
            .sum::<usize>();
        let pad = inner_w.saturating_sub(used + foot_right.chars().count());
        foot_spans.push(Span::raw(" ".repeat(pad)));
        foot_spans.push(Span::styled(foot_right, Style::default().fg(Color::White)));
        text.lines.push(Line::from(""));
        text.lines.push(Line::from(foot_spans));
        frame.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }), inner);
    }

    fn draw_editor(&self, frame: &mut Frame<'_>, area: Rect) {
        let border = if self.pending_approval.is_some() || self.busy {
            Color::Yellow
        } else {
            Color::Cyan
        };
        let prompt = "› ";
        let mut spans: Vec<Span> = Vec::new();
        let mut first = true;
        for part in self.input.split('\n') {
            if !first {
                spans.push(Span::raw("\n"));
            }
            first = false;
            if spans.len() <= 1 {
                spans.push(Span::styled(
                    prompt.to_string(),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ));
            } else {
                spans.push(Span::styled(
                    "  ".to_string(),
                    Style::default().fg(Color::DarkGray),
                ));
            }
            spans.push(Span::raw(part.to_string()));
        }
        if self.input.is_empty() {
            spans = vec![
                Span::styled(
                    prompt.to_string(),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    " Message Hadal…  (/help for commands)",
                    Style::default().fg(Color::DarkGray),
                ),
            ];
        }
        let p = Paragraph::new(Line::from(spans))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(border)),
            )
            .wrap(Wrap { trim: false });
        frame.render_widget(p, area);
        if self.focus == Focus::Chat && self.pending_approval.is_none() && area.width > 4 {
            let before: String = self.input.chars().take(self.cursor).collect();
            let w = (area.width as usize).saturating_sub(4).max(8);
            let mut row = 0u16;
            let mut col = prompt.chars().count();
            for ch in before.chars() {
                if ch == '\n' {
                    row += 1;
                    col = 2;
                } else {
                    col += 1;
                    if col >= w + 2 {
                        row += 1;
                        col = 2;
                    }
                }
            }
            let x = area.x + 1 + (col as u16).min(area.width.saturating_sub(3));
            let y = (area.y + 1 + row).min(area.y + area.height.saturating_sub(2));
            frame.set_cursor_position((x, y));
        }
    }

    fn draw_status(&self, frame: &mut Frame<'_>, row1: Rect, row2: Rect) {
        let cwd = display_path(&self.agent.ctx.workspace);
        let mut left_spans: Vec<Span> =
            vec![Span::styled(cwd, Style::default().fg(Color::DarkGray))];
        if let Some(b) = &self.git_branch {
            left_spans.push(Span::styled(
                format!("  ⎇ {b}"),
                Style::default().fg(Color::DarkGray),
            ));
        }
        if !self.session.system_extra.trim().is_empty() {
            left_spans.push(Span::styled(
                format!("  goal: {}", truncate(self.session.system_extra.trim(), 40)),
                Style::default().fg(Color::Yellow),
            ));
        }
        if let Some(version) = &self.update_available {
            left_spans.push(Span::styled(
                format!("  ↑ {version} · /update"),
                Style::default().fg(Color::Yellow),
            ));
        }
        let chunks = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(24), Constraint::Length(64)])
            .split(row1);
        frame.render_widget(Paragraph::new(Line::from(left_spans)), chunks[0]);
        let (glyph, gstyle) = self.ring_glyph();
        let ring_pct = self.ctx_pct();
        let ring_style = if self.hover_ring {
            gstyle.add_modifier(Modifier::BOLD)
        } else {
            gstyle
        };
        let stats = self.stats_line();
        let ring_text = format!(" {ring_pct:.0}% ");
        let ring_w = (glyph.chars().count() + ring_text.chars().count()) as u16;
        let rc = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(10), Constraint::Length(ring_w)])
            .split(chunks[1]);
        let stats_w = rc[0].width as usize;
        let stats_fit = if stats.chars().count() > stats_w {
            truncate(&stats, stats_w.saturating_sub(1))
        } else {
            stats.clone()
        };
        frame.render_widget(
            Paragraph::new(Span::styled(
                stats_fit,
                Style::default().fg(Color::DarkGray),
            ))
            .alignment(Alignment::Right),
            rc[0],
        );
        *self.ring_rect.borrow_mut() = Some(Rect {
            x: rc[1].x,
            y: rc[1].y,
            width: ring_w,
            height: 1,
        });
        let ring_line = Line::from(vec![
            Span::styled(glyph, ring_style),
            Span::styled(
                ring_text,
                if self.hover_ring {
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::DarkGray)
                },
            ),
        ]);
        frame.render_widget(Paragraph::new(ring_line), rc[1]);
        let cur = self.mode();
        let btn = format!(" {} ▾ ", cur.label());
        let btn_w = btn.chars().count() as u16;
        let chunks2 = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(20), Constraint::Length(btn_w + 2)])
            .split(row2);
        let model_line = Line::from(vec![
            Span::styled("  ", Style::default()),
            Span::raw(format!(
                "{} · {}",
                self.session.provider, self.session.model
            )),
            Span::styled(
                format!(
                    "   {} · {}",
                    display_path(&hadal_core::config::hadal_home()),
                    short_id(&self.session.id)
                ),
                Style::default().fg(Color::DarkGray),
            ),
        ]);
        frame.render_widget(Paragraph::new(model_line), chunks2[0]);
        *self.approval_rect.borrow_mut() = Some(Rect {
            x: chunks2[1].x + 1,
            y: chunks2[1].y,
            width: btn_w,
            height: 1,
        });
        let btn_style = if self.approval_open {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        };
        // Draw on row2's own baseline (never a separate dropped row).
        frame
            .buffer_mut()
            .set_string(chunks2[1].x + 1, chunks2[1].y, btn.as_str(), btn_style);
    }

    fn draw_ctx_tooltip(&self, frame: &mut Frame<'_>, area: Rect) {
        let ring = *self.ring_rect.borrow();
        let Some(ring) = ring else { return };
        let txt = self.ctx_detail();
        let w = (txt.chars().count() as u16 + 2).min(area.width.saturating_sub(2));
        let h = 3u16;
        if area.height < h + 2 || w < 10 {
            return;
        }
        let mut x = ring.x + ring.width.saturating_sub(w);
        if x + w > area.x + area.width {
            x = (area.x + area.width).saturating_sub(w + 1);
        }
        let y = area.y + area.height.saturating_sub(2 + h);
        let rect = Rect {
            x,
            y,
            width: w,
            height: h,
        };
        frame.render_widget(ClearWidget, rect);
        frame.render_widget(
            Paragraph::new(Span::styled(txt, Style::default().fg(Color::White)))
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(Color::Cyan)),
                )
                .wrap(Wrap { trim: false })
                .alignment(Alignment::Center),
            rect,
        );
    }

    fn approval_menu_rect(&self, area: Rect) -> Option<Rect> {
        let btn = (*self.approval_rect.borrow())?;
        let modes = [
            ApprovalChoice::Smart,
            ApprovalChoice::Full,
            ApprovalChoice::Ask,
        ];
        let w = modes
            .iter()
            .map(|m| m.label().chars().count() + 7)
            .max()
            .unwrap_or(18) as u16;
        let h = 6u16;
        if area.height < h + 2 {
            return None;
        }
        let mut x = btn.x + btn.width.saturating_sub(w);
        if x + w > area.x + area.width {
            x = (area.x + area.width).saturating_sub(w + 1);
        }
        let y = area.y + area.height.saturating_sub(2 + h);
        Some(Rect {
            x,
            y,
            width: w,
            height: h,
        })
    }

    fn draw_approval_menu(&self, frame: &mut Frame<'_>, area: Rect) {
        let Some(rect) = self.approval_menu_rect(area) else {
            return;
        };
        let cur = self.mode();
        let modes = [
            ApprovalChoice::Smart,
            ApprovalChoice::Full,
            ApprovalChoice::Ask,
        ];
        let mut text = Text::default();
        for (i, m) in modes.iter().enumerate() {
            let selected = i == self.approval_highlight;
            let is_cur = *m == cur;
            let mark = if selected { "▸" } else { " " };
            let check = if is_cur { "✓" } else { " " };
            let style = if selected {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else if is_cur {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Gray)
            };
            text.lines.push(Line::from(Span::styled(
                format!("{mark} {check} {} ", m.label()),
                style,
            )));
        }
        let _ = cur;
        text.lines.push(Line::from(Span::styled(
            " ↑↓ Enter · click · Esc ",
            Style::default().fg(Color::DarkGray),
        )));
        frame.render_widget(ClearWidget, rect);
        frame.render_widget(
            Paragraph::new(text)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" approval ")
                        .border_style(Style::default().fg(Color::Cyan)),
                )
                .wrap(Wrap { trim: false }),
            rect,
        );
    }

    fn draw_approval(&self, frame: &mut Frame<'_>, area: Rect, item: &ApprovalItem) {
        let w = (area.width.saturating_sub(8)).min(92);
        let h = 9u16;
        let x = area.x + area.width.saturating_sub(w) / 2;
        let y = area.y + area.height.saturating_sub(h) / 2;
        let rect = Rect {
            x,
            y,
            width: w,
            height: h,
        };
        frame.render_widget(ClearWidget, rect);
        let risk = if hadal_core::agent::smart_is_high_risk(&item.req.name, &item.req.arguments) {
            "high risk"
        } else {
            "tool call"
        };
        let mut text = Text::default();
        text.lines.push(Line::from(vec![
            Span::styled(
                "Approve? ",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(risk.to_string(), Style::default().fg(Color::DarkGray)),
        ]));
        text.lines.push(Line::from(""));
        text.lines.push(Line::from(format!(
            "{} {}",
            item.req.name,
            truncate(&item.req.arguments.to_string(), 220)
        )));
        text.lines.push(Line::from(Span::styled(
            item.req.reason.clone(),
            Style::default().fg(Color::DarkGray),
        )));
        text.lines.push(Line::from(""));
        text.lines.push(Line::from(vec![
            Span::styled(
                "[y] Allow",
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("    "),
            Span::styled(
                "[n] Deny",
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "    · Enter allow · Esc deny",
                Style::default().fg(Color::DarkGray),
            ),
        ]));
        frame.render_widget(
            Paragraph::new(text)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(Color::Yellow)),
                )
                .wrap(Wrap { trim: false }),
            rect,
        );
    }

    async fn handle_command(&mut self, text: &str) {
        let mut parts = text.splitn(2, char::is_whitespace);
        let cmd = parts.next().unwrap_or("").to_lowercase();
        let arg = parts.next().unwrap_or("").trim();
        match cmd.as_str() {
            "/quit" | "/exit" => self.run_action("/quit").await,
            "/clear" => self.run_action("/clear").await,
            "/status" => self.run_action("/status").await,
            "/new" => self.run_action("/new").await,
            "/sessions" => self.run_action("/sessions").await,
            "/thinking" => self.run_action("/thinking").await,
            "/compact" => self.run_action("/compact").await,
            "/connect" => self.run_action("/connect").await,
            "/help" => self.run_action("/help").await,
            "/update" => {
                if arg.is_empty() {
                    self.run_action("/update").await;
                } else if arg.eq_ignore_ascii_case("check") {
                    self.start_update(true);
                } else {
                    self.push("error", "usage: /update [check]");
                }
            }
            "/approval" => {
                if arg.is_empty() {
                    self.run_action("/approval").await;
                } else if let Some(m) = ApprovalChoice::parse(arg) {
                    self.set_mode(m);
                } else {
                    self.push(
                        "error",
                        format!("unknown approval mode '{arg}' — try smart, full, ask"),
                    );
                }
            }
            "/goal" => {
                if arg.is_empty() {
                    self.run_action("/goal").await;
                } else if arg.eq_ignore_ascii_case("clear") {
                    let _ = self
                        .agent
                        .store
                        .set_session_system(self.session.id, "")
                        .await;
                    self.session.system_extra.clear();
                    self.push("cmd", "goal cleared");
                } else {
                    let _ = self
                        .agent
                        .store
                        .set_session_system(self.session.id, arg)
                        .await;
                    self.session.system_extra = arg.to_string();
                    self.push("cmd", format!("goal set: {}", truncate(arg, 120)));
                }
            }
            "/models" | "/model" => {
                if arg.is_empty() {
                    self.run_action("/models").await;
                } else {
                    self.switch_model_arg(arg).await;
                }
            }
            "/providers" | "/provider" => {
                if arg.is_empty() {
                    self.run_action("/providers").await;
                } else {
                    self.switch_provider_arg(arg).await;
                }
            }
            other => {
                self.push("error", format!("unknown command '{other}' — /help"));
            }
        }
    }

    async fn switch_model_arg(&mut self, arg: &str) {
        let providers = self.agent.providers.clone();
        let (provider, model) = if let Some((p, m)) = arg.split_once('/') {
            (p.to_string(), m.to_string())
        } else {
            let in_cur = providers
                .get(&self.session.provider)
                .map(|p| p.models().iter().any(|m| m == arg))
                .unwrap_or(false);
            if in_cur {
                (self.session.provider.clone(), arg.to_string())
            } else {
                match providers.all_models().iter().find(|mi| mi.id == arg) {
                    Some(mi) => (mi.provider.clone(), mi.id.clone()),
                    None => {
                        self.push(
                            "error",
                            format!("model '{arg}' not found — /models opens the picker"),
                        );
                        return;
                    }
                }
            }
        };
        self.switch_route(&provider, &model).await;
    }

    async fn switch_provider_arg(&mut self, arg: &str) {
        let providers = self.agent.providers.clone();
        let ids = providers.ids();
        let provider = if let Ok(n) = arg.parse::<usize>() {
            if n >= 1 && n <= ids.len() {
                ids[n - 1].clone()
            } else {
                self.push(
                    "error",
                    format!("provider #{n} out of range (1..={})", ids.len()),
                );
                return;
            }
        } else {
            arg.to_string()
        };
        let model = match providers.get(&provider) {
            Some(p) => p.default_model(),
            None => {
                self.push(
                    "error",
                    format!("unknown provider '{provider}' — /connect to add it"),
                );
                return;
            }
        };
        self.switch_route(&provider, &model).await;
    }
}

#[allow(dead_code)]
pub async fn run_tui(
    agent: std::sync::Arc<Agent>,
    bus: broadcast::Sender<AgentEvent>,
    session_id: Option<Uuid>,
    yes: bool,
) -> Result<()> {
    let _ = yes;
    let (approval_tx, approval_rx) = mpsc::channel::<ApprovalItem>(16);
    let (_approver, mode_handle) = approver_with_mode(approval_tx);
    run_tui_with_rx(agent, bus, session_id, approval_rx, mode_handle).await
}

pub async fn run_tui_with_rx(
    agent: std::sync::Arc<Agent>,
    bus: broadcast::Sender<AgentEvent>,
    session_id: Option<Uuid>,
    approval_rx: mpsc::Receiver<ApprovalItem>,
    mode_handle: ModeHandle,
) -> Result<()> {
    let session = match session_id {
        Some(id) => agent
            .store
            .get_session(id)
            .await?
            .context("session not found")?,
        None => agent.create_session("New chat").await?,
    };
    let sessions = agent.store.list_sessions(50).await.unwrap_or_default();
    let mut app = App::new(
        agent.clone(),
        bus.clone(),
        session,
        sessions,
        approval_rx,
        mode_handle,
    );
    app.refresh_git();
    app.load_transcript(&app.session.clone()).await?;

    if update_checks_enabled() {
        let tx = app.update_tx.clone();
        tokio::spawn(async move {
            if let Ok(crate::update::CheckOutcome::Available(release)) =
                crate::update::check_latest().await
            {
                let _ = tx.send(UpdateEvent::Notice(release.version));
            }
        });
    }

    let mut stdout = io::stdout();
    terminal::enable_raw_mode()?;
    execute!(stdout, EnterAlternateScreen, Hide, EnableMouseCapture)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    let result = run_loop(&mut terminal, &mut app, agent.clone()).await;
    terminal::disable_raw_mode().ok();
    execute!(
        terminal.backend_mut(),
        Show,
        LeaveAlternateScreen,
        DisableMouseCapture
    )
    .ok();
    let _ = terminal.clear();
    result
}

async fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
    agent: std::sync::Arc<Agent>,
) -> Result<()> {
    let mut turn_handle: Option<tokio::task::JoinHandle<hadal_core::Result<Uuid>>> = None;
    let mut event_rx = app.bus.subscribe();
    loop {
        if app.quit {
            break;
        }
        while let Ok(ev) = app.update_rx.try_recv() {
            app.handle_update_event(ev);
        }
        if app.pending_reload {
            app.pending_reload = false;
            let sess = app.session.clone();
            app.load_transcript(&sess).await.ok();
        }
        if app.pending_approval.is_none()
            && let Some(action) = app.pending_action.take()
        {
            if let Some(rest) = action.strip_prefix("__switch:") {
                if let Some((provider, model)) = rest.split_once('/') {
                    app.switch_route(provider, model).await;
                }
            } else {
                app.run_action(&action).await;
            }
        }
        while let Ok(item) = app.approval_rx.try_recv() {
            if app.pending_approval.is_none() {
                app.pending_approval = Some(item);
            }
        }
        loop {
            match event_rx.try_recv() {
                Ok(AgentEvent::Delta { text, .. }) => {
                    if !app.thinking_buf.trim().is_empty() {
                        if !matches!(app.lines.back().map(|l| l.kind), Some("thinking")) {
                            app.push("thinking", app.thinking_buf.clone());
                        }
                        app.thinking_buf.clear();
                    }
                    if app.turn_started.is_none() {
                        app.turn_started = Some(Instant::now());
                    }
                    app.busy = true;
                    app.status = "streaming".into();
                    app.stream_chars += text.len() as u64;
                    app.stream_buf.push_str(&text);
                    let buf = app.stream_buf.clone();
                    if matches!(app.lines.back().map(|l| l.kind), Some("assistant-stream")) {
                        if let Some(last) = app.lines.back_mut() {
                            last.text = buf;
                        }
                    } else {
                        app.push("assistant-stream", buf);
                    }
                }
                Ok(AgentEvent::Reasoning { text, .. }) => {
                    if app.turn_started.is_none() {
                        app.turn_started = Some(Instant::now());
                    }
                    app.busy = true;
                    app.status = "thinking".into();
                    app.stream_chars += text.len() as u64;
                    app.thinking_buf.push_str(&text);
                    let buf = app.thinking_buf.clone();
                    if matches!(app.lines.back().map(|l| l.kind), Some("thinking")) {
                        if let Some(last) = app.lines.back_mut() {
                            last.text = buf;
                            last.expanded = app.show_thinking;
                        }
                    } else if app.show_thinking {
                        let mut tl = TurnLine::new("thinking", buf);
                        tl.expanded = true;
                        app.lines.push_back(tl);
                    } else {
                        app.push("thinking", buf);
                    }
                }
                Ok(AgentEvent::ToolCall {
                    name, arguments, ..
                }) => {
                    if !app.thinking_buf.trim().is_empty()
                        && !matches!(app.lines.back().map(|l| l.kind), Some("thinking"))
                    {
                        app.push("thinking", app.thinking_buf.clone());
                    }
                    app.thinking_buf.clear();
                    app.push(
                        "tool",
                        format!("{} {}", name, truncate(&arguments.to_string(), 360)),
                    );
                    app.status = "tool".into();
                }
                Ok(AgentEvent::ToolResult {
                    name,
                    output,
                    is_error,
                    duration_ms,
                    ..
                }) => {
                    app.push(
                        if is_error { "error" } else { "tool-result" },
                        format!("{name} ({duration_ms}ms): {}", truncate(output.trim(), 600)),
                    );
                }
                Ok(AgentEvent::Usage { usage, .. }) => {
                    app.total_in += usage.input_tokens;
                    app.total_out += usage.output_tokens;
                    app.total_cached += usage.cached_tokens;
                    if usage.input_tokens > 0 {
                        app.last_cache_pct =
                            Some(usage.cached_tokens as f64 / usage.input_tokens as f64 * 100.0);
                    }
                }
                Ok(AgentEvent::TurnFinished {
                    duration_ms,
                    steps,
                    usage,
                    ..
                }) => {
                    if !app.thinking_buf.trim().is_empty()
                        && !matches!(app.lines.back().map(|l| l.kind), Some("thinking"))
                    {
                        app.push("thinking", app.thinking_buf.clone());
                    }
                    app.thinking_buf.clear();
                    if !app.stream_buf.trim().is_empty() {
                        if matches!(app.lines.back().map(|l| l.kind), Some("assistant-stream")) {
                            if let Some(last) = app.lines.back_mut() {
                                last.kind = "assistant";
                            }
                        } else {
                            app.push("assistant", app.stream_buf.clone());
                        }
                    } else {
                        let sess = app.session.clone();
                        if let Ok(msgs) = agent.store.list_messages(sess.id).await {
                            for m in msgs.iter().rev().take(4) {
                                if m.role == Role::Assistant && !m.content.trim().is_empty() {
                                    app.push("assistant", m.content.clone());
                                    break;
                                }
                            }
                        }
                    }
                    app.stream_buf.clear();
                    app.busy = false;
                    app.status = "ready".into();
                    if duration_ms > 0 {
                        app.last_tps = usage.output_tokens as f64 / (duration_ms as f64 / 1000.0);
                    }
                    app.turn_started = None;
                    app.push(
                        "system",
                        format!(
                            "done · {duration_ms}ms · {steps} steps · {} in / {} out · {:.0} tok/s",
                            usage.input_tokens, usage.output_tokens, app.last_tps
                        ),
                    );
                    app.refresh_git();
                }
                Ok(AgentEvent::Error { message, .. }) => {
                    app.busy = false;
                    app.status = "error".into();
                    app.turn_started = None;
                    app.push("error", message);
                }
                Ok(AgentEvent::Title { title, .. }) => {
                    app.session.title = title;
                }
                Ok(_) => {}
                Err(broadcast::error::TryRecvError::Empty) => break,
                Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(broadcast::error::TryRecvError::Closed) => break,
            }
        }

        terminal.draw(|f| app.draw(f))?;

        if event::poll(Duration::from_millis(50))? {
            let ev = event::read()?;
            match ev {
                Event::Mouse(me) => {
                    let col = me.column;
                    let row = me.row;
                    let ring = *app.ring_rect.borrow();
                    let btn = *app.approval_rect.borrow();
                    let inside = |r: Rect| {
                        col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height
                    };
                    app.hover_ring = ring.map(inside).unwrap_or(false);
                    let area_now = terminal
                        .size()
                        .map(|sz| Rect {
                            x: 0,
                            y: 0,
                            width: sz.width,
                            height: sz.height,
                        })
                        .unwrap_or_default();
                    match me.kind {
                        MouseEventKind::Moved => {
                            if app.approval_open
                                && let Some(mr) = app.approval_menu_rect(area_now)
                            {
                                for (i, off) in [1u16, 2, 3].iter().enumerate() {
                                    if row == mr.y + off && col >= mr.x && col < mr.x + mr.width {
                                        app.approval_highlight = i;
                                    }
                                }
                            }
                        }
                        MouseEventKind::Down(MouseButton::Left) => {
                            // Dialog rows first (when open): click to select,
                            // double-click effect = pick immediately.
                            if app.dialog != Dialog::None
                                && app.dialog != Dialog::ConnectKey
                                && app.dialog != Dialog::Goal
                            {
                                let rect = app.dialog_rect(area_now);
                                if col >= rect.x
                                    && col < rect.x + rect.width
                                    && row >= rect.y + 3
                                    && row < rect.y + rect.height.saturating_sub(2)
                                {
                                    let idx = app.dialog_scroll + (row - rect.y - 3) as usize;
                                    if idx < app.dialog_items().len() {
                                        app.dialog_index = idx;
                                        if app.dialog == Dialog::Palette {
                                            let items = app.dialog_items();
                                            if let Some((label, _, _)) = items.get(idx) {
                                                app.pending_action = Some(label.clone());
                                            }
                                            app.close_dialog();
                                        } else {
                                            // single click picks (OpenCode-style)
                                            let _pick = idx;
                                            app.pending_action = None;
                                            // run pick now via a marker action
                                            app.dialog_index = idx;
                                            // fallthrough to keyboard-less pick:
                                            // reuse apply by setting pending flag through action name
                                            let items = app.dialog_items();
                                            let pick = next_selectable(&items, idx).unwrap_or(idx);
                                            app.dialog_index = pick;
                                            if let Some((label, _, _)) = items.get(pick) {
                                                let label = label.clone();
                                                if app.dialog == Dialog::Models {
                                                    if let Some((provider, model)) =
                                                        label.split_once('/')
                                                    {
                                                        let p2 = provider.to_string();
                                                        let m2 = model.to_string();
                                                        app.close_dialog();
                                                        // switch via pending reload trick: use run_action route through switch inline is async - schedule with a named pending op encoded in pending_action is not enough; do it with a blocking spawn marker below.
                                                        // Simplest: store intent and let loop top handle via pending_action values "__switch:<p>/<m>" / "__connect:<id>"
                                                        app.pending_action =
                                                            Some(format!("__switch:{p2}/{m2}"));
                                                    }
                                                } else if app.dialog == Dialog::ConnectProvider {
                                                    app.connect_target = Some(label);
                                                    app.dialog = Dialog::ConnectKey;
                                                    app.dialog_query.clear();
                                                }
                                            }
                                        }
                                    }
                                    continue;
                                }
                            }
                            // Slash menu rows
                            {
                                let matches = app.slash_matches();
                                if !matches.is_empty() {
                                    let shown = matches.len().min(8);
                                    let h = (shown as u16 + 2).min(10);
                                    let w = 58u16.min(area_now.width.saturating_sub(2));
                                    let body_y = 1u16;
                                    let body_h = area_now.height.saturating_sub(8);
                                    let rect = Rect {
                                        x: 2,
                                        y: body_y + body_h.saturating_sub(h + 1),
                                        width: w,
                                        height: h,
                                    };
                                    let _ = rect;
                                    // compute from stored geometry approximation: menu is anchored bottom-left of body; body starts at row 1.
                                    let my = 1 + body_h.saturating_sub(h + 1);
                                    if col >= 2
                                        && col < 2 + w
                                        && row > my
                                        && row < my + 1 + shown as u16
                                    {
                                        let i = (row - my - 1) as usize;
                                        if let Some(pick) = matches.get(i).copied() {
                                            app.input.clear();
                                            app.cursor = 0;
                                            app.slash_index = 0;
                                            app.pending_action = Some(pick.to_string());
                                        }
                                        continue;
                                    }
                                }
                            }
                            // Collapsible blocks (thinking / tool-result): click header toggles.
                            {
                                let rows_snapshot = app.block_rows.borrow().clone();
                                let body_top = 1u16;
                                for (trow, li) in rows_snapshot {
                                    let screen_row = body_top + trow.saturating_sub(app.scroll);
                                    if row == screen_row && col < area_now.width.saturating_sub(34)
                                    {
                                        if let Some(line) = app.lines.get_mut(li)
                                            && line.collapsible()
                                        {
                                            line.expanded = !line.expanded;
                                        }
                                        break;
                                    }
                                }
                            }
                            if app.approval_open {
                                let mut picked: Option<ApprovalChoice> = None;
                                if let Some(mr) = app.approval_menu_rect(area_now) {
                                    let modes = [
                                        ApprovalChoice::Smart,
                                        ApprovalChoice::Full,
                                        ApprovalChoice::Ask,
                                    ];
                                    for (i, off) in [1u16, 2, 3].iter().enumerate() {
                                        if row == mr.y + off && col >= mr.x && col < mr.x + mr.width
                                        {
                                            picked = Some(modes[i]);
                                        }
                                    }
                                }
                                if let Some(m) = picked {
                                    app.set_mode(m);
                                }
                                app.approval_open = false;
                            } else if btn.map(inside).unwrap_or(false) {
                                app.approval_open = true;
                                app.approval_highlight = match app.mode() {
                                    ApprovalChoice::Smart => 0,
                                    ApprovalChoice::Full => 1,
                                    ApprovalChoice::Ask => 2,
                                };
                            }
                        }
                        _ => {}
                    }
                }
                Event::Key(key) => {
                    if key.kind == KeyEventKind::Release {
                        continue;
                    }
                    // Dialogs (models/connect/palette/goal) own the keyboard.
                    if app.dialog != Dialog::None && app.pending_approval.is_none() {
                        let ctrl_c = key.modifiers.contains(KeyModifiers::CONTROL)
                            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'));
                        if ctrl_c {
                            app.close_dialog();
                            continue;
                        }
                        match app.dialog {
                            Dialog::Models | Dialog::ConnectProvider | Dialog::Palette => match key
                                .code
                            {
                                KeyCode::Esc => app.close_dialog(),
                                KeyCode::Up => {
                                    let items = app.dialog_items();
                                    if let Some(i) = items
                                        .iter()
                                        .enumerate()
                                        .take(app.dialog_index)
                                        .rev()
                                        .find(|(_, (l, _, _))| !l.starts_with("··"))
                                        .map(|(i, _)| i)
                                    {
                                        app.dialog_index = i;
                                    }
                                }
                                KeyCode::Down => {
                                    if let Some(i) =
                                        next_selectable(&app.dialog_items(), app.dialog_index + 1)
                                    {
                                        app.dialog_index = i;
                                    }
                                }
                                KeyCode::PageUp => {
                                    app.dialog_index = app.dialog_index.saturating_sub(10);
                                }
                                KeyCode::PageDown => {
                                    let n = app.dialog_items().len();
                                    if n > 0 {
                                        app.dialog_index = (app.dialog_index + 10).min(n - 1);
                                    }
                                }
                                KeyCode::Enter => {
                                    if app.dialog == Dialog::Palette {
                                        let items = app.dialog_items();
                                        if let Some((label, _, _)) = items.get(app.dialog_index) {
                                            app.pending_action = Some(label.clone());
                                        }
                                        app.close_dialog();
                                    } else {
                                        app.apply_dialog_pick().await;
                                    }
                                }
                                KeyCode::Backspace => {
                                    app.dialog_query.pop();
                                    app.dialog_index = app.first_dialog_selectable();
                                    app.dialog_scroll = 0;
                                }
                                KeyCode::Char(ch)
                                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                                {
                                    app.dialog_query.push(ch);
                                    app.dialog_index = app.first_dialog_selectable();
                                    app.dialog_scroll = 0;
                                }
                                _ => {}
                            },
                            Dialog::ConnectKey => match key.code {
                                KeyCode::Esc => {
                                    app.dialog = Dialog::ConnectProvider;
                                    app.dialog_query.clear();
                                }
                                KeyCode::Enter => {
                                    let key_text = app.dialog_query.trim().to_string();
                                    let target = app.connect_target.clone().unwrap_or_default();
                                    if target.is_empty() || target.starts_with("··") {
                                        app.push("error", "pick a provider row first");
                                        app.dialog = Dialog::ConnectProvider;
                                        app.dialog_query.clear();
                                    } else if key_text.is_empty() {
                                        app.push("error", "empty key — Esc to cancel");
                                    } else {
                                        match store_auth_key(&target, &key_text) {
                                            Ok(()) => {
                                                match agent.reload_provider(&target) {
                                                    Ok(()) => app.push(
                                                        "cmd",
                                                        format!("connected {target} — pick a model with /models"),
                                                    ),
                                                    Err(e) => app.push(
                                                        "error",
                                                        format!("saved key but provider failed to load: {e}"),
                                                    ),
                                                }
                                            }
                                            Err(e) => app.push("error", format!("could not save key: {e}")),
                                        }
                                        app.close_dialog();
                                    }
                                }
                                KeyCode::Backspace => {
                                    app.dialog_query.pop();
                                }
                                KeyCode::Char(ch)
                                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                                {
                                    app.dialog_query.push(ch);
                                }
                                _ => {}
                            },
                            Dialog::Goal => match key.code {
                                KeyCode::Esc => app.close_dialog(),
                                KeyCode::Enter => {
                                    let goal = app.dialog_query.trim().to_string();
                                    let _ =
                                        agent.store.set_session_system(app.session.id, &goal).await;
                                    app.session.system_extra = goal.clone();
                                    app.close_dialog();
                                    if goal.is_empty() {
                                        app.push("cmd", "goal cleared");
                                    } else {
                                        app.push(
                                            "cmd",
                                            format!("goal set: {}", truncate(&goal, 120)),
                                        );
                                    }
                                }
                                KeyCode::Backspace => {
                                    app.dialog_query.pop();
                                }
                                KeyCode::Char(ch)
                                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                                {
                                    app.dialog_query.push(ch);
                                }
                                _ => {}
                            },
                            Dialog::None => {}
                        }
                        continue;
                    }
                    if app.approval_open && app.pending_approval.is_none() {
                        let modes = [
                            ApprovalChoice::Smart,
                            ApprovalChoice::Full,
                            ApprovalChoice::Ask,
                        ];
                        match key.code {
                            KeyCode::Up => {
                                app.approval_highlight = app.approval_highlight.saturating_sub(1);
                                continue;
                            }
                            KeyCode::Down => {
                                app.approval_highlight = (app.approval_highlight + 1).min(2);
                                continue;
                            }
                            KeyCode::Enter => {
                                let m = modes[app.approval_highlight];
                                app.set_mode(m);
                                app.approval_open = false;
                                continue;
                            }
                            KeyCode::Esc => {
                                app.approval_open = false;
                                continue;
                            }
                            _ => {}
                        }
                    }
                    if let Some(item) = app.pending_approval.take() {
                        let decision = match key.code {
                            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                                ApprovalDecision::Allow
                            }
                            _ => ApprovalDecision::Deny,
                        };
                        let _ = item.reply.send(decision);
                        continue;
                    }
                    if key.modifiers.contains(KeyModifiers::CONTROL)
                        && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
                    {
                        if app.busy {
                            let _ = agent.cancel_session(app.session.id);
                            app.busy = false;
                            app.turn_started = None;
                            app.status = "stopping".into();
                            continue;
                        }
                        app.quit = true;
                        break;
                    }
                    if key.modifiers.contains(KeyModifiers::CONTROL)
                        && matches!(key.code, KeyCode::Char('p') | KeyCode::Char('P'))
                    {
                        app.open_dialog(Dialog::Palette, "");
                        continue;
                    }
                    if key.modifiers.contains(KeyModifiers::CONTROL)
                        && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T'))
                    {
                        // OpenCode cycles reasoning variants with Ctrl+T; ours
                        // toggles thinking visibility (display only).
                        app.run_action("/thinking").await;
                        continue;
                    }
                    match app.focus {
                        Focus::Chat => match key.code {
                            KeyCode::F(2) => {
                                app.approval_open = !app.approval_open;
                                app.approval_highlight = match app.mode() {
                                    ApprovalChoice::Smart => 0,
                                    ApprovalChoice::Full => 1,
                                    ApprovalChoice::Ask => 2,
                                };
                            }
                            KeyCode::Tab => {
                                let m = app.slash_matches();
                                if !m.is_empty() && app.input.starts_with('/') {
                                    let pick = m.get(app.slash_index).copied().unwrap_or(m[0]);
                                    app.input = pick.to_string();
                                    app.cursor = app.input.chars().count();
                                    app.slash_index = 0;
                                } else {
                                    app.focus = Focus::Sessions;
                                }
                            }
                            KeyCode::BackTab => {
                                app.focus = Focus::Sessions;
                            }
                            KeyCode::Enter => {
                                if key.modifiers.contains(KeyModifiers::SHIFT) {
                                    insert_char(app, '\n');
                                    continue;
                                }
                                let matches = app.slash_matches();
                                if !matches.is_empty() {
                                    let pick =
                                        matches.get(app.slash_index).copied().unwrap_or(matches[0]);
                                    app.input.clear();
                                    app.cursor = 0;
                                    app.slash_index = 0;
                                    app.run_action(pick).await;
                                    continue;
                                }
                                let text = app.input.trim().to_string();
                                if text.is_empty() {
                                    continue;
                                }
                                app.input.clear();
                                app.cursor = 0;
                                if text.starts_with('/') {
                                    app.handle_command(&text).await;
                                    continue;
                                }
                                app.push("user", text.clone());
                                app.stream_buf.clear();
                                app.stream_chars = 0;
                                app.busy = true;
                                app.status = "working".into();
                                app.turn_started = Some(Instant::now());
                                let agent2 = agent.clone();
                                let bus2 = app.bus.clone();
                                let sid = app.session.id;
                                turn_handle = Some(tokio::spawn(async move {
                                    agent2.run_turn(sid, text, bus2).await
                                }));
                            }
                            KeyCode::Esc => {
                                if app.busy {
                                    let _ = agent.cancel_session(app.session.id);
                                    app.busy = false;
                                    app.turn_started = None;
                                    app.status = "stopping".into();
                                }
                            }
                            KeyCode::Backspace => {
                                if app.cursor > 0 {
                                    let byte = prev_char_byte(&app.input, app.cursor);
                                    app.input.remove(byte);
                                    app.cursor -= 1;
                                    app.slash_index = 0;
                                }
                            }
                            KeyCode::Delete => {
                                if app.cursor < app.input.chars().count() {
                                    let byte = char_byte_at(&app.input, app.cursor);
                                    app.input.remove(byte);
                                }
                            }
                            KeyCode::Left => {
                                app.cursor = app.cursor.saturating_sub(1);
                            }
                            KeyCode::Right => {
                                app.cursor = (app.cursor + 1).min(app.input.chars().count());
                            }
                            KeyCode::Home => {
                                app.cursor = 0;
                            }
                            KeyCode::End => {
                                app.cursor = app.input.chars().count();
                            }
                            KeyCode::PageUp => {
                                app.scroll = app.scroll.saturating_sub(10);
                                app.follow_bottom = false;
                            }
                            KeyCode::PageDown => {
                                app.scroll = app.scroll.saturating_add(10);
                                if app.scroll + 10 >= app.lines.len() as u16 {
                                    app.follow_bottom = true;
                                }
                            }
                            KeyCode::Up => {
                                let n = app.slash_matches().len();
                                if n > 0 {
                                    app.slash_index = app.slash_index.saturating_sub(1);
                                } else {
                                    app.scroll = app.scroll.saturating_sub(1);
                                    app.follow_bottom = false;
                                }
                            }
                            KeyCode::Down => {
                                let n = app.slash_matches().len();
                                if n > 0 {
                                    app.slash_index =
                                        (app.slash_index + 1).min(n.saturating_sub(1));
                                } else {
                                    app.scroll = app.scroll.saturating_add(1);
                                    if app.scroll + 1 >= app.lines.len() as u16 {
                                        app.follow_bottom = true;
                                    }
                                }
                            }
                            KeyCode::Char(ch) => {
                                insert_char(app, ch);
                                app.slash_index = 0;
                            }
                            _ => {}
                        },
                        Focus::Sessions => match key.code {
                            KeyCode::Tab | KeyCode::BackTab => {
                                app.focus = Focus::Chat;
                            }
                            KeyCode::Esc => {
                                app.session_filter.clear();
                                app.focus = Focus::Chat;
                            }
                            KeyCode::Backspace => {
                                app.session_filter.pop();
                            }
                            KeyCode::Enter => {
                                let q = app.session_filter.clone();
                                if let Some(s) = app.sessions.iter().find(|s| {
                                    q.is_empty()
                                        || s.title.to_lowercase().contains(&q.to_lowercase())
                                }) {
                                    app.session = s.clone();
                                    app.pending_reload = true;
                                    app.focus = Focus::Chat;
                                }
                            }
                            KeyCode::Char(ch) => {
                                app.session_filter.push(ch);
                            }
                            KeyCode::Up => {
                                app.scroll = app.scroll.saturating_sub(1);
                                app.follow_bottom = false;
                            }
                            KeyCode::Down => {
                                app.scroll = app.scroll.saturating_add(1);
                                if app.scroll + 1 >= app.lines.len() as u16 {
                                    app.follow_bottom = true;
                                }
                            }
                            _ => {}
                        },
                    }
                }
                _ => {}
            }
        }
        if let Some(h) = &turn_handle
            && h.is_finished()
        {
            let sess = app.session.clone();
            app.load_transcript(&sess).await.ok();
            app.busy = false;
            if app.status == "working" || app.status == "tool" || app.status == "streaming" {
                app.status = "ready".into();
            }
            app.turn_started = None;
            turn_handle = None;
        }
    }
    if let Some(h) = turn_handle {
        let _ = h.await;
    }
    Ok(())
}

fn provider_group(id: &str) -> &'static str {
    match id {
        "anthropic" | "claude-oauth" | "commandcode-anthropic" => "Anthropic / Claude",
        "openai" | "openai-codex" | "openai-responses" | "opencode" | "opencode-zen"
        | "opencode-go" => "OpenAI / OpenCode",
        "commandcode" => "CommandCode",
        "google" | "gemini" => "Google",
        "deepseek" => "DeepSeek",
        "openrouter" => "OpenRouter",
        "ollama" | "ollama-cloud" | "lmstudio" | "vllm" => "Local",
        _ => "Other",
    }
}

fn update_checks_enabled() -> bool {
    !matches!(
        std::env::var("HADAL_NO_UPDATE_CHECK").ok().as_deref(),
        Some("1") | Some("true") | Some("yes")
    )
}

fn store_auth_key(provider: &str, key: &str) -> std::result::Result<(), String> {
    let dir = hadal_core::config::hadal_home();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("auth.json");
    let mut store: serde_json::Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if let Some(obj) = store.as_object_mut() {
        obj.insert(
            provider.to_string(),
            serde_json::json!({ "type": "api", "key": key }),
        );
    }
    let text = serde_json::to_string_pretty(&store).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn insert_char(app: &mut App, ch: char) {
    let byte = char_byte_at(&app.input, app.cursor);
    app.input.insert(byte, ch);
    app.cursor += 1;
}

fn char_byte_at(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

fn prev_char_byte(s: &str, char_idx: usize) -> usize {
    if char_idx == 0 {
        return 0;
    }
    s.char_indices()
        .nth(char_idx - 1)
        .map(|(b, _)| b)
        .unwrap_or(0)
}

/// Scale the pufferfish block-art to fit (max_w, max_h). Terminal cells are
/// ~2x taller than wide, so rows are dropped to keep the aspect ratio.
/// Returns the original art when it already fits (the common wide case).
fn scaled_puffer(max_w: usize, max_h: usize) -> Vec<String> {
    let src: Vec<&str> = PUFFER_ART.to_vec();
    let w = src.iter().map(|l| l.chars().count()).max().unwrap_or(0);
    let h = src.len();
    if w == 0 || h == 0 || max_w == 0 || max_h == 0 {
        return Vec::new();
    }
    // Terminal cells are ~2x taller than wide, so a pixel-faithful render
    // needs out_h ~= out_w * (h/w) / 2. One uniform scale drives both axes;
    // source rows are sampled at 2x the column density. The fish stays
    // round at every terminal size — it only ever gets smaller.
    let scale = (max_w as f64 / w as f64)
        .min((max_h as f64 * 2.0) / h as f64)
        .min(1.0);
    let out_w = ((w as f64 * scale).floor() as usize).max(1);
    let out_h = (((h as f64 * scale) / 2.0).floor() as usize).max(1);
    let col_step = w as f64 / out_w as f64;
    let row_step = h as f64 / out_h as f64;
    let mut out: Vec<String> = Vec::new();
    let mut r = 0.0f64;
    while (r as usize) < h {
        let line = src[r as usize];
        let cells: Vec<char> = line.chars().collect();
        let mut row = String::with_capacity(out_w);
        let mut c = 0.0f64;
        while (c as usize) < w {
            let idx = (c as usize).min(cells.len().saturating_sub(1));
            row.push(if idx < cells.len() { cells[idx] } else { ' ' });
            c += col_step;
        }
        out.push(row.trim_end().to_string());
        r += row_step.max(0.5);
    }
    out
}

fn truncate(s: &str, n: usize) -> String {
    if s.len() <= n {
        s.to_string()
    } else {
        let mut end = n;
        while !s.is_char_boundary(end) && end > 0 {
            end -= 1;
        }
        format!("{}…", &s[..end])
    }
}

fn fmt_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

fn short_id(id: &Uuid) -> String {
    id.to_string().chars().take(8).collect()
}

fn display_path(ws: &Path) -> String {
    let s = ws.to_string_lossy().to_string();
    if let Ok(home) = std::env::var("HOME")
        && let Some(rest) = s.strip_prefix(&home)
    {
        return format!("~{rest}");
    }
    truncate(&s, 42)
}

fn git_branch_of(ws: &Path) -> Option<String> {
    let out = std::process::Command::new("git")
        .args([
            "-C",
            ws.to_string_lossy().as_ref(),
            "rev-parse",
            "--abbrev-ref",
            "HEAD",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let b = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if b.is_empty() || b == "HEAD" {
        None
    } else {
        Some(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cursor_helpers() {
        assert_eq!(char_byte_at("a🐡b", 1), 1);
        assert_eq!(prev_char_byte("a🐡b", 2), 1);
    }
    #[test]
    fn truncates_on_boundary() {
        assert_eq!(truncate("a🐡b", 2), "a…");
    }
    #[test]
    fn fmt_tokens_compacts() {
        assert_eq!(fmt_tokens(950), "950");
        assert_eq!(fmt_tokens(12_400), "12.4k");
        assert_eq!(fmt_tokens(1_200_000), "1.2M");
    }
    #[test]
    fn approval_parse_modes() {
        assert_eq!(ApprovalChoice::parse("smart"), Some(ApprovalChoice::Smart));
        assert_eq!(
            ApprovalChoice::parse("full access"),
            Some(ApprovalChoice::Full)
        );
        assert_eq!(
            ApprovalChoice::parse("always-ask"),
            Some(ApprovalChoice::Ask)
        );
        assert_eq!(ApprovalChoice::Full.label(), "Full Access");
    }
    #[test]
    fn puffer_scale_preserves_aspect_and_fits() {
        for (mw, mh) in [
            (200usize, 60usize),
            (120, 40),
            (86, 33),
            (80, 24),
            (40, 20),
            (20, 10),
        ] {
            let out = scaled_puffer(mw, mh);
            assert!(!out.is_empty(), "empty at {mw}x{mh}");
            assert!(
                out.len() <= mh + 1,
                "too tall at {mw}x{mh}: {} rows",
                out.len()
            );
            let w = out.iter().map(|l| l.chars().count()).max().unwrap_or(0);
            assert!(w <= mw, "too wide at {mw}x{mh}: {w}");
            // aspect preserved: out_w/out_h ~= src_w/src_h within 25%
            let sw = PUFFER_ART
                .iter()
                .map(|l| l.chars().count())
                .max()
                .unwrap_or(0) as f64;
            let sh = PUFFER_ART.len() as f64;
            let ratio = (w as f64 / out.len() as f64) / (2.0 * sw / sh);
            assert!(
                (0.75..=1.3).contains(&ratio),
                "aspect warped at {mw}x{mh}: ratio {ratio:.2}"
            );
        }
    }
    #[test]
    fn fmt_tokens_large() {
        assert_eq!(fmt_tokens(1_500_000), "1.5M");
    }
}
