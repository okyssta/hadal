//! Hadal TUI — a quiet Ratatui front-end in the spirit of Pi:
//! startup header, plain message stream, a framed editor, and a two-row
//! footer with live tokens/cache/TPS/context. The pufferfish is the mascot.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::palette;
use anyhow::{Context, Result};
use crossterm::{
    cursor::{Hide, Show},
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
    },
    execute,
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
use hadal_core::agent::{Agent, ApprovalDecision, ApprovalRequest, Approver};
use hadal_core::config::{Config, Paths};
use hadal_core::events::AgentEvent;
use hadal_core::model::{Attachment, Effort, Role};
use hadal_core::store::Session;
use hadal_store::SqliteStore;
use tokio::sync::{broadcast, mpsc, oneshot};

use ratatui::{
    Frame, Terminal,
    backend::CrosstermBackend,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, BorderType, Borders, Clear as ClearWidget, Padding, Paragraph, Wrap},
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
        match s
            .trim()
            .to_lowercase()
            .replace('_', "-")
            .replace(' ', "-")
            .as_str()
        {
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

const PUFFER_MASKS: &[&[&str]] = &[
    // 78 columns x 33 rows
    &[
        "                                            ▄██",
        "                                           ▄███▄",
        "                             █▄▄      ▄▄▄▄███████▄▄▄▄     ▄██",
        "                            █████▄██████████████████████▄████▄",
        "                            █████████████████▀████████████████",
        "                          ▄█████████████████   █████████████████▄",
        "                       ▄███████████████████     ██████████████████▄",
        "                     ▄████▀▀▀▀██████████████████████████████████████▄",
        "                ███████████   ▄███████████████████████████████████████▄▄▄▄",
        "                 ██████████▄▄████████████████████████████▀▀▄   ▀██████████▄",
        "  ▄              ██████████████████████████████████████▀ █████    █████████▄",
        "▄████▄       ██████████████████████████████████████████ ██████     ██████▀ ▀",
        "███████▄     ▀█████████████████████████████████████████  ▀▀▀▀      ████▀  ▄█",
        "████████▄      ██████████████▀▀▀      ▀████████████████           ▄████  ▀███",
        " █████████  ▄▄████████████▀▀       ▄▄███████████████████▄        ▄█████▄   ▀▀",
        " ████████   ████████████▀          ████████████████████████▄▄▄▄██████████▄▄  ▄",
        "  ███████   ███████████▀        ▄▄████████████████████████████████████████████",
        " ████████   ███████████         ▀▀███████████████████████████████████████████▀",
        " ████████▄  ███████████            ████████████████████████████████████████▀▀",
        "█████████▀     ████████            ▀▀▀▀████████████████████████████████████",
        "███████▀      ██████████▄            ▄▄███████████████████████████████████▀",
        "▀████▀       ██████████████▄▄▄▄▄▄▄▄███████████████████████████████████████▄",
        " ▀▀▀          ▀▀▀███▀██████████████████████████████████████████████████████",
        "                 ██   ██████████████████████████████████████████████████▀",
        "                ▄██▄▄▄███████████▀▀█████████████████████▀█████████████▀",
        "                ▀▀▀▀▀▀███████████▄   ████████████████    ████████████▀",
        "                       ▀██████████▄▄██████████████████▄▄███████████▀",
        "                         ▀██████████████████████████████████████▀▀",
        "                           ▀███████████████████████████████████",
        "                            █████████████████████████████▀█████",
        "                             █▀▀    ▀▀▀▀▀█████████▀▀▀▀     ▀▀█",
        "                                           ▀████",
        "                                            ▀██",
    ],
    // 68 columns x 29 rows
    &[
        "                                       ██",
        "                                      ███▄",
        "                         ██▄▄  ▄▄▄▄██████████▄▄▄  ▄██▄",
        "                         █████████████████████████████",
        "                        ███████████████▀▀██████████████▄",
        "                     ▄████████████████   ▀███████████████▄",
        "                   ▄███▀▀█████████████▄▄▄▄█████████████████▄",
        "              ▄████████▄   ██████████████████████████████████▄▄▄",
        "               █████████▄█████████████████████████▀ ▄  ▀█████████▄",
        " ▄▄▄         ▄▄█████████████████████████████████▀▄████▄  ▀████████▄",
        "█████▄     ▀████████████████████████████████████ ▀████▀   ▀████▀ ▄",
        "███████     ▀███████████████▀▀▀▀▀▀██████████████          ▄███  ▄██",
        "▀███████▄  ▄▄███████████▀▀     ▄▄▄██████████████▄        ▄████  ▀██▄",
        " ███████  ▄███████████▀       ▀████████████████████▄▄▄▄▄███████▄",
        " ▀██████  ██████████▀       ▄▄██████████████████████████████████████",
        " ███████  ██████████        ▀▀██████████████████████████████████████",
        " ████████  ▀▀███████          ▄███████████████████████████████████▀",
        "███████▀     ███████▄            ▀███████████████████████████████",
        "██████▀    ▄██████████▄▄       ▄▄████████████████████████████████",
        " ▀█▀▀      ▀▀▀▀██████████████████████████████████████████████████▄",
        "               ▄▀  ████████████████████████████████████████████▀▀",
        "              ▄█▄▄▄▄█████████████████████████████▀████████████",
        "              ▀▀▀▀▀██████████▄   █████████████▄   ██████████▀",
        "                    ▀█████████▄▄███████████████▄▄█████████▀",
        "                      ▀▀████████████████████████████████▀",
        "                        ▀██████████████████████████████",
        "                         ███▀▀▀▀████████████████▀▀▀▀███",
        "                                     ▀████▀",
        "                                      ▀██",
    ],
    // 56 columns x 24 rows
    &[
        "                                ██",
        "                     ▄        ▄████▄       ▄",
        "                    ▄███▄▄█████████████▄▄███",
        "                    ████████████▀▀███████████▄",
        "                 ▄▄████████████▀  ▀████████████▄",
        "               ▄███▀▀▀███████████████████████████▄",
        "            ███████▄ ▄█████████████████████▀████████▄▄",
        "            ████████████████████████████▀▄██▄  ▀██████▄",
        "▄███▄    ▄█████████████████████████████▀ ████   ████▀",
        "██████    ▀███████████▀▀▀▀▀▀███████████▄  ▀     ███▀ ██",
        "▀██████  ▄▄████████▀▀    ▄▄█████████████▄      ▄███▄ ▀▀▄",
        " ██████ █████████▀       ██████████████████▄▄████████▄▄▄",
        " ██████ █████████      █████████████████████████████████",
        " ██████  ▀██████▄        █████████████████████████████▀",
        "██████▀    ██████          ▀██████████████████████████",
        "████▀    ▄█████████▄▄▄  ▄▄▄███████████████████████████",
        " ▀▀        ▀▀█▀███████████████████████████████████████",
        "            █▄  ███████████████████████████████████▀",
        "            ▀▀▀▀████████  ▀███████████▀  █████████",
        "                 ▀███████▄█████████████▄████████▀",
        "                   ▀█████████████████████████▀",
        "                    ▀███▀████████████████▀███",
        "                     ▀     ▀▀▀▀████▀▀▀     ▀▀",
        "                               ▀██",
    ],
    // 44 columns x 19 rows
    &[
        "                         █▄",
        "                ▄▄   ▄▄▄████▄▄   ▄▄",
        "                ███████████████████",
        "              ▄██████████  █████████▄▄",
        "          ▄▄▄██▀▀▀█████████████████████▄",
        "         ▀█████▄▄███████████████▀█▀▀▀█████▄",
        "▄█▄    ▄▄▄█████████████████████ ███   ███▀▀",
        "████▄   ▀█████████▀▀▀▀█████████  ▀    ██▀ █",
        "▀████▀ ▄██████▀▀    ▄███████████▄   ▄███▄ ▀▀",
        " ████  ██████▀    ▄▄████████████████████████",
        " ████▄ ██████      ▀███████████████████████▀",
        "█████   ▄████▄      ▀▀████████████████████",
        "▀██▀    ███████▄▄▄▄▄██████████████████████▄",
        "          █ ▀████████████████████████████▀",
        "         ▀█████████▀▀█████████▀▀███████▀",
        "             ▀█████▄███████████▄█████▀",
        "               ▀████████████████████",
        "                ▀▀▀▀▀▀▀█████▀▀▀▀ ▀▀",
        "                         ██",
    ],
    // 36 columns x 15 rows
    &[
        "                    ▄█",
        "             ██▄▄▄██████▄▄▄█▄",
        "            ▄███████▀▀███████▄",
        "        ▄▄▄█▀▀██████▄▄█████████▄",
        "        ████▄██████████████▄▄▀████▄",
        "███   ███████████████████ ▀█▀  ██▀▄",
        "████▄ ▄█████▀▀  ▄▄████████    ▄██ ▀▀",
        " ███ ██████    ▄████████████████████",
        "▄███▄ ▀████     ███████████████████▀",
        "███▀  ▄████▄▄   ▄▄█████████████████",
        "        █▀███████████████████████▀▀",
        "        ▀▀██████▀████████▀██████▀",
        "           ▀██████████████████▀",
        "             ██▀██████████▀██",
        "                    ██",
    ],
    // 30 columns x 13 rows
    &[
        "                 █▄",
        "           ██▄███████▄██",
        "         ▄███████ ▀██████▄",
        "      ▄███▄▄███████████▀███▄▄",
        "▄▄   ▄███████████████▀██ ▀██▀",
        "███▄ ▄████▀▀▀ ███████▄   ▄██▀█",
        " ███ ████   ▄█████████████████",
        "████ ▀███    ▀▀██████████████",
        "██▀  █████▄▄▄▄███████████████",
        "      ▄▄███████████████████▀",
        "         ▀███▄███████▄███▀",
        "           █████████████",
        "                ▀█▀",
    ],
    // 22 columns x 9 rows
    &[
        "        ▄  ▄█▄▄",
        "       ▄████▀█████▄",
        "     ███▄████████▀██▄",
        "██▄ █████▀▀█████▀  █▀▄",
        "███████  ▄███████████▄",
        "██▀ ███   ███████████",
        "     ███████████████▀",
        "       ▀██████████▀",
        "        ▀ ▀▀█▀▀▀ ▀",
    ],
];

/// Bare command names (no args) so `/` autocomplete and the palette work
/// exactly like OpenCode: type `/mo`, pick `/models`, it just runs.
mod delegate;
mod input;
mod markdown;
mod mcp;
mod work;

const COMMANDS: &[(&str, &str)] = &[
    ("/help", "show commands"),
    ("/models", "model picker · /models <name> switches directly"),
    (
        "/effort",
        "reasoning effort: auto | low | medium | high | max",
    ),
    (
        "/providers",
        "provider picker · /providers <id> switches directly",
    ),
    ("/connect", "connect a provider or add an account"),
    ("/settings", "appearance, model defaults, tools, paths"),
    ("/dir", "change this session's working directory"),
    ("/goal", "edit session goal (system prompt)"),
    ("/thinking", "toggle reasoning blocks (display only)"),
    ("/compact", "summarize history to free context"),
    ("/approval", "approval mode: smart | full | ask"),
    ("/delegate", "subagents and the models they may use"),
    ("/mcp", "add and manage MCP servers"),
    ("/new", "new session"),
    ("/sessions", "session list"),
    (
        "/image",
        "attach an image: /image <path> · max 4 · 5 MB each",
    ),
    ("/attach", "alias for /image"),
    ("/clear", "clear the view (history kept)"),
    ("/status", "tokens · cache · TPS · context"),
    ("/backup", "write a SQLite snapshot of sessions and memory"),
    ("/doctor", "check config, providers, database and skills"),
    (
        "/update",
        "check for updates and install the latest release",
    ),
    ("/quit", "exit"),
];
const COMMAND_SUFFIX: &[&str] = &[
    "/help",
    "/models",
    "/effort",
    "/providers",
    "/connect",
    "/settings",
    "/dir",
    "/goal",
    "/thinking",
    "/compact",
    "/approval",
    "/delegate",
    "/mcp",
    "/new",
    "/sessions",
    "/image",
    "/attach",
    "/clear",
    "/status",
    "/backup",
    "/doctor",
    "/update",
    "/quit",
];

/// Model calls the status bar averages over.
const CALL_WINDOW: usize = 10;

#[derive(Clone, Copy)]
struct CallStat {
    input: u64,
    output: u64,
    cached: u64,
    ms: u64,
}

#[derive(Clone)]
struct TurnLine {
    kind: &'static str,
    text: String,
    /// Collapsible blocks (work / thinking / tool results): body hidden unless
    /// expanded by click. Header renders as one line.
    expanded: bool,
    /// A step whose "work" line is collapsed: takes no rows.
    hidden: bool,
}

impl TurnLine {
    fn new(kind: &'static str, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            expanded: false,
            hidden: false,
        }
    }
    fn collapsible(&self) -> bool {
        matches!(
            self.kind,
            "work" | "thinking" | "tool-result" | "tool-error"
        )
    }

    /// Whether a blank line separates this entry from the one above. Steps sit
    /// directly under their "work" line.
    fn spaced(&self) -> bool {
        !work::is_step(self.kind)
    }

    /// The rows this entry takes on screen, spacing included.
    fn entry_rows(&self, show_thinking: bool, width: u16) -> Vec<Line<'static>> {
        self.layout(show_thinking, width).0
    }

    /// The rows, and how many of them a streaming reply can no longer change.
    fn layout(&self, show_thinking: bool, width: u16) -> (Vec<Line<'static>>, usize) {
        if self.hidden {
            return (Vec::new(), 0);
        }
        let (mut rows, mut stable) = match self.kind {
            "assistant" | "assistant-stream" => markdown::render(&self.text, width),
            // Always one row: its text changes while later steps are added.
            "work" => (vec![self.work_row(width)], 0),
            _ => (self.rows(show_thinking), 0),
        };
        if self.spaced() {
            rows.insert(0, Line::from(""));
            stable += 1;
        }
        (rows, stable)
    }
    /// `+` opens this block and `-` closes it.
    fn mark(&self) -> &'static str {
        if self.expanded { "-" } else { "+" }
    }

    fn work_row(&self, width: u16) -> Line<'static> {
        let room = (width as usize).saturating_sub(2);
        let mut text: String = self.text.chars().take(room).collect();
        if text.len() < self.text.len() {
            text.pop();
            text.push('…');
        }
        let mark = Style::default()
            .fg(palette::ACCENT)
            .add_modifier(Modifier::BOLD);
        Line::from(vec![
            Span::styled(format!("{} ", self.mark()), mark),
            Span::styled(text, Style::default().fg(palette::MUTED)),
        ])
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
                format!("  {} thinking · {}", self.mark(), truncate(first, 72))
            }
            "tool-result" | "tool-error" => {
                // The first line that says something; a successful command's
                // exit status and section markers do not.
                let mut lines = self.text.lines().map(str::trim).filter(|l| {
                    !l.is_empty()
                        && *l != "exit_code: 0"
                        && !l.starts_with("duration_ms:")
                        && !l.starts_with("---")
                });
                let first = lines.next().unwrap_or("done");
                let more = match lines.count() {
                    0 => String::new(),
                    1 => " · 1 more line".into(),
                    n => format!(" · {n} more lines"),
                };
                let failed = if self.kind == "tool-error" {
                    "✗ "
                } else {
                    ""
                };
                format!("    {} {failed}{}{more}", self.mark(), truncate(first, 90))
            }
            _ => self.text.clone(),
        }
    }

    /// Styled rows for one transcript entry. Collapsible blocks expand to their
    /// header plus body rows; everything else is one row.
    fn rows(&self, show_thinking: bool) -> Vec<Line<'static>> {
        match self.kind {
            "user" => split_rows(&self.text, Style::default())
                .into_iter()
                .map(|mut line| {
                    let bar = Style::default()
                        .fg(palette::ACCENT)
                        .add_modifier(Modifier::BOLD);
                    line.spans.insert(0, Span::styled("▌ ", bar));
                    line
                })
                .collect(),
            "tool" => split_rows(
                &format!("  → {}", self.text.replace('\n', "\n    ")),
                Style::default().fg(palette::ACCENT),
            ),
            "image" => split_rows(
                &self.text,
                Style::default()
                    .fg(palette::ACCENT)
                    .add_modifier(Modifier::BOLD),
            ),
            "thinking" => {
                if self.expanded || show_thinking {
                    let mut out = vec![Line::from(Span::styled(
                        "  - thinking",
                        Style::default()
                            .fg(palette::MUTED)
                            .add_modifier(Modifier::BOLD),
                    ))];
                    for tl in self.text.replace('\t', "    ").lines() {
                        out.push(Line::from(Span::styled(
                            format!("    {tl}"),
                            Style::default().fg(palette::MUTED),
                        )));
                    }
                    out
                } else {
                    vec![Line::from(Span::styled(
                        self.header(),
                        Style::default()
                            .fg(palette::MUTED)
                            .add_modifier(Modifier::ITALIC),
                    ))]
                }
            }
            "tool-result" | "tool-error" => {
                let color = if self.kind == "tool-error" {
                    palette::TEXT
                } else {
                    palette::MUTED
                };
                if self.expanded {
                    let mut out = vec![Line::from(Span::styled(
                        self.header(),
                        Style::default().fg(color).add_modifier(Modifier::BOLD),
                    ))];
                    for tl in self.text.lines().take(40) {
                        out.push(Line::from(Span::styled(
                            format!("      {}", truncate(&tl.replace('\t', "    "), 200)),
                            Style::default().fg(color),
                        )));
                    }
                    out
                } else {
                    vec![Line::from(Span::styled(
                        self.header(),
                        Style::default().fg(color),
                    ))]
                }
            }
            "error" => split_rows(&self.text, Style::default().fg(palette::TEXT)),
            "cmd" => split_rows(&self.text, Style::default().fg(palette::ACCENT)),
            _ => split_rows(&self.text, Style::default().fg(palette::MUTED)),
        }
    }
}

/// Waiting messages shown under the working line.
const QUEUE_ROWS: usize = 3;

fn queued_row(message: &Queued) -> Line<'static> {
    let text = message.first().map_or("", |(_, text)| text.as_str());
    let first = text.lines().next().unwrap_or("");
    let muted = Style::default().fg(palette::MUTED);
    Line::from(vec![
        Span::styled("  next: ", muted),
        Span::styled(truncate(first, 60), muted),
    ])
}

/// One screen line per text line: a `Line` on its own drops newlines, and the
/// terminal drops tabs.
fn split_rows(text: &str, style: Style) -> Vec<Line<'static>> {
    text.split('\n')
        .map(|line| {
            let line = line.trim_end_matches('\r').replace('\t', "    ");
            Line::from(Span::styled(line, style))
        })
        .collect()
}

/// Wrapped row count of each line.
fn row_heights(rows: impl Iterator<Item = Line<'static>>, width: u16) -> Vec<u16> {
    rows.map(|line| {
        let n = Paragraph::new(line)
            .wrap(Wrap { trim: false })
            .line_count(width.max(1));
        n.min(u16::MAX as usize) as u16
    })
    .collect()
}

/// Rows one transcript entry takes; none for a hidden step.
fn message_height(rows: &[u16]) -> u32 {
    rows.iter().map(|h| *h as u32).sum()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    Chat,
    Sessions,
}

/// Per-tab UI state. The active tab lives in App's flat fields for the draw
/// path; switching swaps the whole struct in and out, so background streams
/// never touch the visible transcript.
struct TabUi {
    session: Session,
    lines: VecDeque<TurnLine>,
    input: String,
    cursor: usize,
    scroll: u16,
    busy: bool,
    status: String,
    focus: Focus,
    session_filter: String,
    pending_approval: Option<ApprovalItem>,
    turn_started: Option<Instant>,
    total_in: u64,
    total_out: u64,
    total_cached: u64,
    /// The latest model calls, newest last, for the status bar's averages.
    calls: VecDeque<CallStat>,
    /// Prompt and reply of the latest call: what the context holds now.
    ctx_last: u64,
    thinking_buf: String,
    ctx_chars: u64,
    follow_bottom: bool,
    cwd: std::path::PathBuf,
    ctx_window: u64,
    approval_open: bool,
    approval_highlight: usize,
    effort_open: bool,
    effort_highlight: usize,
    unread: bool,
    error: bool,
    /// Images attached for the next message in this tab.
    queued_images: Vec<Attachment>,
    /// Messages sent while another is being answered, oldest first.
    queued: VecDeque<Queued>,
}

/// The transcript entries of a message sent while another is being answered.
type Queued = Vec<(&'static str, String)>;

/// Wrapped-row geometry for the transcript. Heights are cached per message so
/// streaming only re-measures the growing last message, and the draw path can
/// build just the visible rows plus a small margin instead of the whole history.
#[derive(Default)]
struct WrapCache {
    width: u16,
    show_thinking: bool,
    len: usize,
    /// Whether each entry was expanded, and hidden, when it was measured.
    folds: Vec<(bool, bool)>,
    heights: Vec<u32>,
    /// Wrapped height of each line of each entry.
    rows: Vec<Vec<u16>>,
    /// Lines of the last entry that more text cannot change.
    stable: usize,
    last_len: usize,
    total: u32,
}

impl WrapCache {
    fn clear(&mut self) {
        *self = Self::default();
    }

    fn measure(&mut self, line: &TurnLine, width: u16, show_thinking: bool) {
        let (lines, stable) = line.layout(show_thinking, width);
        self.stable = stable;
        let rows = row_heights(lines.into_iter(), width);
        let height = message_height(&rows);
        self.heights.push(height);
        self.rows.push(rows);
        self.total += height;
    }

    /// Measure the last cached entry again if its text has changed.
    fn remeasure_last(&mut self, lines: &VecDeque<TurnLine>, width: u16, show_thinking: bool) {
        let Some(i) = self.len.checked_sub(1) else {
            return;
        };
        let len = lines[i].text.len();
        if len == self.last_len {
            return;
        }
        // A streaming reply only grows, so most of its earlier lines keep
        // their height and need no measuring again.
        let grew = lines[i].kind.starts_with("assistant") && len > self.last_len;
        let kept = if grew {
            self.stable.min(self.rows[i].len())
        } else {
            0
        };
        let (fresh, stable) = lines[i].layout(show_thinking, width);
        self.stable = stable;
        let rows = fresh.into_iter().skip(kept);
        self.rows[i].truncate(kept);
        self.rows[i].extend(row_heights(rows, width));
        let height = message_height(&self.rows[i]);
        self.total = self.total - self.heights[i] + height;
        self.heights[i] = height;
        self.last_len = len;
    }

    /// Bring the cache up to date and return the total wrapped row count.
    fn sync(&mut self, lines: &VecDeque<TurnLine>, width: u16, show_thinking: bool) -> u32 {
        let width = width.max(1);
        let folds: Vec<_> = lines.iter().map(|l| (l.expanded, l.hidden)).collect();
        let last_len = lines.back().map(|l| l.text.len()).unwrap_or(0);
        let shared = self.width == width && self.show_thinking == show_thinking;
        let prefix = self.len.min(lines.len());
        let prefix_ok = shared
            && self.folds.len() == self.heights.len()
            && self.folds.len() >= prefix
            && folds.len() >= prefix
            && self.folds[..prefix] == folds[..prefix];
        if prefix_ok && self.len == lines.len() {
            self.remeasure_last(lines, width, show_thinking);
            return self.total;
        }
        if prefix_ok && lines.len() > self.len {
            // The entry that was last may have grown in the same frame.
            self.remeasure_last(lines, width, show_thinking);
            for i in self.len..lines.len() {
                self.measure(&lines[i], width, show_thinking);
            }
            self.len = lines.len();
            self.folds = folds;
            self.last_len = last_len;
            return self.total;
        }
        self.width = width;
        self.show_thinking = show_thinking;
        self.len = lines.len();
        self.folds = folds;
        self.heights.clear();
        self.rows.clear();
        self.total = 0;
        for l in lines {
            self.measure(l, width, show_thinking);
        }
        self.last_len = last_len;
        self.total
    }
}

impl TabUi {
    fn blank(session: Session) -> Self {
        let cwd = if session.directory.trim().is_empty() {
            hadal_core::config::hadal_home().join("workspace")
        } else {
            hadal_core::config::expand_tilde(session.directory.trim())
        };
        Self {
            session,
            lines: VecDeque::new(),
            input: String::new(),
            cursor: 0,
            scroll: 0,
            busy: false,
            status: "ready".into(),
            focus: Focus::Chat,
            session_filter: String::new(),
            pending_approval: None,
            turn_started: None,
            total_in: 0,
            total_out: 0,
            total_cached: 0,
            calls: VecDeque::new(),
            ctx_last: 0,
            thinking_buf: String::new(),
            ctx_chars: 0,
            follow_bottom: true,
            cwd,
            ctx_window: 128_000,
            approval_open: false,
            approval_highlight: 2,
            effort_open: false,
            effort_highlight: 0,
            unread: false,
            error: false,
            queued_images: Vec::new(),
            queued: VecDeque::new(),
        }
    }
}

enum UpdateEvent {
    /// A background startup check found a newer release.
    Notice(String),
    /// A `/update` check or install finished.
    Result(std::result::Result<crate::update::UpdateRun, String>),
}

/// Centered modal dialogs, OpenCode-style. Only one is open at a time.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dialog {
    None,
    /// /models — search + pick a model (optionally scoped to a provider).
    Models,
    /// /connect — pick a provider, then type its API key.
    ConnectProvider,
    ConnectKey,
    /// Connected accounts for one provider.
    Accounts,
    /// Rename an account.
    AccountLabel,
    /// /settings panel.
    Settings,
    /// Custom endpoint wizard (four screens).
    Wizard,
    /// Shared model details editor (capability overrides).
    ModelEditor,
    /// Ctrl+P — every action in one searchable list.
    Palette,
    /// /goal — edit the session goal (system prompt) as text.
    Goal,
    /// /delegate — subagent model routes.
    Delegate,
    /// A route's name or purpose, typed.
    RouteText,
    /// /mcp — tool servers.
    Mcp,
    /// A server's command, variable or token, typed.
    McpText,
}

/// Persisted picker preferences (favourites and the last five distinct
/// selections). Lives next to the database, never contains credentials.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct UiPrefs {
    #[serde(default)]
    favorites: Vec<String>,
    #[serde(default)]
    recents: Vec<String>,
    #[serde(default)]
    recent_dirs: Vec<String>,
}

impl UiPrefs {
    fn route_key(provider: &str, model: &str) -> String {
        format!("{provider}\u{1f}{model}")
    }
    fn split(key: &str) -> (String, String) {
        match key.split_once('\u{1f}') {
            Some((p, m)) => (p.to_string(), m.to_string()),
            None => (String::new(), key.to_string()),
        }
    }
    fn remember(&mut self, provider: &str, model: &str) {
        let key = Self::route_key(provider, model);
        self.recents.retain(|k| *k != key);
        self.recents.insert(0, key);
        self.recents.truncate(5);
    }
    fn toggle_favorite(&mut self, provider: &str, model: &str) {
        let key = Self::route_key(provider, model);
        if let Some(pos) = self.favorites.iter().position(|k| *k == key) {
            self.favorites.remove(pos);
        } else {
            self.favorites.push(key);
        }
    }
}

#[derive(Debug, Clone, Default)]
struct WizardState {
    /// 0 endpoint, 1 find, 2 choose, 3 review.
    step: u8,
    base_url: String,
    display_name: String,
    key: String,
    provider_id: String,
    focus: usize,
    /// Fetched IDs and the manual additions, deduplicated.
    fetched: Vec<String>,
    manual: Vec<String>,
    selected: Vec<String>,
    default_model: Option<String>,
    filter: String,
    row: usize,
    error: Option<String>,
    fetch_error: Option<String>,
    fetching: bool,
    tested: Option<String>,
    manual_input: String,
    adding_manual: bool,
}

impl WizardState {
    fn selected_count(&self) -> usize {
        self.selected.len()
    }
    fn all_models(&self) -> Vec<String> {
        let mut out = self.fetched.clone();
        for m in &self.manual {
            if !out.contains(m) {
                out.push(m.clone());
            }
        }
        out
    }
    fn step_title(&self) -> &'static str {
        match self.step {
            0 => "1/4 · Custom endpoint",
            1 => "2/4 · Find models",
            2 => "3/4 · Choose models",
            _ => "4/4 · Review models",
        }
    }
}

#[derive(Debug, Clone, Default)]
struct EditorState {
    provider: String,
    model: String,
    row: usize,
    edit: Option<(String, String)>,
    error: Option<String>,
    return_to: Option<Dialog>,
}

/// Per provider: how many models it has now, or why the fetch failed.
type ModelsReport = Vec<(String, std::result::Result<usize, String>)>;

#[derive(Clone, PartialEq, Eq)]
struct ModelsCacheKey {
    query: String,
    providers: usize,
    current: (String, String),
    prefs_rev: u64,
    models_rev: u64,
    routing: bool,
}

struct App {
    agent: std::sync::Arc<Agent>,
    paths: Paths,
    bus: broadcast::Sender<AgentEvent>,
    session: Session,
    sessions: Vec<Session>,
    /// Open tabs in strip order. `session` is always one of these.
    tabs: Vec<Session>,
    /// Inactive tab state, including transcripts and pending approvals.
    hidden: std::collections::HashMap<Uuid, TabUi>,
    /// Most recently closed views (25), newest last; never deletes sessions.
    closed_tabs: Vec<Session>,
    /// turn_id -> session_id for routing stream deltas.
    turn_sessions: std::collections::HashMap<Uuid, Uuid>,
    routed: Option<(Uuid, TabUi)>,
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
    /// Requests waiting for the one on screen: parallel subagents ask at once.
    approval_queue: VecDeque<ApprovalItem>,
    mode_handle: ModeHandle,
    quit: bool,
    turn_started: Option<Instant>,
    total_in: u64,
    total_out: u64,
    total_cached: u64,
    /// The latest model calls, newest last, for the status bar's averages.
    calls: VecDeque<CallStat>,
    /// Prompt and reply of the latest call: what the context holds now.
    ctx_last: u64,
    thinking_buf: String,
    show_thinking: bool,
    ctx_chars: u64,
    git_branch: Option<String>,
    unread: bool,
    error: bool,
    cwd: std::path::PathBuf,
    follow_bottom: bool,
    /// Visible wrapped-row offset used by the last draw. Click, scroll and
    /// block hit-testing all read this, never the message index.
    chat_scroll: std::cell::Cell<u16>,
    /// Height of the transcript pane in wrapped rows at the last draw.
    body_view_rows: std::cell::Cell<u16>,
    /// Screen row where the transcript pane starts at the last draw.
    body_top: std::cell::Cell<u16>,
    body_width: std::cell::Cell<u16>,
    /// Wrapped heights, invalidated by width, block state or new text.
    wrap_cache: RefCell<WrapCache>,
    ctx_rect: RefCell<Option<Rect>>,
    approval_rect: RefCell<Option<Rect>>,
    model_rect: RefCell<Option<Rect>>,
    effort_rect: RefCell<Option<Rect>>,
    picker_hits: RefCell<Vec<Option<Rect>>>,
    tab_rects: RefCell<Vec<(Rect, Uuid)>>,
    /// The add-tab button, including one cell of padding on each side.
    plus_rect: RefCell<Option<Rect>>,
    /// The `×` of each tab on screen.
    close_rects: RefCell<Vec<(Rect, Uuid)>>,
    hover_close: Option<Uuid>,
    /// Visible session rows, sidebar or narrow /sessions panel: (rect, id).
    session_rects: RefCell<Vec<(Rect, Uuid)>>,
    hover_plus: bool,
    hover_session: Option<Uuid>,
    approval_open: bool,
    approval_highlight: usize,
    effort_open: bool,
    effort_highlight: usize,
    hover_ctx: bool,
    hover_model: bool,
    hover_effort: bool,
    ctx_window: u64,
    // dialogs + autocomplete
    dialog: Dialog,
    dialog_query: String,
    dialog_index: usize,
    dialog_scroll: usize,
    picker_search_focus: bool,
    connect_target: Option<String>,
    connect_add: bool,
    account_target: Option<String>,
    rename_target: Option<String>,
    pending_delete: Option<String>,
    slash_index: usize,
    models_cache: RefCell<Option<(ModelsCacheKey, Vec<crate::picker::Row>)>>,
    prefs: UiPrefs,
    prefs_rev: u64,
    config: Config,
    settings_section: usize,
    settings_row: usize,
    settings_query: String,
    settings_edit: Option<(String, String)>,
    models_for_default: bool,
    models_for_editor: bool,
    delegate_view: delegate::View,
    /// The model picker is choosing for this route: (name, purpose).
    route_for: Option<(String, String)>,
    route_field: Option<delegate::Field>,
    mcp_view: mcp::View,
    mcp_field: Option<mcp::Field>,
    editor: EditorState,
    wizard: WizardState,
    wizard_rx: Option<mpsc::Receiver<std::result::Result<Vec<String>, String>>>,
    wizard_test_rx: Option<mpsc::Receiver<std::result::Result<String, String>>>,
    /// Model list refresh in flight, and the providers waiting for the next one.
    models_rx: Option<mpsc::Receiver<ModelsReport>>,
    models_wanted: std::collections::BTreeSet<String>,
    models_rev: u64,
    /// Browser sign-in in progress: the provider it was for, or why it failed.
    login_rx: Option<mpsc::Receiver<std::result::Result<String, String>>>,
    login_task: Option<tokio::task::JoinHandle<()>>,
    /// Why the last refresh failed, per provider.
    models_errors: std::collections::BTreeMap<String, String>,
    // click targets for collapsible blocks: (row, line index)
    block_rows: RefCell<Vec<(u16, usize)>>,
    pending_action: Option<String>,
    /// Images attached for the next message in the active tab.
    queued_images: Vec<Attachment>,
    queued: VecDeque<Queued>,
    paste: input::Paste,
    recall: input::Recall,
    editor_width: std::cell::Cell<u16>,
    // self-update checks and installs
    update_tx: mpsc::UnboundedSender<UpdateEvent>,
    update_rx: mpsc::UnboundedReceiver<UpdateEvent>,
    update_available: Option<String>,
    /// The version `/update` put on disk, waiting for a restart.
    update_installed: Option<String>,
    update_in_flight: bool,
}

impl App {
    fn new(
        agent: std::sync::Arc<Agent>,
        paths: Paths,
        bus: broadcast::Sender<AgentEvent>,
        session: Session,
        sessions: Vec<Session>,
        approval_rx: mpsc::Receiver<ApprovalItem>,
        mode_handle: ModeHandle,
    ) -> Self {
        let prefs = load_ui_prefs(&paths);
        let config = Config::load(&paths).unwrap_or_default();
        let cwd = if session.directory.trim().is_empty() {
            agent.ctx.workspace.clone()
        } else {
            hadal_core::config::expand_tilde(session.directory.trim())
        };
        let mut tabs = sessions.clone();
        if !tabs.iter().any(|s| s.id == session.id) {
            tabs.push(session.clone());
        }
        let (update_tx, update_rx) = mpsc::unbounded_channel();
        Self {
            agent,
            paths,
            bus,
            session,
            sessions,
            tabs,
            hidden: std::collections::HashMap::new(),
            closed_tabs: Vec::new(),
            turn_sessions: std::collections::HashMap::new(),
            routed: None,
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
            approval_queue: VecDeque::new(),
            mode_handle,
            quit: false,
            turn_started: None,
            total_in: 0,
            total_out: 0,
            total_cached: 0,
            calls: VecDeque::new(),
            ctx_last: 0,
            thinking_buf: String::new(),
            show_thinking: false,
            ctx_chars: 0,
            git_branch: None,
            unread: false,
            error: false,
            cwd,
            follow_bottom: true,
            chat_scroll: std::cell::Cell::new(0),
            body_view_rows: std::cell::Cell::new(0),
            body_top: std::cell::Cell::new(1),
            body_width: std::cell::Cell::new(80),
            wrap_cache: RefCell::new(WrapCache::default()),
            ctx_rect: RefCell::new(None),
            approval_rect: RefCell::new(None),
            model_rect: RefCell::new(None),
            effort_rect: RefCell::new(None),
            picker_hits: RefCell::new(Vec::new()),
            tab_rects: RefCell::new(Vec::new()),
            plus_rect: RefCell::new(None),
            close_rects: RefCell::new(Vec::new()),
            hover_close: None,
            session_rects: RefCell::new(Vec::new()),
            hover_plus: false,
            hover_session: None,
            approval_open: false,
            approval_highlight: 2,
            effort_open: false,
            effort_highlight: 0,
            hover_ctx: false,
            hover_model: false,
            hover_effort: false,
            ctx_window: 128_000,
            dialog: Dialog::None,
            dialog_query: String::new(),
            dialog_index: 0,
            dialog_scroll: 0,
            picker_search_focus: true,
            connect_target: None,
            connect_add: false,
            account_target: None,
            rename_target: None,
            pending_delete: None,
            slash_index: 0,
            models_cache: RefCell::new(None),
            prefs,
            prefs_rev: 0,
            config,
            settings_section: 0,
            settings_row: 0,
            settings_query: String::new(),
            settings_edit: None,
            models_for_default: false,
            models_for_editor: false,
            delegate_view: Default::default(),
            route_for: None,
            route_field: None,
            mcp_view: Default::default(),
            mcp_field: None,
            editor: EditorState::default(),
            wizard: WizardState::default(),
            wizard_rx: None,
            wizard_test_rx: None,
            models_rx: None,
            models_wanted: Default::default(),
            models_rev: 0,
            models_errors: Default::default(),
            login_rx: None,
            login_task: None,
            block_rows: RefCell::new(Vec::new()),
            pending_action: None,
            paste: input::Paste::default(),
            recall: input::Recall::default(),
            editor_width: std::cell::Cell::new(80),
            queued_images: Vec::new(),
            queued: VecDeque::new(),
            update_tx,
            update_rx,
            update_available: None,
            update_installed: None,
            update_in_flight: false,
        }
    }

    fn start_update(&mut self, check_only: bool) {
        if let Some(version) = &self.update_installed {
            let done = format!("hadal {version} is installed · restart hadal to use it");
            self.push("cmd", done);
            return;
        }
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
                    self.push(
                        "system",
                        format!("update available: hadal {version} · run /update to install"),
                    );
                    self.update_available = Some(version);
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
                        self.push(
                            "system",
                            format!(
                                "update available: hadal {current} -> {latest} · run /update to install"
                            ),
                        );
                        self.update_available = Some(latest);
                    }
                    Ok(crate::update::UpdateRun::Updated { from, to, path }) => {
                        self.update_available = None;
                        self.update_installed = Some(to.clone());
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

    /// Swap the active tab's UI state with `tab`. Only UI state moves; the
    /// agent, database and approval channel stay shared.
    fn swap_tab(&mut self, t: &mut TabUi) {
        self.recall.at = None;
        std::mem::swap(&mut self.session, &mut t.session);
        std::mem::swap(&mut self.lines, &mut t.lines);
        std::mem::swap(&mut self.input, &mut t.input);
        std::mem::swap(&mut self.cursor, &mut t.cursor);
        std::mem::swap(&mut self.scroll, &mut t.scroll);
        std::mem::swap(&mut self.busy, &mut t.busy);
        std::mem::swap(&mut self.status, &mut t.status);
        std::mem::swap(&mut self.focus, &mut t.focus);
        std::mem::swap(&mut self.session_filter, &mut t.session_filter);
        std::mem::swap(&mut self.pending_approval, &mut t.pending_approval);
        std::mem::swap(&mut self.turn_started, &mut t.turn_started);
        std::mem::swap(&mut self.total_in, &mut t.total_in);
        std::mem::swap(&mut self.total_out, &mut t.total_out);
        std::mem::swap(&mut self.total_cached, &mut t.total_cached);
        std::mem::swap(&mut self.calls, &mut t.calls);
        std::mem::swap(&mut self.ctx_last, &mut t.ctx_last);
        std::mem::swap(&mut self.thinking_buf, &mut t.thinking_buf);
        std::mem::swap(&mut self.ctx_chars, &mut t.ctx_chars);
        std::mem::swap(&mut self.follow_bottom, &mut t.follow_bottom);
        std::mem::swap(&mut self.cwd, &mut t.cwd);
        std::mem::swap(&mut self.ctx_window, &mut t.ctx_window);
        std::mem::swap(&mut self.approval_open, &mut t.approval_open);
        std::mem::swap(&mut self.approval_highlight, &mut t.approval_highlight);
        std::mem::swap(&mut self.effort_open, &mut t.effort_open);
        std::mem::swap(&mut self.effort_highlight, &mut t.effort_highlight);
        std::mem::swap(&mut self.unread, &mut t.unread);
        std::mem::swap(&mut self.error, &mut t.error);
        std::mem::swap(&mut self.queued_images, &mut t.queued_images);
        std::mem::swap(&mut self.queued, &mut t.queued);
        // Layout belongs to the visible tab only; rebuild on switch.
        self.wrap_cache.borrow_mut().clear();
        self.chat_scroll.set(0);
    }

    /// Swap a background tab in for event routing. `exit_hidden_tab` swaps it
    /// back and keeps its state.
    fn enter_hidden_tab(&mut self, sid: Uuid) {
        if sid == self.session.id || self.routed.is_some() {
            return;
        }
        let Some(session) = self
            .tabs
            .iter()
            .find(|s| s.id == sid)
            .cloned()
            .or_else(|| self.sessions.iter().find(|s| s.id == sid).cloned())
        else {
            return;
        };
        let old = self.session.id;
        let mut tab = self
            .hidden
            .remove(&sid)
            .unwrap_or_else(|| TabUi::blank(session));
        self.swap_tab(&mut tab);
        self.routed = Some((old, tab));
    }

    fn exit_hidden_tab(&mut self) {
        if let Some((old, mut tab)) = self.routed.take() {
            self.swap_tab(&mut tab);
            tab.unread = true;
            self.hidden.insert(old, tab);
        }
    }

    fn event_session(&self, ev: &AgentEvent) -> Option<Uuid> {
        match ev {
            AgentEvent::TurnStarted { session_id, .. } => Some(*session_id),
            AgentEvent::Title { session_id, .. } => Some(*session_id),
            AgentEvent::Delta { turn_id, .. }
            | AgentEvent::Reasoning { turn_id, .. }
            | AgentEvent::ToolCall { turn_id, .. }
            | AgentEvent::ToolResult { turn_id, .. }
            | AgentEvent::Usage { turn_id, .. }
            | AgentEvent::TurnFinished { turn_id, .. }
            | AgentEvent::Error { turn_id, .. } => self.turn_sessions.get(turn_id).copied(),
            _ => None,
        }
    }

    /// Switch the visible tab. Returns false when the caller must load its
    /// transcript first (the tab has never been open).
    fn switch_to(&mut self, sid: Uuid) -> bool {
        if sid == self.session.id {
            return true;
        }
        let old = self.session.id;
        if let Some(mut tab) = self.hidden.remove(&sid) {
            self.swap_tab(&mut tab);
            self.hidden.insert(old, tab);
            self.refresh_context_window();
            return true;
        }
        // Keep the old tab state, then show the new session shell.
        let Some(session) = self
            .tabs
            .iter()
            .find(|s| s.id == sid)
            .cloned()
            .or_else(|| self.sessions.iter().find(|s| s.id == sid).cloned())
        else {
            return true;
        };
        let previous = self.session.id;
        let mut tab = TabUi::blank(self.session.clone());
        self.swap_tab(&mut tab);
        self.hidden.insert(previous, tab);
        self.session = session;
        self.lines.clear();
        self.input.clear();
        self.cursor = 0;
        self.scroll = 0;
        self.follow_bottom = true;
        self.busy = false;
        self.status = "ready".into();
        self.error = false;
        self.pending_approval = None;
        self.total_in = 0;
        self.total_out = 0;
        self.total_cached = 0;
        self.calls.clear();
        self.ctx_last = 0;
        self.thinking_buf.clear();
        self.ctx_chars = 0;
        self.queued_images.clear();
        self.queued.clear();
        self.cwd = if self.session.directory.trim().is_empty() {
            self.agent.ctx.workspace.clone()
        } else {
            hadal_core::config::expand_tilde(self.session.directory.trim())
        };
        self.refresh_context_window();
        false
    }

    fn tab_badge(&self, sid: Uuid) -> char {
        if sid == self.session.id {
            if self.pending_approval.is_some() {
                '!'
            } else if self.error {
                'x'
            } else if self.busy {
                '~'
            } else {
                ' '
            }
        } else {
            self.hidden
                .get(&sid)
                .map(|t| {
                    if t.pending_approval.is_some() {
                        '!'
                    } else if t.error {
                        'x'
                    } else if t.busy {
                        '~'
                    } else if t.unread && self.config.ui.overrides.show_unread != Some(false) {
                        '•'
                    } else {
                        ' '
                    }
                })
                .unwrap_or(' ')
        }
    }

    /// The agent has begun a turn, which may be for a message that waited.
    fn turn_began(&mut self) {
        self.show_queued();
        self.busy = true;
        self.status = "working".into();
        self.turn_started.get_or_insert_with(Instant::now);
    }

    /// Move the message that waited longest into the chat.
    fn show_queued(&mut self) {
        for (kind, text) in self.queued.pop_front().unwrap_or_default() {
            self.push(kind, text);
        }
    }

    /// A turn's task has ended and its events have been applied. The stored
    /// transcript is only read back when events were dropped; reloading it
    /// otherwise would lose the turn's closing status lines.
    async fn finalize_tab(&mut self, sid: Uuid, reload: bool, error: Option<String>) {
        let was_active = sid == self.session.id;
        if !was_active {
            self.enter_hidden_tab(sid);
        }
        if self.session.id == sid {
            // This is the latest message's turn, so nothing waits any longer.
            if reload {
                self.queued.clear();
                let sess = self.session.clone();
                let _ = self.load_transcript(&sess).await;
            }
            while !self.queued.is_empty() {
                self.show_queued();
            }
            // Some failures, such as a refused image, send no event.
            if let Some(error) = error {
                if reload || self.lines.back().is_none_or(|l| l.kind != "error") {
                    self.push("error", error);
                }
            }
            self.busy = false;
            if matches!(
                self.status.as_str(),
                "working" | "thinking" | "tool" | "streaming"
            ) {
                self.status = "ready".into();
            }
            self.turn_started = None;
            self.thinking_buf.clear();
        }
        if !was_active {
            self.exit_hidden_tab();
        }
    }

    fn cycle_tab(&mut self, dir: isize) {
        if self.tabs.len() < 2 {
            return;
        }
        let n = self.tabs.len() as isize;
        let pos = self
            .tabs
            .iter()
            .position(|s| s.id == self.session.id)
            .unwrap_or(0) as isize;
        let next = ((pos + dir) % n + n) % n;
        let sid = self.tabs[next as usize].id;
        if !self.switch_to(sid) {
            self.pending_reload = true;
        }
    }

    fn goto_tab(&mut self, index: usize) {
        if let Some(s) = self.tabs.get(index).cloned() {
            if !self.switch_to(s.id) {
                self.pending_reload = true;
            }
        }
    }

    fn restore_tab(&mut self) {
        let Some(session) = self.closed_tabs.pop() else {
            self.push("cmd", "no closed tab to restore");
            return;
        };
        self.open_tab(session.clone());
        if !self.switch_to(session.id) {
            self.pending_reload = true;
        }
        self.push("cmd", "tab restored");
    }

    fn open_tab(&mut self, session: Session) {
        if !self.tabs.iter().any(|s| s.id == session.id) {
            self.tabs.push(session.clone());
        }
    }

    /// Click one of the tab-strip targets. Returns true when the click was
    /// consumed. The plus button queues the same `/new` action a bare Enter on
    /// that command would, so the click never invents a second code path.
    fn click_tab_strip(&mut self, col: u16, row: u16) -> bool {
        if let Some(r) = *self.plus_rect.borrow() {
            if col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height {
                self.pending_action = Some("/new".into());
                return true;
            }
        }
        if let Some(sid) = self.close_target(col, row) {
            self.close_tab_id(sid);
            return true;
        }
        let hits: Vec<(Rect, Uuid)> = self.tab_rects.borrow().iter().cloned().collect();
        for (r, sid) in hits {
            if col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height {
                if !self.switch_to(sid) {
                    self.pending_reload = true;
                }
                return true;
            }
        }
        false
    }

    /// Click a session row, in the wide sidebar or the narrow /sessions panel.
    /// A plain click mirrors picking it from /sessions; Ctrl+click opens or
    /// focuses a tab and never duplicates one that is already open.
    fn click_session_row(&mut self, col: u16, row: u16, ctrl: bool) -> bool {
        let sid = self
            .session_rects
            .borrow()
            .iter()
            .find(|(r, _)| col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height)
            .map(|(_, sid)| *sid);
        let Some(sid) = sid else {
            return false;
        };
        if !self.tabs.iter().any(|s| s.id == sid) {
            if let Some(session) = self.sessions.iter().find(|s| s.id == sid).cloned() {
                self.open_tab(session);
            }
        }
        if !self.switch_to(sid) {
            self.pending_reload = true;
        }
        if !ctrl {
            self.focus = Focus::Chat;
        }
        true
    }

    /// The tab whose `×` is at this cell.
    fn close_target(&self, col: u16, row: u16) -> Option<Uuid> {
        self.close_rects
            .borrow()
            .iter()
            .find(|(r, _)| col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height)
            .map(|(_, sid)| *sid)
    }

    /// Close one tab, whether it is on screen or behind the active one.
    fn close_tab_id(&mut self, sid: Uuid) -> bool {
        if sid == self.session.id {
            return self.close_tab();
        }
        if self
            .hidden
            .get(&sid)
            .is_some_and(|t| t.busy || t.pending_approval.is_some())
        {
            self.push("error", "Block close: finish or cancel that turn first");
            return false;
        }
        let Some(pos) = self.tabs.iter().position(|s| s.id == sid) else {
            return false;
        };
        let removed = self.tabs.remove(pos);
        self.remember_closed(removed);
        self.hidden.remove(&sid);
        true
    }

    fn remember_closed(&mut self, session: Session) {
        self.closed_tabs.push(session);
        if self.closed_tabs.len() > 25 {
            self.closed_tabs.remove(0);
        }
    }

    fn close_tab(&mut self) -> bool {
        if self.busy || self.pending_approval.is_some() {
            self.push("error", "Block close: finish or cancel this turn first");
            return false;
        }
        if self.tabs.len() <= 1 {
            self.push("cmd", "last tab kept open");
            return false;
        }
        let pos = self
            .tabs
            .iter()
            .position(|s| s.id == self.session.id)
            .unwrap_or(0);
        let removed = self.tabs.remove(pos);
        self.remember_closed(removed.clone());
        let next_id = self.tabs[pos.min(self.tabs.len() - 1)].id;
        if !self.switch_to(next_id) {
            self.pending_reload = true;
        }
        self.hidden.remove(&removed.id);
        true
    }

    fn open_dialog(&mut self, d: Dialog, query: &str) {
        self.dialog = d;
        self.dialog_query = query.to_string();
        self.dialog_index = 0;
        self.dialog_scroll = 0;
        self.picker_search_focus = true;
        self.approval_open = false;
    }

    fn close_dialog(&mut self) {
        self.dialog = Dialog::None;
        self.dialog_query.clear();
        self.connect_target = None;
        self.route_for = None;
    }

    async fn apply_dialog_pick(&mut self) {
        match self.dialog {
            Dialog::Models => {
                let rows = self.model_rows();
                if let Some((provider, model)) =
                    crate::picker::selected_route(&rows, self.dialog_index)
                {
                    if self.route_for.is_some() {
                        self.set_route_model(provider, model);
                    } else if self.models_for_editor {
                        self.models_for_editor = false;
                        self.open_model_editor(provider, model);
                    } else if self.models_for_default {
                        self.config.ui.overrides.default_provider = Some(provider.clone());
                        self.config.ui.overrides.default_model =
                            Some(format!("{provider}/{model}"));
                        self.config.agent.default_model = format!("{provider}/{model}");
                        self.session.provider = provider.clone();
                        self.session.model = model.clone();
                        if let Err(e) = self.config.save(&self.paths) {
                            self.push("error", format!("Save failed · Retry: {e}"));
                        } else {
                            self.push(
                                "cmd",
                                format!("default model → {provider}/{model} · new sessions"),
                            );
                        }
                        self.models_for_default = false;
                    } else {
                        self.switch_route(&provider, &model).await;
                    }
                }
                // A choice may have opened another screen; leave that one up.
                if self.dialog == Dialog::Models {
                    self.close_dialog();
                }
            }
            Dialog::ConnectProvider => {
                let rows = self.connect_rows();
                if let Some((provider, _)) = crate::picker::selected_route(&rows, self.dialog_index)
                {
                    if provider == "__custom__" {
                        self.start_custom_endpoint();
                    } else {
                        let ready = self.agent.providers.ready_ids().contains(&provider);
                        self.connect_target = Some(provider.clone());
                        self.connect_add = !ready;
                        self.dialog_query.clear();
                        self.dialog_index = 0;
                        self.dialog_scroll = 0;
                        if ready
                            || hadal_core::provider::ACCOUNT_PROVIDERS.contains(&provider.as_str())
                            || crate::login::account_for(&provider).is_some()
                        {
                            self.account_target = Some(provider);
                            self.dialog = Dialog::Accounts;
                        } else {
                            self.dialog = Dialog::ConnectKey;
                        }
                    }
                }
            }
            Dialog::Accounts => {
                let rows = self.account_rows();
                if let Some((id, _)) = crate::picker::selected_route(&rows, self.dialog_index) {
                    let provider = self.account_target.clone().unwrap_or_default();
                    match id.as_str() {
                        "__add__" => {
                            self.connect_add = true;
                            self.connect_target = Some(provider);
                            self.dialog = Dialog::ConnectKey;
                            self.dialog_query.clear();
                            self.dialog_index = 0;
                        }
                        "__login__" => self.start_login(&provider).await,
                        "__logout__" => {
                            match hadal_core::oauth::chatgpt_sign_out() {
                                Ok(()) => {
                                    self.agent.providers.remove(&provider);
                                    self.push("cmd", "signed out of ChatGPT");
                                }
                                Err(e) => self.push("error", format!("could not sign out: {e}")),
                            }
                            self.account_target = None;
                            self.close_dialog();
                        }
                        "__models__" => {
                            self.dialog = Dialog::Models;
                            self.dialog_query = format!("{provider}/");
                            self.dialog_index = 0;
                            self.dialog_scroll = 0;
                            let rows = self.model_rows();
                            self.dialog_index = crate::picker::first_selectable(&rows);
                        }
                        account_id => match crate::creds::set_active(&provider, account_id) {
                            Ok(()) => {
                                if let Err(e) = self.agent.reload_provider(&provider) {
                                    self.push(
                                        "error",
                                        format!("account selected but provider failed: {e}"),
                                    );
                                } else {
                                    self.refresh_models(vec![provider.clone()]);
                                }
                                self.push("cmd", format!("{provider} account activated"));
                                self.account_target = None;
                                self.close_dialog();
                            }
                            Err(e) => {
                                self.push("error", format!("could not activate account: {e}"))
                            }
                        },
                    }
                }
            }
            Dialog::Delegate => self.pick_delegate(),
            Dialog::Mcp => self.pick_mcp(),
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
        // What the command says should be on screen.
        self.follow_bottom = true;
        let text = action.to_string();
        match text.as_str() {
            "/models" => {
                self.open_dialog(Dialog::Models, "");
                let rows = self.model_rows();
                if let Some(pos) = rows.iter().position(|r| r.current && r.selectable()) {
                    self.dialog_index = pos;
                    self.dialog_scroll = pos.saturating_sub(2);
                } else {
                    self.dialog_index = crate::picker::first_selectable(&rows);
                }
            }
            "/effort" => {
                if self.model_meta().supports_effort == Some(true) {
                    self.effort_open = true;
                    self.effort_highlight = self
                        .effort_levels()
                        .iter()
                        .position(|e| *e == self.session.effort)
                        .unwrap_or(0);
                } else {
                    self.push(
                        "cmd",
                        format!(
                            "effort Auto — not supported by {}/{}",
                            self.session.provider, self.session.model
                        ),
                    );
                }
            }
            "/settings" => {
                self.start_settings();
            }
            "/dir" => {
                self.start_dir();
            }
            "/connect" => self.open_dialog(Dialog::ConnectProvider, ""),
            "/providers" => self.open_dialog(Dialog::ConnectProvider, ""),
            "/delegate" => self.open_delegate(),
            "/mcp" => self.open_mcp(),
            "/goal" => {
                let cur = self.session.system_extra.clone();
                self.open_dialog(Dialog::Goal, &cur);
            }
            "/thinking" => {
                self.show_thinking = !self.show_thinking;
                for i in 0..self.lines.len() {
                    if self.lines[i].kind == "thinking" {
                        self.lines[i].expanded = self.show_thinking;
                        // Showing it means opening the work it is folded into.
                        if self.show_thinking && self.lines[i].hidden {
                            self.open_work(i);
                        }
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
                    self.open_tab(sess.clone());
                    if !self.switch_to(sess.id) {
                        self.pending_reload = true;
                    }
                    self.sessions = self.agent.store.list_sessions(50).await.unwrap_or_default();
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
                        "provider/model: {}/{} · effort: {} · approval: {} · session {} · dir {} · thinking: {}",
                        self.session.provider,
                        self.session.model,
                        self.session.effort.label(),
                        self.mode().label(),
                        short_id(&self.session.id),
                        display_path(&self.cwd),
                        if self.show_thinking { "shown" } else { "collapsed" }
                    ),
                );
                let files = hadal_core::instructions::find(&self.cwd);
                if !files.is_empty() {
                    let names: Vec<_> = files
                        .into_iter()
                        .map(|f| display_path(&strip_verbatim(f)))
                        .collect();
                    self.push(
                        "cmd",
                        format!(
                            "instructions here, read with a chat's first message: {}",
                            names.join(", ")
                        ),
                    );
                }
            }
            "/backup" => {
                let stamp = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let dir = self.paths.home.join("backups");
                let out = dir.join(format!("hadal-{stamp}.db"));
                let _ = std::fs::create_dir_all(&dir);
                match SqliteStore::open(&self.paths.db_file) {
                    Ok(store) => match store.backup(&out).await {
                        Ok(()) => self.push("cmd", format!("backup: {}", out.display())),
                        Err(e) => self.push("error", format!("backup failed: {e}")),
                    },
                    Err(e) => self.push("error", format!("backup failed: {e}")),
                }
            }
            "/doctor" => {
                let (provider, model) = &self.agent.default_route;
                let mut out = vec![
                    format!("hadal {}", env!("CARGO_PKG_VERSION")),
                    format!("home:      {}", self.paths.home.display()),
                    format!("config:    {}", self.paths.config_file.display()),
                    format!("db:        {}", self.paths.db_file.display()),
                    format!("workspace: {}", self.agent.ctx.workspace.display()),
                    format!("route:     {provider}/{model}"),
                    format!(
                        "providers: {} connected",
                        self.agent.providers.ready_ids().len()
                    ),
                ];
                if let Some(skills) = &self.agent.ctx.skills {
                    out.push(format!("skills:    {}", skills.len()));
                }
                let mut failed = None;
                match SqliteStore::open(&self.paths.db_file) {
                    Ok(store) => out.push(format!(
                        "sqlite fts5: {}",
                        if store.fts_enabled() { "yes" } else { "no" }
                    )),
                    Err(e) => failed = Some(format!("database: {e}")),
                }
                self.push("cmd", out.join("\n"));
                if let Some(e) = failed {
                    self.push("error", e);
                }
            }
            "/update" => self.start_update(false),
            "/quit" | "/exit" => {
                self.quit = true;
            }
            "/help" => {
                let mut out = vec!["commands (Ctrl+P opens this list anywhere):".into()];
                out.extend(COMMANDS.iter().map(|(c, d)| format!("  {c:<12} {d}")));
                out.push(
                    "keys: Ctrl+P palette · F2 models · ↑↓ earlier messages · PgUp/PgDn scroll · Alt+Enter new line".into(),
                );
                out.push("tabs: Ctrl+Tab next · × or Ctrl+W close · Ctrl+Shift+T restore".into());
                self.push("cmd", out.join("\n"));
                self.show_last_from_top();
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
                self.prefs.remember(provider, model);
                self.prefs_rev = self.prefs_rev.wrapping_add(1);
                save_ui_prefs(&self.paths, &self.prefs);
                self.pending_reload = true;
                self.refresh_model_budgets();
                self.push("cmd", format!("model → {provider}/{model}"));
            }
            Err(e) => self.push("error", format!("could not switch model: {e}")),
        }
    }

    /// Resolve the chosen model's context window and whether it accepts an
    /// effort field. Unknown capability means the chip reads Auto.
    fn model_meta(&self) -> hadal_core::provider::ResolvedModel {
        self.agent
            .providers
            .model_meta(&self.session.provider, &self.session.model)
    }

    fn refresh_model_budgets(&mut self) {
        if let Some(w) = self.model_meta().context_window {
            self.ctx_window = w;
        }
        if self.model_meta().supports_effort != Some(true) && self.session.effort != Effort::Auto {
            self.session.effort = Effort::Auto;
            let sid = self.session.id;
            let store = self.agent.store.clone();
            tokio::spawn(async move {
                let _ = store.set_session_effort(sid, Effort::Auto).await;
            });
        }
    }

    async fn change_dir(&mut self, raw: &str) {
        let mut text = raw.trim();
        // One matching quote pair, then whitespace is data.
        if text.len() >= 2
            && ((text.starts_with('"') && text.ends_with('"'))
                || (text.starts_with('\'') && text.ends_with('\'')))
        {
            text = &text[1..text.len() - 1];
        }
        if text.trim().is_empty() {
            self.push("error", "Directory is required");
            return;
        }
        let expanded = hadal_core::config::expand_tilde(text.trim());
        let candidate = if expanded.is_absolute() {
            expanded
        } else {
            self.cwd.join(expanded)
        };
        let resolved = match std::fs::canonicalize(&candidate) {
            Ok(p) => strip_verbatim(p),
            Err(_) => {
                self.push("error", format!("Directory not found: {}", text.trim()));
                return;
            }
        };
        if !resolved.is_dir() {
            self.push("error", format!("Not a directory: {}", text.trim()));
            return;
        }
        if std::fs::read_dir(&resolved).is_err() {
            self.push("error", format!("Access denied: {}", text.trim()));
            return;
        }
        if self.busy {
            self.push("error", "Finish or cancel this turn first");
            return;
        }
        self.cwd = resolved.clone();
        self.session.directory = resolved.to_string_lossy().to_string();
        let _ = self
            .agent
            .set_session_directory(self.session.id, &self.session.directory)
            .await;
        self.prefs
            .recent_dirs
            .retain(|d| d != &self.session.directory);
        self.prefs
            .recent_dirs
            .insert(0, self.session.directory.clone());
        self.prefs.recent_dirs.truncate(10);
        save_ui_prefs(&self.paths, &self.prefs);
        let ws = resolved.clone();
        self.git_branch = tokio::task::spawn_blocking(move || git_branch_of(&ws))
            .await
            .ok()
            .flatten();
        self.push("cmd", format!("directory → {}", display_path(&resolved)));
    }

    fn open_model_editor(&mut self, provider: String, model: String) {
        let return_to = Some(self.dialog);
        self.editor = EditorState {
            provider,
            model,
            row: 0,
            edit: None,
            error: None,
            return_to,
        };
        self.dialog = Dialog::ModelEditor;
    }

    fn editor_rows(&self) -> Vec<crate::picker::Row> {
        use crate::picker::Row;
        let meta = self
            .agent
            .providers
            .model_meta(&self.editor.provider, &self.editor.model);
        let detected = &meta.detected;
        let over = &meta.overrides;
        let source = |is_override: bool| {
            if is_override {
                "Set by you"
            } else {
                "Detected"
            }
        };
        let mut out = Vec::new();
        out.push(Row::heading(format!(
            "{} / {}",
            display_provider(&self.config, &self.editor.provider),
            self.editor.model
        )));
        let ctx = match meta.context_window {
            Some(v) => format!(
                "{} · {}",
                fmt_tokens(v),
                source(over.context_window.is_some())
            ),
            None => "Unknown".into(),
        };
        let ctx_detail = detected
            .context_window
            .map(|v| format!("Detected {}", fmt_tokens(v)))
            .unwrap_or_default();
        let mut row = Row::item(
            "Context window",
            format!("{ctx}   {ctx_detail}"),
            (String::new(), "context_window".into()),
            false,
        );
        row.enabled = true;
        out.push(row);
        let max = match meta.max_output_tokens {
            Some(v) => format!(
                "{} · {}",
                fmt_tokens(v as u64),
                source(over.max_output_tokens.is_some())
            ),
            None => "Unknown".into(),
        };
        out.push(Row::item(
            "Max output",
            max,
            (String::new(), "max_output_tokens".into()),
            false,
        ));
        let cap = |resolved: Option<bool>, d: Option<bool>, o: Option<bool>| match resolved {
            Some(v) => format!("{} · {}", if v { "Yes" } else { "No" }, source(o.is_some())),
            None => {
                let _ = d;
                "Unknown".into()
            }
        };
        out.push(Row::item(
            "Vision / images",
            cap(
                meta.supports_vision,
                detected.supports_vision,
                over.supports_vision,
            ),
            (String::new(), "supports_vision".into()),
            false,
        ));
        out.push(Row::item(
            "Tool calls",
            cap(
                meta.supports_tools,
                detected.supports_tools,
                over.supports_tools,
            ),
            (String::new(), "supports_tools".into()),
            false,
        ));
        out.push(Row::item(
            "Reasoning effort",
            cap(
                meta.supports_effort,
                detected.supports_effort,
                over.supports_effort,
            ),
            (String::new(), "supports_effort".into()),
            false,
        ));
        if let Some(err) = &self.editor.error {
            out.push(Row::note(err.clone()));
        }
        out
    }

    fn editor_commit(&mut self) {
        let Some((field, text)) = self.editor.edit.clone() else {
            return;
        };
        let value = text.trim().replace(',', "").parse::<u64>();
        let Ok(value) = value else {
            self.editor.error = Some("Enter a positive whole token count".into());
            return;
        };
        if value == 0 {
            self.editor.error = Some("Enter a positive whole token count".into());
            return;
        }
        if field == "max_output_tokens" {
            let meta = self
                .agent
                .providers
                .model_meta(&self.editor.provider, &self.editor.model);
            if let Some(ctx) = meta.context_window {
                if value > ctx {
                    self.editor.error = Some("Max output exceeds context".into());
                    return;
                }
            }
        }
        self.editor_set(&field, Some(value));
        self.editor.edit = None;
    }

    fn editor_set(&mut self, field: &str, value: Option<u64>) {
        let provider = self.editor.provider.clone();
        let model = self.editor.model.clone();
        let overrides = self
            .config
            .providers
            .entry(provider.clone())
            .or_default()
            .model_map
            .entry(model.clone())
            .or_default()
            .overrides
            .clone();
        let mut overrides = overrides;
        match field {
            "context_window" => overrides.context_window = value,
            "max_output_tokens" => overrides.max_output_tokens = value,
            "supports_vision" => overrides.supports_vision = value.map(|v| v != 0),
            "supports_tools" => overrides.supports_tools = value.map(|v| v != 0),
            "supports_effort" => overrides.supports_effort = value.map(|v| v != 0),
            _ => return,
        }
        if let Some(pc) = self.config.providers.get_mut(&provider) {
            let entry = pc.model_map.entry(model).or_default();
            entry.overrides = overrides;
        }
        match self.config.save(&self.paths) {
            Ok(()) => {
                self.agent.providers.set_config(self.config.clone());
                self.editor.error = None;
                self.push("cmd", "Saved");
                self.refresh_model_budgets();
            }
            Err(e) => self.editor.error = Some(format!("Save failed · Retry: {e}")),
        }
    }

    fn editor_toggle_bool(&mut self, field: &str) {
        let meta = self
            .agent
            .providers
            .model_meta(&self.editor.provider, &self.editor.model);
        let cur = match field {
            "supports_vision" => meta.supports_vision,
            "supports_tools" => meta.supports_tools,
            _ => meta.supports_effort,
        };
        let next = match cur {
            Some(true) => Some(0),
            Some(false) => None,
            None => Some(1),
        };
        self.editor_set(field, next);
    }

    fn editor_activate(&mut self) {
        let rows = self.editor_rows();
        let Some((_, field)) = rows.get(self.editor.row).and_then(|r| r.route.clone()) else {
            return;
        };
        match field.as_str() {
            "context_window" | "max_output_tokens" => {
                let meta = self
                    .agent
                    .providers
                    .model_meta(&self.editor.provider, &self.editor.model);
                let cur = if field == "context_window" {
                    meta.context_window
                } else {
                    meta.max_output_tokens.map(|v| v as u64)
                };
                self.editor.edit = Some((field, cur.map(|v| v.to_string()).unwrap_or_default()));
            }
            _ => self.editor_toggle_bool(&field),
        }
    }

    fn editor_reset(&mut self) {
        let rows = self.editor_rows();
        if let Some((_, field)) = rows.get(self.editor.row).and_then(|r| r.route.clone()) {
            self.editor_set(&field, None);
        }
    }

    fn start_settings(&mut self) {
        self.dialog = Dialog::Settings;
        self.settings_section = 0;
        self.settings_row = 0;
        self.settings_query.clear();
        self.settings_edit = None;
    }

    fn settings_sections(&self) -> &'static [&'static str] {
        &[
            "Appearance",
            "Model defaults",
            "Providers",
            "Sessions and tabs",
            "Tools and approvals",
            "Editor/input",
            "Advanced",
        ]
    }

    fn settings_rows(&self, section: usize) -> Vec<crate::picker::Row> {
        use crate::picker::Row;
        let keys: &[&str] = match section {
            0 => &["animations"],
            1 => &["default_provider", "default_model", "effort"],
            2 => &["open_connect", "custom_endpoint", "model_details"],
            3 => &["tabs", "show_unread"],
            4 => &[
                "approval_mode",
                "shell",
                "http",
                "step_limit",
                "command_timeout",
            ],
            5 => &["enter_to_send"],
            _ => &["workspace", "config_path", "data_dir"],
        };
        let q = self.settings_query.to_lowercase();
        let labels: std::collections::HashMap<&str, &str> = [
            ("animations", "Animations"),
            ("default_provider", "Default provider"),
            ("default_model", "Default model"),
            ("effort", "Effort"),
            ("open_connect", "Connect an integration"),
            ("custom_endpoint", "Custom endpoint"),
            ("model_details", "Model details"),
            ("tabs", "Tabs"),
            ("show_unread", "Show unread"),
            ("approval_mode", "Approval mode"),
            ("shell", "Shell"),
            ("http", "HTTP"),
            ("step_limit", "Step limit"),
            ("command_timeout", "Command timeout"),
            ("enter_to_send", "Enter to send"),
            ("workspace", "Workspace"),
            ("config_path", "Config path"),
            ("data_dir", "Data directory"),
        ]
        .into_iter()
        .collect();
        let mut out = Vec::new();
        for key in keys {
            let label = labels.get(key).copied().unwrap_or(key);
            if !q.is_empty()
                && !label.to_lowercase().contains(&q)
                && !section_name(self.settings_sections(), section)
                    .to_lowercase()
                    .contains(&q)
            {
                continue;
            }
            let (value, source) = self.settings_value(key);
            let detail = if source.is_empty() || source == "resolved" {
                value
            } else {
                format!("{value} · {source}")
            };
            out.push(Row::item(
                label.to_string(),
                detail,
                (section.to_string(), key.to_string()),
                false,
            ));
        }
        if out.is_empty() {
            out.push(Row::note("No settings found"));
        }
        if section == 6 {
            out.push(Row::note(
                "Images: ~1 context token per 750 pixels (estimate, provider billing differs)",
            ));
        }
        out
    }

    fn settings_value(&self, key: &str) -> (String, String) {
        let ui = &self.config.ui.overrides;
        match key {
            "animations" => (
                ui.animations.clone().unwrap_or_else(|| "On".into()),
                source(ui.animations.is_some()),
            ),
            "default_provider" => (
                self.session.provider.clone(),
                source(ui.default_provider.is_some()),
            ),
            "default_model" => (
                self.config.agent.default_model.clone(),
                source(ui.default_model.is_some()),
            ),
            "effort" => (
                ui.effort
                    .clone()
                    .map(|e| {
                        Effort::parse(&e)
                            .map(|x| x.label().to_string())
                            .unwrap_or(e)
                    })
                    .unwrap_or_else(|| "Auto".into()),
                source(ui.effort.is_some()),
            ),
            "tabs" => (
                ui.tabs.clone().unwrap_or_else(|| "Auto".into()),
                source(ui.tabs.is_some()),
            ),
            "show_unread" => (
                bool_label(ui.show_unread.unwrap_or(true)),
                source(ui.show_unread.is_some()),
            ),
            "approval_mode" => (
                self.mode().label().to_string(),
                source(ui.approval_mode.is_some()),
            ),
            "shell" => (bool_label(self.config.tools.shell_enabled), "Config".into()),
            "http" => (bool_label(self.config.tools.http_enabled), "Config".into()),
            "step_limit" => (
                format!("{} per message", self.config.agent.max_steps),
                "Config".into(),
            ),
            "command_timeout" => (
                format!("{}s", self.config.tools.command_timeout_secs),
                "Config".into(),
            ),
            "enter_to_send" => (
                bool_label(ui.enter_to_send.unwrap_or(true)),
                source(ui.enter_to_send.is_some()),
            ),
            "workspace" => (self.cwd.display().to_string(), "resolved".into()),
            "config_path" => (
                self.paths.config_file.display().to_string(),
                "resolved".into(),
            ),
            "data_dir" => (self.paths.home.display().to_string(), "resolved".into()),
            _ => (String::new(), String::new()),
        }
    }

    fn settings_cycle(&mut self, key: &str) {
        let effort_supported = self.model_meta().supports_effort == Some(true);
        let ui = &mut self.config.ui.overrides;
        match key {
            "animations" => {
                ui.animations = Some(cycle(&["On", "Off"], ui.animations.as_deref()));
            }
            "default_provider" => {
                self.models_for_default = true;
                self.open_dialog(Dialog::Models, "");
                return;
            }
            "default_model" => {
                self.models_for_default = true;
                self.open_dialog(Dialog::Models, "");
                return;
            }
            "effort" => {
                if !effort_supported {
                    self.push("error", "Effort is not supported by this model");
                    return;
                }
                let cur =
                    Effort::parse(ui.effort.as_deref().unwrap_or("auto")).unwrap_or(Effort::Auto);
                let next = match cur {
                    Effort::Auto => Effort::Off,
                    Effort::Off => Effort::Low,
                    Effort::Low => Effort::Medium,
                    Effort::Medium => Effort::High,
                    Effort::High => Effort::Max,
                    Effort::Max => Effort::Auto,
                };
                ui.effort = Some(next.key().to_string());
            }
            "tabs" => ui.tabs = Some(cycle(&["Auto", "On", "Off"], ui.tabs.as_deref())),
            "show_unread" => {
                ui.show_unread = Some(!ui.show_unread.unwrap_or(true));
            }
            "approval_mode" => {
                let next = match ui
                    .approval_mode
                    .as_deref()
                    .unwrap_or("ask")
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "smart" => ApprovalChoice::Full,
                    "full" => ApprovalChoice::Ask,
                    _ => ApprovalChoice::Smart,
                };
                ui.approval_mode = Some(next.label().to_string());
                self.set_mode(next);
            }
            "shell" => self.config.tools.shell_enabled = !self.config.tools.shell_enabled,
            "http" => self.config.tools.http_enabled = !self.config.tools.http_enabled,
            "step_limit" => {
                self.settings_edit =
                    Some((key.to_string(), self.config.agent.max_steps.to_string()));
                return;
            }
            "command_timeout" => {
                self.settings_edit = Some((
                    key.to_string(),
                    self.config.tools.command_timeout_secs.to_string(),
                ));
                return;
            }
            "enter_to_send" => {
                ui.enter_to_send = Some(!ui.enter_to_send.unwrap_or(true));
            }
            _ => return,
        }
        self.agent.tools.apply_config(&self.config.tools);
        if let Err(e) = self.config.save(&self.paths) {
            self.push("error", format!("Save failed · Retry: {e}"));
        } else {
            self.push("cmd", "Saved");
        }
    }

    fn settings_commit_edit(&mut self) {
        let Some((key, text)) = self.settings_edit.clone() else {
            return;
        };
        match (key.as_str(), text.trim().parse::<u32>()) {
            (_, Err(_) | Ok(0)) => self.push("error", "must be a whole number above zero"),
            ("step_limit", Ok(steps)) => {
                self.config.agent.max_steps = steps;
                self.save_limits();
            }
            ("command_timeout", Ok(secs)) => {
                self.config.tools.command_timeout_secs = secs.into();
                self.save_limits();
            }
            _ => {}
        }
        self.settings_edit = None;
    }

    /// Apply the step limit and command timeout from the next turn, and save.
    fn save_limits(&mut self) {
        self.agent.set_limits(
            self.config.agent.max_steps,
            self.config.tools.command_timeout_secs,
        );
        if let Err(e) = self.config.save(&self.paths) {
            self.push("error", format!("Save failed · Retry: {e}"));
        } else {
            self.push("cmd", "Saved");
        }
    }

    fn settings_reset(&mut self, key: &str) {
        let ui = &mut self.config.ui.overrides;
        match key {
            "animations" => ui.animations = None,
            "default_provider" => ui.default_provider = None,
            "default_model" => ui.default_model = None,
            "effort" => ui.effort = None,
            "tabs" => ui.tabs = None,
            "show_unread" => ui.show_unread = None,
            "approval_mode" => ui.approval_mode = None,
            "shell" => self.config.tools.shell_enabled = true,
            "http" => self.config.tools.http_enabled = true,
            "step_limit" => {
                self.config.agent.max_steps = hadal_core::config::AgentConfig::default().max_steps;
            }
            "command_timeout" => {
                self.config.tools.command_timeout_secs =
                    hadal_core::config::ToolsConfig::default().command_timeout_secs;
            }
            "enter_to_send" => ui.enter_to_send = None,
            _ => return,
        }
        self.agent.tools.apply_config(&self.config.tools);
        self.agent.set_limits(
            self.config.agent.max_steps,
            self.config.tools.command_timeout_secs,
        );
        if let Err(e) = self.config.save(&self.paths) {
            self.push("error", format!("Save failed · Retry: {e}"));
        } else {
            self.push("cmd", "Reset to default");
        }
    }

    fn settings_activate(&mut self, key: &str) {
        match key {
            "open_connect" => {
                self.dialog = Dialog::ConnectProvider;
                self.dialog_query.clear();
                self.dialog_index = 0;
            }
            "custom_endpoint" => self.start_custom_endpoint(),
            "model_details" => {
                self.models_for_default = false;
                self.models_for_editor = true;
                self.open_dialog(Dialog::Models, "");
            }
            "workspace" | "config_path" | "data_dir" => {
                self.push("cmd", "read-only resolved path");
            }
            _ => self.settings_cycle(key),
        }
    }

    fn start_dir(&mut self) {
        self.close_dialog();
        self.push("cmd", "directory — use /dir <path>");
    }

    fn start_custom_endpoint(&mut self) {
        let id = unique_provider_id(&self.config, "desk");
        self.wizard = WizardState {
            step: 0,
            provider_id: id,
            display_name: String::new(),
            focus: 0,
            ..Default::default()
        };
        self.dialog = Dialog::Wizard;
        self.dialog_query.clear();
    }

    fn wizard_base_url(&self) -> std::result::Result<String, String> {
        normalize_base_url(&self.wizard.base_url)
    }

    fn wizard_continue(&mut self) {
        match self.wizard.step {
            0 => {
                match self.wizard_base_url() {
                    Ok(url) => {
                        self.wizard.base_url = url;
                    }
                    Err(e) => {
                        self.wizard.error = Some(e);
                        return;
                    }
                }
                if !valid_provider_id(&self.wizard.provider_id) {
                    self.wizard.error = Some("Provider ID must match [a-z0-9][a-z0-9_-]*".into());
                    return;
                }
                if self.config.providers.contains_key(&self.wizard.provider_id) {
                    self.wizard.error = Some("Provider ID already in use".into());
                    return;
                }
                if !self.wizard.key.trim().is_empty() && key_over_remote_http(&self.wizard.base_url)
                {
                    self.wizard.error = Some("Use HTTPS for a remote endpoint with a key".into());
                    return;
                }
                if self.wizard.display_name.trim().is_empty() {
                    let host = host_label(&self.wizard.base_url);
                    self.wizard.display_name = host;
                }
                self.wizard.error = None;
                self.wizard.step = 1;
                self.wizard.focus = 0;
                // No reason to wait for a key press to ask for the models.
                self.wizard_fetch();
            }
            1 => self.wizard_fetch(),
            3 => self.wizard_save(),
            _ => {}
        }
    }

    fn wizard_fetch(&mut self) {
        let Ok(base) = self.wizard_base_url() else {
            self.wizard.fetch_error = Some("Enter a base URL with a host".into());
            return;
        };
        let pc = hadal_core::config::ProviderConfig {
            kind: hadal_core::config::ProviderKind::Openai,
            base_url: base.clone(),
            default_model: self.wizard.default_model.clone().unwrap_or_default(),
            models: self.wizard.all_models(),
            auth_mode: if self.wizard.key.trim().is_empty() {
                hadal_core::config::AuthMode::None
            } else {
                hadal_core::config::AuthMode::Stored
            },
            api_key: if self.wizard.key.trim().is_empty() {
                None
            } else {
                Some(self.wizard.key.clone())
            },
            ..Default::default()
        };
        let id = self.wizard.provider_id.clone();
        let provider = hadal_core::provider::build_provider(&id, &pc);
        let provider = match provider {
            Ok(p) => p,
            Err(e) => {
                self.wizard.fetch_error = Some(format!("Couldn’t reach server: {e}"));
                return;
            }
        };
        let (tx, rx) = mpsc::channel(1);
        tokio::spawn(async move {
            let result = provider.list_models().await.map_err(|e| e.to_string());
            let _ = tx.send(result).await;
        });
        self.wizard_rx = Some(rx);
        self.wizard.fetching = true;
        self.wizard.fetch_error = None;
    }

    async fn start_login(&mut self, provider: &str) {
        let Some(account) = crate::login::account_for(provider) else {
            return;
        };
        self.account_target = None;
        self.close_dialog();
        // Only one redirect listener at a time.
        if let Some(task) = self.login_task.take() {
            task.abort();
        }
        let login = match hadal_core::oauth::begin(account).await {
            Ok(login) => login,
            Err(e) => {
                self.push("error", format!("could not start sign-in: {e}"));
                return;
            }
        };
        self.push(
            "cmd",
            format!(
                "Opening your browser to sign in. If it does not open, visit:\n{}",
                login.url
            ),
        );
        crate::login::open_browser(&login.url);
        let provider = provider.to_string();
        let (tx, rx) = mpsc::channel(1);
        self.login_task = Some(tokio::spawn(async move {
            let result = crate::login::complete(login).await.map(|()| provider);
            let _ = tx.send(result).await;
        }));
        self.login_rx = Some(rx);
    }

    fn login_poll(&mut self) -> bool {
        let Some(result) = self.login_rx.as_mut().and_then(|rx| rx.try_recv().ok()) else {
            return false;
        };
        self.login_rx = None;
        let loaded = result.and_then(|provider| {
            self.agent
                .reload_provider(&provider)
                .map(|()| provider)
                .map_err(|e| e.to_string())
        });
        match loaded {
            Ok(provider) => {
                self.push(
                    "cmd",
                    format!(
                        "signed in to {} · pick a model with /models",
                        display_provider(&self.config, &provider)
                    ),
                );
                self.refresh_models(vec![provider]);
            }
            Err(e) => self.push("error", format!("sign-in failed: {e}")),
        }
        true
    }

    /// Put each waiting approval in front of its tab once that tab is free.
    fn offer_approvals(&mut self) -> bool {
        let mut shown = false;
        for _ in 0..self.approval_queue.len() {
            let Some(item) = self.approval_queue.pop_front() else {
                break;
            };
            // Nobody is waiting for the answer any more (the turn stopped).
            if item.reply.is_closed() {
                continue;
            }
            let sid = item.req.session_id;
            let slot = if sid == self.session.id {
                &mut self.pending_approval
            } else if let Some(session) = self.tabs.iter().find(|s| s.id == sid).cloned() {
                let tab = self
                    .hidden
                    .entry(sid)
                    .or_insert_with(|| TabUi::blank(session));
                tab.unread = true;
                &mut tab.pending_approval
            } else {
                continue;
            };
            if slot.is_none() {
                *slot = Some(item);
                shown = true;
            } else {
                self.approval_queue.push_back(item);
            }
        }
        shown
    }

    /// Fetch current model lists in the background. Ids that arrive while a
    /// fetch is running wait for the next one.
    fn refresh_models(&mut self, ids: Vec<String>) {
        self.models_wanted.extend(ids);
        if self.models_rx.is_some() || self.models_wanted.is_empty() {
            return;
        }
        let ids: Vec<String> = std::mem::take(&mut self.models_wanted)
            .into_iter()
            .collect();
        let registry = self.agent.providers.clone();
        let (tx, rx) = mpsc::channel(1);
        tokio::spawn(async move {
            let _ = tx.send(registry.refresh_models(&ids).await).await;
        });
        self.models_rx = Some(rx);
    }

    fn models_poll(&mut self) -> bool {
        let Some(mut rx) = self.models_rx.take() else {
            return false;
        };
        let report = match rx.try_recv() {
            Ok(report) => report,
            Err(mpsc::error::TryRecvError::Empty) => {
                self.models_rx = Some(rx);
                return false;
            }
            Err(mpsc::error::TryRecvError::Disconnected) => return true,
        };
        // Keep the highlighted model highlighted while rows move under it.
        let picking = self.dialog == Dialog::Models;
        let held = picking
            .then(|| self.model_rows())
            .filter(|rows| crate::picker::first_selectable(rows) != self.dialog_index)
            .and_then(|rows| crate::picker::selected_route(&rows, self.dialog_index));
        for (id, result) in report.into_iter() {
            match result {
                Ok(_) => self.models_errors.remove(&id),
                Err(error) => self.models_errors.insert(id, fetch_error_copy(&error)),
            };
        }
        self.models_rev = self.models_rev.wrapping_add(1);
        if picking {
            let rows = self.model_rows();
            self.dialog_index = held
                .and_then(|route| rows.iter().position(|r| r.route.as_ref() == Some(&route)))
                .unwrap_or_else(|| crate::picker::first_selectable(&rows));
        }
        self.refresh_models(Vec::new());
        true
    }

    fn wizard_poll(&mut self) -> bool {
        let mut changed = false;
        if let Some(rx) = self.wizard_rx.take() {
            let mut rx = rx;
            match rx.try_recv() {
                Ok(Ok(models)) => {
                    // Refetch keeps manual IDs, selections and overrides.
                    for m in models {
                        if !self.wizard.fetched.contains(&m) {
                            self.wizard.fetched.push(m);
                        }
                    }
                    self.wizard.fetching = false;
                    self.wizard.fetch_error = None;
                    self.wizard.step = 2;
                    self.wizard.focus = 0;
                    // A short list is what the server offers: take all of it.
                    if self.wizard.selected.is_empty() && self.wizard.fetched.len() <= 25 {
                        self.wizard.selected = self.wizard.fetched.clone();
                        self.wizard.default_model = self.wizard.selected.first().cloned();
                    }
                    // Land on "Review models" once something is selected.
                    self.wizard.row = usize::from(!self.wizard.selected.is_empty());
                    changed = true;
                }
                Ok(Err(e)) => {
                    self.wizard.fetching = false;
                    self.wizard.fetch_error = Some(fetch_error_copy(&e));
                    changed = true;
                }
                Err(mpsc::error::TryRecvError::Empty) => {
                    self.wizard_rx = Some(rx);
                }
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    self.wizard.fetching = false;
                }
            }
        }
        if let Some(rx) = self.wizard_test_rx.take() {
            let mut rx = rx;
            match rx.try_recv() {
                Ok(Ok(model)) => {
                    self.wizard.tested = Some(format!("Test passed · {model}"));
                    changed = true;
                }
                Ok(Err(reason)) => {
                    self.wizard.tested = Some(format!("Test failed · {reason}"));
                    changed = true;
                }
                Err(mpsc::error::TryRecvError::Empty) => {
                    self.wizard_test_rx = Some(rx);
                }
                Err(mpsc::error::TryRecvError::Disconnected) => {}
            }
        }
        changed
    }

    fn wizard_choose_rows(&self) -> Vec<crate::picker::Row> {
        use crate::picker::Row;
        let q = self.wizard.filter.to_lowercase();
        let mut out = Vec::new();
        out.push(Row::item(
            "Enter model ID",
            "add manually",
            ("__manual__".into(), String::new()),
            false,
        ));
        out.push(Row::item(
            "Review models",
            format!("{} selected", self.wizard.selected_count()),
            ("__review__".into(), String::new()),
            false,
        ));
        let models = self.wizard.all_models();
        let shown: Vec<String> = models
            .into_iter()
            .filter(|m| q.is_empty() || m.to_lowercase().contains(&q))
            .collect();
        if shown.is_empty() {
            out.push(Row::note("Choose or add a model"));
        } else {
            out.push(Row::item(
                "Select all shown",
                "toggle visible",
                ("__all__".into(), String::new()),
                false,
            ));
            for m in shown {
                let checked = self.wizard.selected.contains(&m);
                let mut row = Row::item(
                    format!("[{}] {m}", if checked { "x" } else { " " }),
                    if checked { "selected" } else { "" },
                    ("__model__".into(), m.clone()),
                    checked,
                );
                row.starred = checked;
                out.push(row);
            }
        }
        out
    }

    fn wizard_toggle_model(&mut self, model: &str) {
        if let Some(pos) = self.wizard.selected.iter().position(|m| m == model) {
            self.wizard.selected.remove(pos);
        } else {
            self.wizard.selected.push(model.to_string());
        }
        if self.wizard.selected.is_empty() {
            self.wizard.default_model = None;
        } else if self
            .wizard
            .default_model
            .as_ref()
            .map(|d| !self.wizard.selected.contains(d))
            .unwrap_or(true)
        {
            self.wizard.default_model = self.wizard.selected.first().cloned();
        }
    }

    fn wizard_review_rows(&self) -> Vec<crate::picker::Row> {
        use crate::picker::Row;
        let mut out = Vec::new();
        out.push(Row::item(
            "Save",
            "write config + key",
            ("__save__".into(), String::new()),
            false,
        ));
        out.push(Row::item(
            "Test route",
            "one short request",
            ("__test__".into(), String::new()),
            false,
        ));
        out.push(Row::item(
            "Back to models",
            "",
            ("__back__".into(), String::new()),
            false,
        ));
        out.push(Row::heading("Models"));
        for m in &self.wizard.selected {
            let default = self.wizard.default_model.as_deref() == Some(m.as_str());
            out.push(Row::item(
                m.clone(),
                if default { "Default model" } else { "" },
                ("__default__".into(), m.clone()),
                default,
            ));
        }
        if self.wizard.tested.is_some() {
            out.push(Row::note(self.wizard.tested.clone().unwrap_or_default()));
        }
        out
    }

    fn wizard_save(&mut self) {
        let Ok(base) = self.wizard_base_url() else {
            self.wizard.error = Some("Enter a base URL with a host".into());
            return;
        };
        if self.wizard.selected.is_empty() {
            self.wizard.error = Some("Choose or add a model".into());
            return;
        }
        if !self.wizard.key.trim().is_empty() && key_over_remote_http(&self.wizard.base_url) {
            self.wizard.error = Some("Use HTTPS for a remote endpoint with a key".into());
            return;
        }
        let id = self.wizard.provider_id.clone();
        let key = self.wizard.key.trim().to_string();
        let auth_mode = if key.is_empty() {
            hadal_core::config::AuthMode::None
        } else {
            hadal_core::config::AuthMode::Stored
        };
        let default_model = self
            .wizard
            .default_model
            .clone()
            .filter(|d| self.wizard.selected.contains(d))
            .unwrap_or_else(|| self.wizard.selected[0].clone());
        let mut model_map = std::collections::BTreeMap::new();
        for m in &self.wizard.selected {
            model_map.insert(
                m.clone(),
                hadal_core::config::ModelEntry {
                    manual: self.wizard.manual.contains(m),
                    ..Default::default()
                },
            );
        }
        let pc = hadal_core::config::ProviderConfig {
            kind: hadal_core::config::ProviderKind::Openai,
            custom: true,
            display_name: self.wizard.display_name.trim().to_string(),
            auth_mode,
            model_map,
            base_url: base,
            default_model: default_model.clone(),
            models: self.wizard.selected.clone(),
            ..Default::default()
        };
        if !key.is_empty() {
            if let Err(e) = crate::creds::add_account(&id, "Wizard", &key) {
                self.wizard.error = Some(format!("Couldn’t save · Retry: {e}"));
                return;
            }
        }
        self.config.providers.insert(id.clone(), pc);
        if let Err(e) = self.config.save(&self.paths) {
            self.wizard.error = Some(format!("Couldn’t save · Retry: {e}"));
            return;
        }
        if let Err(e) = self.agent.providers.install_from_config(&self.config, &id) {
            self.wizard.error = Some(format!("Couldn’t load provider · {e}"));
            return;
        }
        let tested = self
            .wizard
            .tested
            .as_deref()
            .filter(|t| t.starts_with("Test passed"))
            .map(|_| format!(" · tested {}", default_model))
            .unwrap_or_default();
        self.push("cmd", format!("Saved{tested}"));
        self.dialog = Dialog::Models;
        self.models_for_default = false;
        self.dialog_query = format!("{id}/");
        self.dialog_index = 0;
        let rows = self.model_rows();
        self.dialog_index = crate::picker::first_selectable(&rows);
    }

    fn wizard_test(&mut self) {
        let Ok(base) = self.wizard_base_url() else {
            return;
        };
        let model = self
            .wizard
            .default_model
            .clone()
            .or_else(|| self.wizard.selected.first().cloned())
            .unwrap_or_default();
        if model.is_empty() {
            return;
        }
        let pc = hadal_core::config::ProviderConfig {
            kind: hadal_core::config::ProviderKind::Openai,
            base_url: base,
            default_model: model.clone(),
            auth_mode: if self.wizard.key.trim().is_empty() {
                hadal_core::config::AuthMode::None
            } else {
                hadal_core::config::AuthMode::Stored
            },
            api_key: if self.wizard.key.trim().is_empty() {
                None
            } else {
                Some(self.wizard.key.clone())
            },
            ..Default::default()
        };
        let id = self.wizard.provider_id.clone();
        let provider = match hadal_core::provider::build_provider(&id, &pc) {
            Ok(p) => p,
            Err(e) => {
                self.wizard.tested = Some(format!("Test failed · {e}"));
                return;
            }
        };
        let (tx, rx) = mpsc::channel(1);
        tokio::spawn(async move {
            let req = hadal_core::model::ChatRequest {
                model,
                messages: vec![hadal_core::model::ChatMessage::user("Reply OK")],
                tools: Vec::new(),
                temperature: None,
                max_tokens: Some(8),
                cache_hint: false,
                reasoning_effort: None,
                local_agent: None,
            };
            let (dtx, mut drx) = mpsc::channel(16);
            let drain = tokio::spawn(async move { while drx.recv().await.is_some() {} });
            let result = match provider.stream_chat(req, dtx).await {
                Ok(o) if !o.content.trim().is_empty() => Ok(o.model),
                Ok(_) => Err("empty reply".to_string()),
                Err(e) => Err(e.to_string()),
            };
            let _ = drain.await;
            let _ = tx.send(result).await;
        });
        self.wizard_test_rx = Some(rx);
    }

    /// True only while work is in flight. Idle screens therefore produce no
    /// once-a-second redraws; a stable label needs no clock.
    fn needs_tick(&self) -> bool {
        self.busy || self.turn_started.is_some() || self.pending_approval.is_some()
    }

    /// Everything on screen that depends on where the mouse is.
    fn hover_state(&self) -> impl PartialEq + use<> {
        (
            (self.hover_ctx, self.hover_model, self.hover_effort),
            (self.hover_plus, self.hover_close, self.hover_session),
            (self.approval_highlight, self.effort_highlight),
        )
    }

    fn mode(&self) -> ApprovalChoice {
        *self.mode_handle.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_mode(&mut self, m: ApprovalChoice) {
        *self.mode_handle.lock().unwrap_or_else(|e| e.into_inner()) = m;
        self.push("system", format!("approval mode → {}", m.label()));
    }

    /// Total wrapped rows minus one pane of context, in rows.
    fn chat_max_scroll(&self) -> u16 {
        let total = self.wrap_cache.borrow().total;
        let view = self.body_view_rows.get().max(1) as u32;
        total.saturating_sub(view).min(u16::MAX as u32) as u16
    }

    /// Move within the wrapped transcript. Following stops the moment the user
    /// scrolls away from the bottom and resumes when they reach it again.
    fn scroll_chat(&mut self, delta: isize) {
        let max = self.chat_max_scroll();
        let cur = self.chat_scroll.get().min(max) as isize;
        let next = (cur + delta).clamp(0, max as isize) as u16;
        self.scroll = next;
        self.chat_scroll.set(next);
        self.follow_bottom = next >= max;
    }

    /// Start reading the latest entry at its first line when it is taller than
    /// the pane.
    fn show_last_from_top(&mut self) {
        let mut cache = self.wrap_cache.borrow_mut();
        let total = cache.sync(&self.lines, self.body_width.get(), self.show_thinking);
        let last = cache.heights.last().copied().unwrap_or(0);
        if last > self.body_view_rows.get() as u32 {
            self.follow_bottom = false;
            self.scroll = (total - last).min(u16::MAX as u32) as u16;
        }
    }

    fn scroll_chat_page(&mut self, dir: isize) {
        let page = self.body_view_rows.get().saturating_sub(2).max(4) as isize;
        self.scroll_chat(dir * page);
    }

    fn push(&mut self, kind: &'static str, text: impl Into<String>) {
        let text = text.into();
        match kind {
            "user" | "assistant" | "tool-result" | "tool-error" => {
                self.ctx_chars += text.len() as u64;
            }
            _ => {}
        }
        let mut line = TurnLine::new(kind, text);
        let step = work::is_step(kind);
        if step {
            line.expanded = kind == "thinking" && self.show_thinking;
            match self.work_of(self.lines.len()) {
                Some(work) => line.hidden = !self.lines[work].expanded,
                None => {
                    self.lines.push_back(TurnLine::new("work", ""));
                    line.hidden = true;
                }
            }
        }
        let open = line.expanded && line.hidden;
        self.lines.push_back(line);
        if step {
            let last = self.lines.len() - 1;
            if open {
                self.open_work(last);
            }
            if let Some(work) = self.work_of(last) {
                let steps = self.lines.range(work + 1..).map(|l| (l.kind, &*l.text));
                self.lines[work].text = work::summary(steps);
            }
        }
        while self.lines.len() > 4000 || self.lines.front().is_some_and(|l| l.hidden) {
            self.lines.pop_front();
            self.wrap_cache.borrow_mut().clear();
        }
        // Bottom anchoring is derived from wrapped heights at draw time, so a
        // growing tail stays on screen without touching the manual scroll.
    }

    /// The "work" line that a step at `i`, or one about to go there, is under.
    fn work_of(&self, i: usize) -> Option<usize> {
        let above = self.lines.range(..i).rev();
        let steps = above.take_while(|l| work::is_step(l.kind)).count();
        let work = i.checked_sub(steps + 1)?;
        (self.lines[work].kind == "work").then_some(work)
    }

    /// Open the work that the step at `i` is folded into.
    fn open_work(&mut self, i: usize) {
        if let Some(work) = self.work_of(i) {
            self.fold_work(work, true);
        }
    }

    fn fold_work(&mut self, work: usize, open: bool) {
        self.lines[work].expanded = open;
        let steps = self.lines.range_mut(work + 1..);
        for step in steps.take_while(|l| work::is_step(l.kind)) {
            step.hidden = !open;
        }
    }

    /// Open or close the block at `i`, keeping what was clicked where it is.
    fn toggle_block(&mut self, i: usize) {
        let Some(line) = self.lines.get(i).filter(|l| l.collapsible()) else {
            return;
        };
        let open = !line.expanded;
        if line.kind == "work" {
            self.fold_work(i, open);
            // With one thing inside, opening the work shows it at once.
            let end = (i + 1..self.lines.len())
                .find(|n| !work::is_step(self.lines[*n].kind))
                .unwrap_or(self.lines.len());
            let mut inside = (i + 1..end).filter(|n| self.lines[*n].collapsible());
            if let (Some(only), None) = (inside.next(), inside.next()) {
                self.lines[only].expanded = open;
            }
        } else {
            self.lines[i].expanded = open;
        }
        let width = self.body_width.get();
        self.wrap_cache
            .borrow_mut()
            .sync(&self.lines, width, self.show_thinking);
        self.scroll_chat(0);
    }

    /// Whether Enter sends and Alt+Enter starts a new line, or the reverse.
    fn enter_sends(&self) -> bool {
        self.config.ui.overrides.enter_to_send != Some(false)
    }

    /// The up or down arrow in the message box: move between its rows, then
    /// through earlier messages. Without any, the chat scrolls.
    async fn arrow(&mut self, up: bool) {
        if self.recall.at.is_none() {
            let rows = input::wrap(&self.input, input::text_width(self.editor_width.get()));
            if let Some(cursor) = input::step(&rows, self.cursor, up) {
                self.cursor = cursor;
                return;
            }
            if up {
                let waiting = self.queued.iter().rev().flatten();
                let waiting = waiting.filter(|(kind, _)| *kind == "user");
                let mut prompts: Vec<_> = waiting.map(|(_, text)| text.clone()).collect();
                prompts.extend(
                    self.agent
                        .store
                        .recent_prompts(200)
                        .await
                        .unwrap_or_default(),
                );
                self.recall.begin(prompts, &self.input);
            }
        }
        let text = if up {
            self.recall.older()
        } else {
            self.recall.newer()
        };
        match text {
            Some(text) => {
                self.cursor = text.chars().count();
                self.input = text;
            }
            None if self.recall.at.is_none() => self.scroll_chat(if up { -1 } else { 1 }),
            None => {}
        }
    }

    fn animated(&self) -> bool {
        self.config.ui.overrides.animations.as_deref() != Some("Off")
    }

    /// What the running turn is doing, for the line that moves under the chat.
    fn working_line(&self) -> Option<Line<'static>> {
        let elapsed = self.turn_started?.elapsed();
        let muted = Style::default().fg(palette::MUTED);
        let accent = Style::default().fg(palette::ACCENT);
        if self.pending_approval.is_some() {
            return Some(Line::from(vec![
                Span::styled("● ", accent),
                Span::styled("Waiting for your approval", accent),
            ]));
        }
        let animated = self.animated();
        let bubble = if animated {
            work::bubble(elapsed)
        } else {
            "●"
        };
        let call = self.lines.iter().rev().find(|l| l.kind == "tool");
        let doing = match (self.status.as_str(), call) {
            ("tool", Some(call)) => work::doing(&call.text),
            ("streaming", _) => "Writing".into(),
            _ if !animated => "Working".into(),
            _ => {
                let asked = self.lines.iter().filter(|l| l.kind == "user").count();
                let seed = self.session.id.as_u128() as usize % 97 + asked * 5;
                work::word(elapsed, seed).to_string()
            }
        };
        Some(Line::from(vec![
            Span::styled(format!("{bubble} "), accent),
            Span::styled(format!("{doing}…"), accent),
            Span::styled(format!("  {} · esc to stop", work::clock(elapsed)), muted),
        ]))
    }

    /// Show paths inside the workspace relative to it.
    fn short_paths(&self, text: &str) -> String {
        let workspace = &self.agent.ctx.workspace;
        let canonical = workspace
            .canonicalize()
            .unwrap_or_else(|_| workspace.clone());
        let mut out = text.to_string();
        for dir in [&canonical, workspace] {
            let dir = dir.display().to_string();
            let dir = dir.strip_prefix(r"\\?\").unwrap_or(&dir);
            out = out.replace(&format!("{dir}{}", std::path::MAIN_SEPARATOR), "");
        }
        out
    }

    async fn load_transcript(&mut self, session: &Session) -> Result<()> {
        self.lines.clear();
        self.ctx_chars = 0;
        self.follow_bottom = true;
        let msgs = self.agent.store.list_messages(session.id).await?;
        for m in msgs {
            match m.role {
                Role::User => {
                    if !m.content.trim().is_empty() {
                        self.push("user", m.content);
                    } else if m.attachments.is_empty() {
                        self.push("user", m.content);
                    }
                    for a in &m.attachments {
                        self.push("image", hadal_core::attachment::placeholder(a));
                    }
                }
                Role::Assistant => {
                    if !m.content.trim().is_empty() {
                        self.push("assistant", m.content);
                    }
                    for a in &m.attachments {
                        self.push("image", hadal_core::attachment::placeholder(a));
                    }
                    for call in m.tool_calls {
                        let args = serde_json::from_str(&call.arguments).unwrap_or_default();
                        self.push("tool", tool_line(&call.name, &args));
                    }
                }
                Role::Tool => {
                    let output = self.short_paths(&m.content);
                    self.push("tool-result", output);
                }
                Role::System => {}
            }
        }
        Ok(())
    }

    /// The model's own window, else the configured one, as the agent does.
    fn refresh_context_window(&mut self) {
        let window = self
            .model_meta()
            .context_window
            .unwrap_or(self.agent.config.context_window);
        if window > 0 {
            self.ctx_window = window;
        }
    }

    fn record_call(&mut self, usage: &hadal_core::model::Usage, ms: u64) {
        // A reply from the response cache used nothing.
        if usage.input_tokens == 0 && usage.output_tokens == 0 {
            return;
        }
        if usage.input_tokens > 0 {
            self.ctx_last = usage.input_tokens + usage.output_tokens;
        }
        if self.calls.len() == CALL_WINDOW {
            self.calls.pop_front();
        }
        self.calls.push_back(CallStat {
            input: usage.input_tokens,
            output: usage.output_tokens,
            cached: usage.cached_tokens,
            ms,
        });
    }

    /// Output tokens per second over the latest calls.
    fn avg_tps(&self) -> Option<f64> {
        tokens_per_second(self.calls.iter())
    }

    /// Share of the latest calls' prompts that came from the provider's cache.
    fn cache_hit_pct(&self) -> Option<f64> {
        let (cached, input) = self
            .calls
            .iter()
            .fold((0, 0), |(c, i), call| (c + call.cached, i + call.input));
        (input > 0).then(|| (cached as f64 / input as f64 * 100.0).min(100.0))
    }

    fn ctx_used_tokens(&self) -> u64 {
        if self.ctx_last > 0 {
            self.ctx_last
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

    /// The context part of the status bar, shorter on narrow screens.
    fn context_meter(&self, width: usize) -> Vec<Span<'static>> {
        let used = self.ctx_used_tokens();
        if used == 0 {
            return Vec::new();
        }
        let muted = Style::default().fg(palette::MUTED);
        let strong = if self.hover_ctx {
            Style::default()
                .fg(palette::TEXT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(palette::TEXT)
        };
        let pct = Span::styled(format!("{:.0}%", self.ctx_pct()), strong);
        if width < 70 {
            return vec![pct];
        }
        let cells = if width < 100 { 6 } else { 10 };
        let mut spans = usage_bar(self.ctx_pct(), cells);
        spans.push(Span::raw(" "));
        spans.push(pct);
        spans.push(Span::styled(
            format!(" {}/{}", fmt_tokens(used), fmt_tokens(self.ctx_window)),
            muted,
        ));
        spans
    }

    /// The latest calls' speed and cache use.
    fn call_meter(&self) -> String {
        let mut parts = Vec::new();
        if let Some(tps) = self.avg_tps() {
            parts.push(format!("{tps:.0} tok/s"));
        }
        if let Some(pct) = self.cache_hit_pct() {
            parts.push(format!("cache {pct:.0}%"));
        }
        parts.join(" · ")
    }

    fn stats_line(&self) -> String {
        let mut line = format!(
            "{} in · {} out · {} cached · context {} / {} ({:.0}%)",
            fmt_tokens(self.total_in),
            fmt_tokens(self.total_out),
            fmt_tokens(self.total_cached),
            fmt_tokens(self.ctx_used_tokens()),
            fmt_tokens(self.ctx_window),
            self.ctx_pct(),
        );
        let calls = self.call_meter();
        if !calls.is_empty() {
            line.push_str(&format!(" · last {}: {calls}", self.calls.len()));
        }
        format!("{line} · {}", self.status)
    }

    fn tabs_shown(&self) -> bool {
        match self.config.ui.overrides.tabs.as_deref() {
            Some("off") => false,
            Some("on") => true,
            _ => self.tabs.len() >= 2,
        }
    }

    fn draw(&mut self, frame: &mut Frame<'_>) {
        let area = frame.area();
        let editor_h = self.editor_height(area.width);
        let show_tabs = self.tabs_shown();
        let mut constraints = Vec::new();
        if show_tabs {
            // Tab strip, then one blank row so it never touches the header.
            constraints.push(Constraint::Length(1));
            constraints.push(Constraint::Length(1));
        }
        constraints.extend([
            Constraint::Length(1),
            Constraint::Min(6),
            Constraint::Length(1),
            Constraint::Length(editor_h),
            Constraint::Length(1),
            Constraint::Length(1),
        ]);
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints(constraints)
            .split(area);
        let mut i = 0;
        if area.height < 15 {
            // Short panes (a transient 100x11 console resize, tmux splits):
            // keep the header, one body row, one editor row and both status
            // rows. Normal layout below needs at least 15 rows.
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(1),
                    Constraint::Min(1),
                    Constraint::Length(1),
                    Constraint::Length(1),
                    Constraint::Length(1),
                ])
                .split(area);
            self.tab_rects.borrow_mut().clear();
            self.plus_rect.borrow_mut().take();
            self.close_rects.borrow_mut().clear();
            self.draw_header(frame, chunks[0]);
            if self.dialog == Dialog::None {
                self.draw_body(frame, chunks[1]);
            } else {
                frame.render_widget(ClearWidget, chunks[1]);
                self.block_rows.borrow_mut().clear();
            }
            self.draw_editor(frame, chunks[2]);
            self.draw_status(frame, chunks[3], chunks[4]);
            return;
        }
        if self.tabs_shown() {
            self.draw_tabs(frame, chunks[0]);
            i = 2;
        } else {
            self.tab_rects.borrow_mut().clear();
            self.plus_rect.borrow_mut().take();
            self.close_rects.borrow_mut().clear();
        }
        self.draw_header(frame, chunks[i]);
        if self.dialog == Dialog::None {
            self.draw_body(frame, chunks[i + 1]);
        } else {
            // Modal owns the screen: never leave transcript/splash under it.
            frame.render_widget(ClearWidget, chunks[i + 1]);
            self.block_rows.borrow_mut().clear();
            self.session_rects.borrow_mut().clear();
        }
        self.draw_completion(frame, chunks[i + 2]);
        self.draw_editor(frame, chunks[i + 3]);
        self.draw_status(frame, chunks[i + 4], chunks[i + 5]);
        if let Some(item) = &self.pending_approval {
            self.draw_approval(frame, area, item);
        }
        if self.approval_open && self.pending_approval.is_none() {
            self.draw_approval_menu(frame, area);
        }
        if self.effort_open {
            self.draw_effort_menu(frame, area);
        }
        if self.hover_ctx {
            self.draw_ctx_tooltip(frame, area);
        }
        self.draw_slash_menu(frame, chunks[i + 1]);
        if self.dialog != Dialog::None {
            self.draw_dialog(frame, area);
        }
    }

    fn draw_tabs(&self, frame: &mut Frame<'_>, area: Rect) {
        const PLUS: &str = " + ";
        const CLOSE: &str = "× ";
        let active_pos = self
            .tabs
            .iter()
            .position(|s| s.id == self.session.id)
            .unwrap_or(0);
        // The only tab cannot be closed, so it gets no `×`.
        let close_w = if self.tabs.len() > 1 {
            CLOSE.chars().count()
        } else {
            0
        };
        let text_of = |idx: usize, cap: usize| {
            let s = &self.tabs[idx];
            let title = if s.title.trim().is_empty() {
                "New chat"
            } else {
                s.title.as_str()
            };
            let label = format!("{} {title}", self.tab_badge(s.id));
            format!(" {} ", truncate(&label, cap.saturating_sub(2 + close_w)))
        };
        let width_of = |text: &str| Span::raw(text).width() + close_w;

        // Full titles if they fit; else the tabs behind shrink, and if that is
        // not enough either, the ones furthest from the active tab drop off.
        let avail = (area.width as usize).saturating_sub(PLUS.len());
        let mut texts: Vec<String> = (0..self.tabs.len()).map(|i| text_of(i, 22)).collect();
        if texts.iter().map(|t| width_of(t)).sum::<usize>() > avail {
            for (i, text) in texts.iter_mut().enumerate() {
                if i != active_pos {
                    *text = text_of(i, 12);
                }
            }
        }
        let (mut start, mut end) = (0usize, texts.len());
        let mut total: usize = texts.iter().map(|t| width_of(t)).sum();
        // Room for the ‹n and n› counters once anything is hidden.
        let room = if total > avail {
            avail.saturating_sub(8)
        } else {
            avail
        };
        while total > room && end > start + 1 {
            // Trim the longer side, so the active tab stays in the middle.
            if start < active_pos && active_pos - start >= end - 1 - active_pos {
                total -= width_of(&texts[start]);
                start += 1;
            } else if end > active_pos + 1 {
                end -= 1;
                total -= width_of(&texts[end]);
            } else {
                break;
            }
        }

        let mut spans: Vec<Span> = Vec::new();
        let mut x = area.x;
        if start > 0 {
            let left = format!("‹{start} ");
            x += Span::raw(left.as_str()).width() as u16;
            spans.push(Span::raw(left));
        }
        let mut rects = Vec::new();
        let mut closes = Vec::new();
        for (idx, text) in texts.iter().enumerate().take(end).skip(start) {
            let sid = self.tabs[idx].id;
            let style = if idx == active_pos {
                Style::default()
                    .fg(palette::ACCENT)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else {
                Style::default().fg(palette::MUTED)
            };
            let tw = Span::raw(text.as_str()).width() as u16;
            spans.push(Span::styled(text.clone(), style));
            let cell = |x, width| Rect {
                x,
                y: area.y,
                width,
                height: 1,
            };
            // The whole tab, `×` included; clicks try the `×` first.
            rects.push((cell(x, tw + close_w as u16), sid));
            x += tw;
            if close_w > 0 {
                let style = if self.hover_close == Some(sid) {
                    Style::default()
                        .fg(palette::TEXT)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(palette::MUTED)
                };
                spans.push(Span::styled(CLOSE, style));
                closes.push((cell(x, close_w as u16), sid));
                x += close_w as u16;
            }
        }
        let plus_style = if self.hover_plus {
            Style::default()
                .fg(palette::ACCENT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(palette::MUTED)
                .add_modifier(Modifier::BOLD)
        };
        spans.push(Span::styled(PLUS, plus_style));
        let plus_w = PLUS.len() as u16;
        *self.plus_rect.borrow_mut() = if x + plus_w <= area.x + area.width {
            Some(Rect {
                x,
                y: area.y,
                width: plus_w,
                height: 1,
            })
        } else {
            None
        };
        if end < texts.len() {
            spans.push(Span::raw(format!(" {}›", texts.len() - end)));
        }
        *self.tab_rects.borrow_mut() = rects;
        *self.close_rects.borrow_mut() = closes;
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
    }

    fn editor_height(&self, width: u16) -> u16 {
        let rows = input::wrap(&self.input, input::text_width(width)).len();
        (rows.min(5) + 2).max(3) as u16
    }

    fn draw_header(&self, frame: &mut Frame<'_>, area: Rect) {
        // The clock of a running turn is in the chat, on its working line.
        let right = self.status.clone();
        let chunks = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(20), Constraint::Length(28)])
            .split(area);
        let title = if self.session.title.trim().is_empty() {
            "New chat"
        } else {
            self.session.title.as_str()
        };
        let max = chunks[0].width as usize;
        // The tab strip already names the active session; do not repeat it.
        let tabs = self.tabs_shown();
        let left_text = if tabs {
            "🐡 hadal".to_string()
        } else {
            truncate(&format!("🐡 hadal  {title}"), max)
        };
        let mut left_spans = vec![Span::styled(
            "🐡 hadal",
            Style::default()
                .fg(palette::ACCENT)
                .add_modifier(Modifier::BOLD),
        )];
        if !tabs && left_text.chars().count() > "🐡 hadal".chars().count() {
            left_spans.push(Span::styled(
                format!("  {title}"),
                Style::default().fg(palette::MUTED),
            ));
        }
        if let Some(version) = &self.update_available {
            left_spans.push(Span::styled(
                format!("  ↑ {version} · /update"),
                Style::default().fg(palette::ACCENT),
            ));
        }
        frame.render_widget(Paragraph::new(Line::from(left_spans)), chunks[0]);
        frame.render_widget(
            Paragraph::new(Span::styled(right, Style::default().fg(palette::MUTED)))
                .alignment(Alignment::Right),
            chunks[1],
        );
    }

    fn draw_status(&self, frame: &mut Frame<'_>, row1: Rect, row2: Rect) {
        if row2.height == 0 || row2.y >= frame.area().height {
            return;
        }
        let width = row1.width as usize;
        // Row 1 left: directory, branch (>=70), goal. The directory truncates
        // from the left so its tail (the project name) survives.
        let dir_budget = if width < 80 { 18 } else { 28 };
        let mut left = truncate_left(&display_path(&self.cwd), dir_budget);
        if width >= 70 {
            if let Some(b) = &self.git_branch {
                left.push_str(" · ⎇ ");
                left.push_str(&truncate(b, 24));
            }
        }
        if !self.session.system_extra.trim().is_empty() && width >= 90 {
            left.push_str(" · goal: ");
            left.push_str(&truncate(self.session.system_extra.trim(), 32));
        }
        // Row 1 right: speed and cache over the latest calls, then context.
        let meter = self.context_meter(width);
        let meter_w: usize = meter.iter().map(Span::width).sum();
        let mut calls = self.call_meter();
        if !calls.is_empty() && meter_w > 0 {
            calls.push_str(" · ");
        }
        // The context wins when both do not fit beside the directory.
        if calls.chars().count() + meter_w + 12 > width {
            calls.clear();
        }
        let mut right = vec![Span::styled(calls, Style::default().fg(palette::MUTED))];
        right.extend(meter);
        let right_w: usize = right.iter().map(Span::width).sum();
        let right_w = (right_w as u16 + 1).min(row1.width);
        let chunks = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(8), Constraint::Length(right_w)])
            .split(row1);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                left,
                Style::default().fg(palette::MUTED),
            ))),
            chunks[0],
        );
        frame.render_widget(
            Paragraph::new(Line::from(right)).alignment(Alignment::Left),
            chunks[1],
        );
        *self.ctx_rect.borrow_mut() = (meter_w > 0).then(|| Rect {
            x: (chunks[1].x + chunks[1].width).saturating_sub(meter_w as u16 + 1),
            y: row1.y,
            width: meter_w as u16,
            height: 1,
        });

        // Row 2: clickable model and effort chips left, approval chip right.
        let cur = self.mode();
        let btn = format!(" {} ▾ ", cur.label());
        let btn_w = btn.chars().count() as u16;
        let approval_x = row2.x + row2.width.saturating_sub(btn_w + 1);
        *self.approval_rect.borrow_mut() = Some(Rect {
            x: approval_x,
            y: row2.y,
            width: btn_w,
            height: 1,
        });
        let btn_style = if self.approval_open {
            Style::default()
                .fg(Color::Black)
                .bg(palette::ACCENT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(Color::Black)
                .bg(palette::ACCENT)
                .add_modifier(Modifier::BOLD)
        };
        frame
            .buffer_mut()
            .set_string(approval_x, row2.y, btn.as_str(), btn_style);

        let effort_label = self.effort_label();
        let effort_chip = chip(effort_label);
        let effort_w = effort_chip.chars().count() as u16;
        let model_chip_max = (width as u16)
            .saturating_sub(btn_w + 3 + effort_w + 2)
            .max(8) as usize;
        let route = format!("{}/{}", self.session.provider, self.session.model);
        let model_text = chip(&truncate(&route, model_chip_max.saturating_sub(4)));
        let model_w = model_text.chars().count() as u16;
        let model_x = row2.x + 1;
        let effort_x = model_x + model_w + 1;
        let model_style = if self.dialog == Dialog::Models {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else if self.hover_model {
            Style::default().add_modifier(Modifier::REVERSED)
        } else {
            Style::default()
        };
        let effort_style = if self.effort_open {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else if self.hover_effort {
            Style::default().add_modifier(Modifier::REVERSED)
        } else if self.model_meta().supports_effort == Some(true) {
            Style::default()
        } else {
            Style::default().add_modifier(Modifier::DIM)
        };
        frame
            .buffer_mut()
            .set_string(model_x, row2.y, model_text.as_str(), model_style);
        frame
            .buffer_mut()
            .set_string(effort_x, row2.y, effort_chip.as_str(), effort_style);
        *self.model_rect.borrow_mut() = Some(Rect {
            x: model_x,
            y: row2.y,
            width: model_w,
            height: 1,
        });
        *self.effort_rect.borrow_mut() = Some(Rect {
            x: effort_x,
            y: row2.y,
            width: effort_w,
            height: 1,
        });
    }

    fn effort_label(&self) -> &'static str {
        if self.model_meta().supports_effort == Some(true) {
            self.session.effort.label()
        } else {
            "Auto"
        }
    }

    fn draw_body(&self, frame: &mut Frame<'_>, area: Rect) {
        // Row hit rects belong to this frame only; a resize or a hidden
        // sidebar must leave nothing clickable behind.
        self.session_rects.borrow_mut().clear();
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
        // The transcript pane, never the whole terminal: the 32-column session
        // sidebar is reserved before any wrapping or scroll arithmetic.
        let mut pane = widths[0];
        let working = self.working_line().filter(|_| !self.lines.is_empty());
        if !self.lines.is_empty() {
            // Keep the last line off the input box, and off the working line.
            let below = match &working {
                Some(_) => 2 + self.queued.len().min(QUEUE_ROWS) as u16,
                None => 1,
            };
            pane.height = pane.height.saturating_sub(below);
        }
        self.body_width.set(pane.width);
        self.body_top.set(pane.y);
        self.body_view_rows.set(pane.height);
        if self.lines.is_empty() {
            self.chat_scroll.set(0);
            *self.block_rows.borrow_mut() = Vec::new();
            draw_splash(frame, pane);
        } else {
            let total = {
                let mut cache = self.wrap_cache.borrow_mut();
                cache.sync(&self.lines, pane.width, self.show_thinking)
            };
            let max = total.saturating_sub(pane.height as u32);
            let scroll = if self.follow_bottom {
                max
            } else {
                (self.scroll as u32).min(max)
            };
            self.chat_scroll.set(scroll.min(u16::MAX as u32) as u16);

            let mut text = Text::default();
            let mut block_rows: Vec<(u16, usize)> = Vec::new();
            let local;
            {
                let cache = self.wrap_cache.borrow();
                // First message whose bottom edge is below the viewport.
                let mut start = 0usize;
                let mut acc = 0u32;
                while start + 1 < cache.len && acc + cache.heights[start] <= scroll {
                    acc += cache.heights[start];
                    start += 1;
                }
                // Lines of the first entry that are wholly above the screen are
                // left out, so a long reply costs no more than a short one.
                let mut above = scroll - acc;
                let mut hidden = 0;
                for h in cache.rows.get(start).into_iter().flatten() {
                    if above < *h as u32 {
                        break;
                    }
                    above -= *h as u32;
                    hidden += 1;
                }
                local = above.min(u16::MAX as u32) as u16;
                let limit = scroll + pane.height as u32;
                let mut row = acc;
                let mut margin = 2usize;
                let mut i = start;
                while i < cache.len {
                    if row >= limit && margin == 0 {
                        break;
                    }
                    if row >= limit {
                        margin -= 1;
                    }
                    if let Some(l) = self.lines.get(i) {
                        if l.collapsible() && !l.hidden {
                            let header = row + u32::from(l.spaced());
                            block_rows.push((header.min(u16::MAX as u32) as u16, i));
                        }
                        let skip = if i == start { hidden } else { 0 };
                        let rows = l.entry_rows(self.show_thinking, pane.width);
                        text.lines.extend(rows.into_iter().skip(skip));
                    }
                    row += cache.heights[i];
                    i += 1;
                }
            }
            *self.block_rows.borrow_mut() = block_rows;
            let p = Paragraph::new(text)
                .wrap(Wrap { trim: false })
                .scroll((local, 0));
            frame.render_widget(p, pane);
            if let Some(line) = working {
                let mut rows = vec![line];
                rows.extend(self.queued.iter().take(QUEUE_ROWS).map(queued_row));
                // Right under a short chat, else just above the input box.
                let area = Rect {
                    y: pane.y + total.min(pane.height as u32) as u16 + 1,
                    height: rows.len() as u16,
                    ..pane
                };
                frame.render_widget(Paragraph::new(rows), area.intersection(widths[0]));
            }
        }
        if widths.len() > 1 && inner.width > 110 {
            let mut stext = Text::default();
            let mut row_rects: Vec<(Rect, Uuid)> = Vec::new();
            let title_style = if self.focus == Focus::Sessions {
                Style::default()
                    .fg(palette::ACCENT)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(palette::MUTED)
            };
            stext
                .lines
                .push(Line::from(Span::styled("sessions", title_style)));
            stext.lines.push(Line::from(""));
            if !self.session_filter.is_empty() {
                stext.lines.push(Line::from(Span::styled(
                    format!("/{}", self.session_filter),
                    Style::default().fg(palette::ACCENT),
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
                        .fg(palette::ACCENT)
                        .add_modifier(Modifier::BOLD)
                } else if self.hover_session == Some(s.id) {
                    Style::default().fg(palette::ACCENT)
                } else {
                    Style::default().fg(palette::MUTED)
                };
                let mark = if cur { "● " } else { "  " };
                // One line: title + dim model tail, truncated to pane width.
                let tail = format!(" · {}", truncate(&s.model, 12));
                let line = stext.lines.len() as u16;
                if line < widths[1].height {
                    row_rects.push((
                        Rect {
                            x: widths[1].x,
                            y: widths[1].y + line,
                            width: widths[1].width,
                            height: 1,
                        },
                        s.id,
                    ));
                }
                stext.lines.push(Line::from(vec![
                    Span::styled(mark.to_string(), style),
                    Span::raw(truncate(&s.title, 14)),
                    Span::styled(tail, Style::default().fg(palette::MUTED)),
                ]));
            }
            if stext.lines.len() <= 2 {
                stext.lines.push(Line::from(Span::styled(
                    "no sessions",
                    Style::default().fg(palette::MUTED),
                )));
            }
            *self.session_rects.borrow_mut() = row_rects;
            frame.render_widget(Paragraph::new(stext).wrap(Wrap { trim: true }), widths[1]);
        }
        if inner.width <= 110 && self.focus == Focus::Sessions {
            self.draw_sessions_panel(frame, area);
        }
    }

    /// Narrow panes hide the sidebar, so /sessions shows its rows in a small
    /// panel with the same hit rects and the same click rules.
    fn draw_sessions_panel(&self, frame: &mut Frame<'_>, area: Rect) {
        let w = 52u16.min(area.width.saturating_sub(4)).max(20);
        let h = 12u16.min(area.height.saturating_sub(2)).max(5);
        let panel = Rect {
            x: area.x + area.width.saturating_sub(w) / 2,
            y: area.y + area.height.saturating_sub(h) / 2,
            width: w,
            height: h,
        };
        frame.render_widget(ClearWidget, panel);
        let mut text = Text::default();
        if !self.session_filter.is_empty() {
            text.lines.push(Line::from(Span::styled(
                format!("/{}", self.session_filter),
                Style::default().fg(palette::ACCENT),
            )));
        }
        let mut row_rects: Vec<(Rect, Uuid)> = Vec::new();
        let rows = (h as usize).saturating_sub(if self.session_filter.is_empty() { 2 } else { 3 });
        for s in &self.sessions[..self.sessions.len().min(rows)] {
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
                    .fg(palette::ACCENT)
                    .add_modifier(Modifier::BOLD)
            } else if self.hover_session == Some(s.id) {
                Style::default().fg(palette::ACCENT)
            } else {
                Style::default().fg(palette::MUTED)
            };
            let line = text.lines.len() as u16;
            row_rects.push((
                Rect {
                    x: panel.x + 1,
                    y: panel.y + 1 + line,
                    width: panel.width.saturating_sub(2),
                    height: 1,
                },
                s.id,
            ));
            text.lines.push(Line::from(vec![
                Span::styled(if cur { "● " } else { "  " }, style),
                Span::raw(truncate(&s.title, (w as usize).saturating_sub(20))),
                Span::styled(
                    format!(" · {}", truncate(&s.model, 12)),
                    Style::default().fg(palette::MUTED),
                ),
            ]));
        }
        if text.lines.is_empty() {
            text.lines.push(Line::from(Span::styled(
                "no sessions",
                Style::default().fg(palette::MUTED),
            )));
        }
        *self.session_rects.borrow_mut() = row_rects;
        frame.render_widget(
            Paragraph::new(text)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(palette::ACCENT))
                        .title(Span::styled(
                            " sessions ",
                            Style::default()
                                .fg(palette::ACCENT)
                                .add_modifier(Modifier::BOLD),
                        ))
                        .title_bottom(Span::styled(
                            " Enter opens · ^click tab ",
                            Style::default().fg(palette::MUTED),
                        )),
                )
                .wrap(Wrap { trim: true }),
            panel,
        );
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
        let w = 72u16.min(body_area.width.saturating_sub(2));
        // One row per command: the border and name column take 16 cells.
        let room = (w as usize).saturating_sub(16);
        let mut text = Text::default();
        for (i, c) in shown.iter().enumerate() {
            let sel = i == self.slash_index;
            let style = if sel {
                Style::default()
                    .fg(Color::Black)
                    .bg(palette::ACCENT)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(palette::MUTED)
            };
            text.lines.push(Line::from(vec![
                Span::styled(format!(" {c:<12}"), style),
                Span::styled(
                    format!(" {}", crate::picker::truncate(desc(c), room)),
                    Style::default().fg(palette::MUTED),
                ),
            ]));
        }
        let h = (shown.len() as u16 + 2).min(10);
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
            Paragraph::new(text).block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(palette::ACCENT)),
            ),
            rect,
        );
    }

    fn draw_completion(&self, _frame: &mut Frame<'_>, _area: Rect) {}

    fn dialog_rect(&self, area: Rect) -> Rect {
        // As wide and tall as the model and provider pickers.
        let w = 88u16.min(area.width.saturating_sub(2)).max(1);
        let x = area.x + area.width.saturating_sub(w) / 2;
        let h = (area.height / 2 + 1).max(8).min(area.height).max(1);
        let y = crate::picker::above_editor(area, area.y + area.height / 4, h);
        Rect {
            x,
            y,
            width: w,
            height: h,
        }
    }

    fn dialog_items(&self) -> Vec<(String, String, bool)> {
        // (label, hint, current) — retained for the palette only. /models and
        // /connect use typed rows below.
        match self.dialog {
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

    fn model_rows(&self) -> Vec<crate::picker::Row> {
        let key = ModelsCacheKey {
            query: self.dialog_query.clone(),
            providers: self.agent.providers.ids().len(),
            current: (self.session.provider.clone(), self.session.model.clone()),
            prefs_rev: self.prefs_rev,
            models_rev: self.models_rev,
            routing: self.route_for.is_some(),
        };
        if let Some((cached, rows)) = self.models_cache.borrow().as_ref() {
            if cached == &key {
                return rows.clone();
            }
        }
        let rows = self.build_model_rows();
        *self.models_cache.borrow_mut() = Some((key, rows.clone()));
        rows
    }

    fn build_model_rows(&self) -> Vec<crate::picker::Row> {
        use crate::picker::Row;
        use std::collections::BTreeSet;
        let q = self.dialog_query.trim().to_lowercase();
        let registry = self.agent.providers.clone();
        let ready: BTreeSet<String> = registry.ready_ids().into_iter().collect();
        let mut ids: BTreeSet<String> = registry.ids().into_iter().collect();
        ids.extend(self.config.providers.keys().cloned());
        ids.extend(
            hadal_core::provider::catalog_data::CATALOG
                .iter()
                .map(|e| e.id.to_string()),
        );
        ids.retain(|id| self.config.providers.get(id).is_none_or(|pc| pc.enabled));
        // A subagent route is only useful on a provider that can answer.
        let routing = self.route_for.is_some();
        if routing {
            ids.retain(|id| ready.contains(id));
        }
        let mut order: Vec<String> = ids.into_iter().collect();
        order.sort_by_key(|id| (*id != self.session.provider, !ready.contains(id)));
        // (provider, model), each provider's newest models first.
        let mut entries: Vec<(String, String)> = Vec::new();
        for pid in &order {
            let mut models = registry.models_for(pid);
            if models.is_empty() {
                if let Some(pc) = self.config.providers.get(pid) {
                    models.extend(pc.models.iter().cloned());
                    models.extend(pc.model_map.keys().cloned());
                    if models.is_empty() {
                        models.push(pc.default_model.clone());
                    }
                }
            }
            // The model in use stays listed, even for an endpoint that names none.
            if *pid == self.session.provider && !routing && !models.contains(&self.session.model) {
                models.insert(0, self.session.model.clone());
            }
            let mut seen = BTreeSet::new();
            for mid in models {
                if !mid.is_empty() && seen.insert(mid.clone()) {
                    entries.push((pid.clone(), mid));
                }
            }
        }
        // "openrouter/" (Browse models) scopes to that provider, newest first.
        let scope = q
            .strip_suffix('/')
            .filter(|p| order.iter().any(|id| id.eq_ignore_ascii_case(p)));
        let matches = |pid: &str, mid: &str| {
            if routing && !ready.contains(pid) {
                return false;
            }
            if let Some(scope) = scope {
                return pid.eq_ignore_ascii_case(scope);
            }
            q.is_empty()
                || pid.to_lowercase().contains(&q)
                || mid.to_lowercase().contains(&q)
                || format!("{pid}/{mid}").to_lowercase().contains(&q)
        };
        // Favourites.
        let mut favorite_rows = Vec::new();
        for fav in &self.prefs.favorites {
            let (pid, mid) = UiPrefs::split(fav);
            if pid.is_empty() || !matches(&pid, &mid) {
                continue;
            }
            favorite_rows.push(Row::item(
                mid.clone(),
                display_provider(&self.config, &pid),
                (pid.clone(), mid.clone()),
                pid == self.session.provider && mid == self.session.model,
            ));
        }
        for r in &mut favorite_rows {
            r.starred = true;
        }
        // Recent (last five distinct).
        let mut recent_rows = Vec::new();
        for rec in &self.prefs.recents {
            let (pid, mid) = UiPrefs::split(rec);
            if pid.is_empty()
                || !matches(&pid, &mid)
                || favorite_rows
                    .iter()
                    .any(|r| r.route.as_ref() == Some(&(pid.clone(), mid.clone())))
            {
                continue;
            }
            recent_rows.push(Row::item(
                mid.clone(),
                display_provider(&self.config, &pid),
                (pid.clone(), mid.clone()),
                pid == self.session.provider && mid == self.session.model,
            ));
        }
        recent_rows.truncate(5);
        // Flat search results: exact, prefix, then contains. The sort is stable,
        // so each provider keeps its newest-first order.
        let mut body_rows = Vec::new();
        let listed = |pid: &str, mid: &str| {
            let is = |r: &Row| r.route.as_ref().is_some_and(|(p, m)| p == pid && m == mid);
            favorite_rows.iter().any(is) || recent_rows.iter().any(is)
        };
        let row = |pid: &str, mid: &str| {
            Row::item(
                mid.to_string(),
                display_provider(&self.config, pid),
                (pid.to_string(), mid.to_string()),
                pid == self.session.provider && mid == self.session.model,
            )
        };
        if !q.is_empty() {
            let mut flat: Vec<(u8, &(String, String))> = entries
                .iter()
                .filter(|(pid, mid)| matches(pid, mid))
                .map(|e| {
                    let mid = e.1.to_lowercase();
                    let rank = if scope.is_some() || mid == q {
                        0
                    } else if mid.starts_with(&q) {
                        1
                    } else if e.0.to_lowercase() == q {
                        2
                    } else {
                        3
                    };
                    (rank, e)
                })
                .collect();
            flat.sort_by_key(|(rank, _)| *rank);
            for (_, (pid, mid)) in flat {
                if !listed(pid, mid) {
                    body_rows.push(row(pid, mid));
                }
            }
        } else {
            let mut heading = "";
            for (pid, mid) in &entries {
                if listed(pid, mid) {
                    continue;
                }
                if heading != pid {
                    heading = pid;
                    body_rows.push(Row::heading(display_provider(&self.config, pid)));
                }
                body_rows.push(row(pid, mid));
            }
        }
        let mut out = Vec::new();
        if !favorite_rows.is_empty() {
            out.push(Row::heading("Favorites"));
            out.extend(favorite_rows);
        }
        if !recent_rows.is_empty() {
            out.push(Row::heading("Recent"));
            out.extend(recent_rows);
        }
        out.extend(body_rows);
        if out.is_empty() {
            out.push(Row::note(if q.is_empty() {
                "No models available · Ctrl+A connect"
            } else {
                "No results · clear search"
            }));
        }
        out
    }

    fn connect_rows(&self) -> Vec<crate::picker::Row> {
        use crate::picker::Row;
        use std::collections::BTreeSet;
        let q = self.dialog_query.trim().to_lowercase();
        let ready: BTreeSet<String> = self.agent.providers.ready_ids().into_iter().collect();
        let matches = |id: &str| q.is_empty() || id.to_lowercase().contains(&q);
        let mut out = Vec::new();
        // Pinned custom endpoint.
        if matches("custom") || matches("endpoint") || q.is_empty() {
            out.push(Row::item(
                "Custom endpoint",
                "OpenAI-compatible",
                ("__custom__".into(), String::new()),
                false,
            ));
        }
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let popular = [
            "chatgpt",
            "claude-code",
            "openai",
            "anthropic",
            "google",
            "openrouter",
            "deepseek",
            "groq",
            "xai",
            "mistral",
        ];
        let mut popular_rows = Vec::new();
        for id in popular {
            if !seen.insert(id.to_string()) {
                continue;
            }
            let Some(entry) = hadal_core::provider::catalog::catalog_provider_config_for(id) else {
                continue;
            };
            if !matches(id) {
                continue;
            }
            let (detail, cur) = self.provider_state(id, &ready, &entry);
            popular_rows.push(Row::item(
                display_provider(&self.config, id),
                detail,
                (id.to_string(), String::new()),
                cur,
            ));
        }
        let mut service_rows = Vec::new();
        // Config-managed and custom endpoints first, merged by ID with the
        // catalog below. A connected custom endpoint must never vanish.
        let mut configured: Vec<String> = self.config.providers.keys().cloned().collect();
        configured.sort();
        for id in configured {
            if !seen.insert(id.clone()) || !matches(&id) {
                continue;
            }
            let pc = self.config.providers.get(&id).cloned().unwrap_or_default();
            let (detail, cur) = self.provider_state(&id, &ready, &pc);
            service_rows.push(Row::item(
                display_provider(&self.config, &id),
                detail,
                (id.clone(), String::new()),
                cur,
            ));
        }
        let mut ids: Vec<String> = hadal_core::provider::catalog_data::CATALOG
            .iter()
            .map(|e| e.id.to_string())
            .collect();
        ids.sort();
        for id in ids {
            if !seen.insert(id.clone()) || !matches(&id) {
                continue;
            }
            let entry = hadal_core::provider::catalog::catalog_provider_config_for(&id);
            let Some(entry) = entry else { continue };
            let (detail, cur) = self.provider_state(&id, &ready, &entry);
            service_rows.push(Row::item(
                id.clone(),
                detail,
                (id.clone(), String::new()),
                cur,
            ));
        }
        if !popular_rows.is_empty() {
            out.push(Row::heading("Popular"));
            out.extend(popular_rows);
        }
        if !service_rows.is_empty() {
            out.push(Row::heading("Services"));
            out.extend(service_rows);
        }
        if out.is_empty() {
            out.push(Row::note("No integrations found"));
        }
        out
    }

    fn account_rows(&self) -> Vec<crate::picker::Row> {
        use crate::picker::Row;
        let provider = self.account_target.clone().unwrap_or_default();
        let mut out = Vec::new();
        out.push(Row::heading(display_provider(&self.config, &provider)));
        if let Some(pc) = self.config.providers.get(&provider) {
            if !pc.api_key_env.is_empty() {
                let present = std::env::var(&pc.api_key_env)
                    .map(|v| !v.trim().is_empty())
                    .unwrap_or(false);
                if present {
                    out.push(Row::note(format!(
                        "Using environment {} · saved accounts inactive",
                        pc.api_key_env
                    )));
                }
            }
        }
        let ready = self.agent.providers.ready_ids().contains(&provider);
        let item = |label: &str, detail: &str, id: &str| {
            Row::item(label, detail, (id.into(), String::new()), false)
        };
        match provider.as_str() {
            "chatgpt" => {
                if ready {
                    out.push(Row::note(
                        "Signed in · usage counts against your ChatGPT plan",
                    ));
                    out.push(item("Sign out", "forget the tokens", "__logout__"));
                    out.push(item("Browse models", "for this provider", "__models__"));
                }
                out.push(item(
                    "Continue with ChatGPT",
                    "opens your browser",
                    "__login__",
                ));
                return out;
            }
            "claude-code" => {
                if ready {
                    out.push(Row::note(
                        "Runs your installed Claude Code and its own login",
                    ));
                    out.push(Row::note("Not logged in? Run: claude auth login"));
                    out.push(item("Browse models", "for this provider", "__models__"));
                } else {
                    out.push(Row::note("Claude Code is not on your PATH"));
                    out.push(Row::note(
                        "Install it, run claude auth login, restart Hadal",
                    ));
                }
                return out;
            }
            "openrouter" => {
                out.push(item(
                    "Sign in with OpenRouter",
                    "opens your browser",
                    "__login__",
                ));
            }
            _ => {}
        }
        out.push(item("Add account", "paste a key", "__add__"));
        let accounts = crate::creds::accounts(&provider);
        if accounts.is_empty() {
            out.push(Row::note("No saved accounts"));
        } else {
            out.push(Row::heading("Connected accounts"));
            let active = crate::creds::active_account(&provider).map(|a| a.id);
            for (i, a) in accounts.iter().enumerate() {
                let label = if a.label.trim().is_empty() {
                    format!("Account {}", i + 1)
                } else {
                    a.label.clone()
                };
                let is_active = active.as_deref() == Some(a.id.as_str());
                let mut row = Row::item(
                    label,
                    if is_active { "✓ active" } else { "" },
                    (a.id.clone(), String::new()),
                    is_active,
                );
                if self.pending_delete.as_deref() == Some(a.id.as_str()) {
                    row.detail = "Press Ctrl+D again to remove".into();
                }
                out.push(row);
            }
        }
        out.push(Row::item(
            "Browse models",
            "for this provider",
            ("__models__".into(), String::new()),
            false,
        ));
        out
    }

    fn provider_state(
        &self,
        id: &str,
        ready: &std::collections::BTreeSet<String>,
        entry: &hadal_core::config::ProviderConfig,
    ) -> (String, bool) {
        if ready.contains(id) {
            let accounts = crate::creds::account_count(id);
            if accounts > 1 {
                return (
                    format!("✓ {} accounts", accounts),
                    id == self.session.provider,
                );
            }
            return ("✓ connected".into(), id == self.session.provider);
        }
        match id {
            "chatgpt" => return ("sign in".into(), false),
            "claude-code" => return ("needs Claude Code".into(), false),
            _ => {}
        }
        if entry.auth_mode == hadal_core::config::AuthMode::None {
            return ("no key needed".into(), false);
        }
        if !entry.api_key_env.is_empty() {
            let present = std::env::var(&entry.api_key_env)
                .map(|v| !v.trim().is_empty())
                .unwrap_or(false);
            return (
                if present {
                    format!("{} set", entry.api_key_env)
                } else {
                    entry.api_key_env.clone()
                },
                false,
            );
        }
        ("needs key".into(), false)
    }

    fn draw_settings(&mut self, frame: &mut Frame<'_>, area: Rect) {
        let w = 88u16.min(area.width.saturating_sub(2)).max(20);
        let h = (area.height / 2 + 3)
            .min(area.height.saturating_sub(2))
            .max(6);
        let x = area.x + area.width.saturating_sub(w) / 2;
        let centred = area.y + area.height.saturating_sub(h) / 2;
        let y = crate::picker::above_editor(area, centred, h);
        let panel = Rect {
            x,
            y,
            width: w,
            height: h,
        };
        frame.render_widget(ClearWidget, panel);
        let buf = frame.buffer_mut();
        for yy in panel.y..panel.y + panel.height {
            for xx in panel.x..panel.x + panel.width {
                let cell = &mut buf[(xx, yy)];
                cell.set_symbol(" ");
                cell.set_style(Style::default());
            }
        }
        let sections = self.settings_sections();
        let rail = if w >= 88 { 24u16 } else { 0 };
        if rail > 0 {
            for (i, name) in sections.iter().enumerate() {
                let selected = i == self.settings_section;
                let style = if selected {
                    crate::picker::accent()
                } else {
                    crate::picker::dim()
                };
                let label = if selected {
                    format!("▸ {name}")
                } else {
                    format!("  {name}")
                };
                frame.buffer_mut().set_string(
                    panel.x + 1,
                    panel.y + 1 + i as u16,
                    truncate(&label, (rail - 2) as usize).as_str(),
                    style,
                );
            }
        }
        let list_x = panel.x + rail + if rail > 0 { 1 } else { 4 };
        let list_w = panel
            .width
            .saturating_sub(rail + if rail > 0 { 5 } else { 8 });
        let search_y = panel.y + 1;
        let title = if rail > 0 {
            "Settings"
        } else {
            sections[self.settings_section.min(sections.len() - 1)]
        };
        frame.buffer_mut().set_string(
            panel.x + panel.width.saturating_sub(7),
            search_y,
            "[esc]",
            crate::picker::dim(),
        );
        let search = if self.settings_query.is_empty() {
            "› Search settings▌".to_string()
        } else {
            format!("› {}▌", self.settings_query)
        };
        frame.buffer_mut().set_string(
            list_x,
            panel.y + 2,
            truncate(&search, list_w as usize).as_str(),
            Style::default(),
        );
        let rows = self.settings_rows(self.settings_section);
        if self.settings_row >= rows.len() {
            self.settings_row = rows.len().saturating_sub(1);
        }
        let visible = (panel.height as usize).saturating_sub(6);
        let start = self.settings_row.saturating_sub(visible.saturating_sub(1));
        for (i, row) in rows.iter().enumerate().skip(start).take(visible) {
            let yy = panel.y + 3 + (i - start) as u16;
            let selected = i == self.settings_row;
            let style = if selected {
                Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
            } else {
                Style::default()
            };
            let bar = if selected { "┃ " } else { "  " };
            let detail = if row.detail.is_empty() {
                String::new()
            } else {
                format!("  {}", row.detail)
            };
            let line = format!("{bar}{}{}", row.label, detail);
            frame.buffer_mut().set_string(
                list_x,
                yy,
                truncate(&line, list_w as usize).as_str(),
                style,
            );
        }
        let footer = if let Some((key, text)) = &self.settings_edit {
            format!(" {key}: {text}▌ · Enter save · Esc cancel ")
        } else {
            " Enter edit · Ctrl+R reset · Esc back · ←→ section ".to_string()
        };
        frame.buffer_mut().set_string(
            panel.x + 2,
            panel.y + panel.height - 2,
            truncate(&footer, panel.width.saturating_sub(4) as usize).as_str(),
            Style::default(),
        );
        crate::picker::frame_panel(frame, panel, title);
    }

    fn draw_wizard(&mut self, frame: &mut Frame<'_>, area: Rect) {
        if let Some(err) = self.wizard.error.clone() {
            self.wizard.error = Some(err);
        }
        if self.wizard.step <= 1 {
            let w = 72u16.min(area.width.saturating_sub(2)).max(24);
            let h = 16u16.min(area.height.saturating_sub(2)).max(8);
            let x = area.x + area.width.saturating_sub(w) / 2;
            let y = area.y + area.height.saturating_sub(h) / 2;
            let panel = Rect {
                x,
                y,
                width: w,
                height: h,
            };
            frame.render_widget(ClearWidget, panel);
            let buf = frame.buffer_mut();
            for yy in panel.y..panel.y + panel.height {
                for xx in panel.x..panel.x + panel.width {
                    let cell = &mut buf[(xx, yy)];
                    cell.set_symbol(" ");
                    cell.set_style(Style::default());
                }
            }
            frame.buffer_mut().set_string(
                x + w.saturating_sub(7),
                y + 1,
                "[esc]",
                crate::picker::dim(),
            );
            if self.wizard.step == 0 {
                let fields = [
                    ("Base URL", self.wizard.base_url.clone()),
                    ("Display name (optional)", self.wizard.display_name.clone()),
                    (
                        "API key (optional)",
                        if self.wizard.key.is_empty() {
                            String::new()
                        } else {
                            "•".repeat(self.wizard.key.chars().count().min(40))
                        },
                    ),
                    ("Compatibility", "OpenAI-compatible".to_string()),
                    ("Provider ID", self.wizard.provider_id.clone()),
                ];
                for (i, (label, value)) in fields.iter().enumerate() {
                    let yy = y + 3 + i as u16 * 2;
                    let style = if i == self.wizard.focus && i != 3 {
                        Style::default().add_modifier(Modifier::REVERSED)
                    } else {
                        Style::default()
                    };
                    let shown = if i == 3 {
                        format!("{label}: {value}")
                    } else {
                        format!("{label}: {value}▌")
                    };
                    frame.buffer_mut().set_string(
                        x + 4,
                        yy,
                        truncate(&shown, (w - 8) as usize).as_str(),
                        style,
                    );
                }
            } else {
                let fetch = if self.wizard.fetching {
                    "Fetching models…".to_string()
                } else if self.wizard.fetch_error.is_some() {
                    "Retry".to_string()
                } else {
                    "Fetch models".to_string()
                };
                let rows = [
                    fetch,
                    "Enter model ID".to_string(),
                    "Edit endpoint".to_string(),
                ];
                for (i, label) in rows.iter().enumerate() {
                    let yy = y + 4 + i as u16 * 2;
                    let style = if i == self.wizard.focus {
                        Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
                    } else {
                        Style::default()
                    };
                    frame.buffer_mut().set_string(
                        x + 4,
                        yy,
                        truncate(label, (w - 8) as usize).as_str(),
                        style,
                    );
                }
                let detail = self
                    .wizard
                    .fetch_error
                    .clone()
                    .unwrap_or_else(|| format!("Resolved URL: {}", self.wizard.base_url));
                frame.buffer_mut().set_string(
                    x + 4,
                    y + h - 4,
                    truncate(&detail, (w - 8) as usize).as_str(),
                    crate::picker::dim(),
                );
            }
            if let Some(err) = &self.wizard.error {
                frame.buffer_mut().set_string(
                    x + 4,
                    y + h - 3,
                    truncate(err, (w - 8) as usize).as_str(),
                    Style::default()
                        .fg(palette::TEXT)
                        .add_modifier(Modifier::BOLD),
                );
            }
            let foot = if self.wizard.step == 0 {
                "Tab next · Enter continue · Esc back"
            } else {
                "Enter choose · Esc back"
            };
            frame.buffer_mut().set_string(
                x + 2,
                y + h - 2,
                truncate(foot, (w - 4) as usize).as_str(),
                crate::picker::dim(),
            );
            crate::picker::frame_panel(frame, panel, self.wizard.step_title());
            return;
        }
        // Steps 3 and 4 reuse the typed picker.
        let rows = if self.wizard.step == 2 {
            self.wizard_choose_rows()
        } else {
            self.wizard_review_rows()
        };
        if !rows
            .get(self.wizard.row)
            .map(|r| r.selectable())
            .unwrap_or(false)
        {
            self.wizard.row = crate::picker::first_selectable(&rows);
        }
        let title = self.wizard.step_title();
        let footer: &[&str] = if self.wizard.step == 2 {
            &["space toggle", "enter choose", "esc back"]
        } else {
            &["enter default", "enter save", "esc back"]
        };
        let error = self.wizard.error.clone();
        let detail = if self.wizard.step == 2 {
            format!("{} selected", self.wizard.selected_count())
        } else {
            String::new()
        };
        let view = crate::picker::View {
            title,
            query: &self.wizard.filter,
            placeholder: "Search models",
            rows: &rows,
            index: self.wizard.row,
            scroll: 0,
            detail: &detail,
            footer,
            error: error.as_deref(),
        };
        let hits = crate::picker::draw(frame, area, &view);
        *self.picker_hits.borrow_mut() = hits;
        if self.wizard.adding_manual {
            frame.buffer_mut().set_string(
                area.x + 4,
                area.y + area.height.saturating_sub(2),
                truncate(
                    &format!("Model ID: {}▌", self.wizard.manual_input),
                    area.width.saturating_sub(8) as usize,
                )
                .as_str(),
                Style::default().add_modifier(Modifier::BOLD),
            );
        }
    }

    fn draw_dialog(&mut self, frame: &mut Frame<'_>, area: Rect) {
        if self.dialog == Dialog::ModelEditor {
            let rows = self.editor_rows();
            if self.editor.row >= rows.len() {
                self.editor.row = rows.len().saturating_sub(1);
            }
            let detail = if let Some((field, text)) = &self.editor.edit {
                format!("{field}: {text}▌")
            } else {
                String::new()
            };
            let view = crate::picker::View {
                title: "Model details",
                query: "",
                placeholder: "",
                rows: &rows,
                index: self.editor.row,
                scroll: 0,
                detail: &detail,
                footer: &["enter edit", "ctrl+r reset", "esc back"],
                error: self.editor.error.as_deref(),
            };
            let hits = crate::picker::draw(frame, area, &view);
            *self.picker_hits.borrow_mut() = hits;
            return;
        }
        if self.dialog == Dialog::Settings {
            self.draw_settings(frame, area);
            return;
        }
        if self.dialog == Dialog::Wizard {
            self.draw_wizard(frame, area);
            return;
        }
        // Typed pickers own their own geometry and hit map.
        if matches!(
            self.dialog,
            Dialog::Models
                | Dialog::ConnectProvider
                | Dialog::Accounts
                | Dialog::Delegate
                | Dialog::Mcp
        ) {
            let rows = match self.dialog {
                Dialog::Models => self.model_rows(),
                Dialog::ConnectProvider => self.connect_rows(),
                Dialog::Delegate => self.delegate_rows(),
                Dialog::Mcp => self.mcp_rows(),
                _ => self.account_rows(),
            };
            if !rows
                .get(self.dialog_index)
                .map(|r| r.selectable())
                .unwrap_or(false)
            {
                self.dialog_index = crate::picker::first_selectable(&rows);
            }
            if rows.get(self.dialog_index).map(|r| r.selectable()) != Some(true) {
                self.dialog_index = crate::picker::first_selectable(&rows);
            }
            let position = {
                let selectable: Vec<usize> = rows
                    .iter()
                    .enumerate()
                    .filter_map(|(i, r)| if r.selectable() { Some(i) } else { None })
                    .collect();
                let at = selectable
                    .iter()
                    .position(|i| *i == self.dialog_index)
                    .map(|p| p + 1)
                    .unwrap_or(0);
                format!("{at}/{}", selectable.len())
            };
            let detail = if self.dialog == Dialog::Models {
                crate::picker::selected_route(&rows, self.dialog_index)
                    .map(|(p, m)| format!("{p}/{m}"))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let detail = if detail.is_empty() {
                position
            } else {
                format!("{detail}    {position}")
            };
            let footer: &[&str] = match self.dialog {
                Dialog::Models => &["ctrl+a connect", "ctrl+f favorite", "enter select"],
                Dialog::ConnectProvider | Dialog::Delegate | Dialog::Mcp => {
                    &["tab next", "enter choose", "esc back"]
                }
                _ => &["ctrl+r rename", "ctrl+d remove", "enter activate"],
            };
            let models_error = (self.dialog == Dialog::Models)
                .then(|| {
                    let route = crate::picker::selected_route(&rows, self.dialog_index);
                    let (provider, _) = route?;
                    let error = self.models_errors.get(&provider)?;
                    Some(format!("{provider}: {error} · ctrl+r retry"))
                })
                .flatten();
            let (title, placeholder) = match self.dialog {
                Dialog::Models if self.models_rx.is_some() => {
                    ("Select model · updating list…", "Search models")
                }
                Dialog::Models if self.route_for.is_some() => {
                    ("Pick the model for subagents", "Search models")
                }
                Dialog::Models => ("Select model", "Search models"),
                Dialog::Delegate => (self.delegate_title(), "Choose"),
                Dialog::Mcp => (self.mcp_title(), "Choose"),
                Dialog::ConnectProvider => ("Connect an integration", "Search providers"),
                _ => ("Connected accounts", "Search accounts"),
            };
            let view = crate::picker::View {
                title,
                query: &self.dialog_query,
                placeholder,
                rows: &rows,
                index: self.dialog_index,
                scroll: self.dialog_scroll,
                detail: &detail,
                footer,
                error: models_error.as_deref(),
            };
            let hits = crate::picker::draw(frame, area, &view);
            *self.picker_hits.borrow_mut() = hits;
            return;
        }
        let rect = self.dialog_rect(area);
        frame.render_widget(ClearWidget, rect);
        frame.render_widget(
            Block::default().style(Style::default().fg(palette::MUTED)),
            rect,
        );
        let title = match self.dialog {
            Dialog::Palette => "Commands",
            Dialog::AccountLabel => "Account label",
            Dialog::ConnectKey => "API key",
            Dialog::Goal => "Session goal",
            Dialog::RouteText => "Route",
            Dialog::McpText => "MCP server",
            _ => "",
        };
        crate::picker::frame_panel(frame, rect, title);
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
            Dialog::AccountLabel => {
                let lines = vec![
                    Line::from(vec![
                        Span::raw("label for account · "),
                        Span::styled(self.dialog_query.clone(), Style::default()),
                        Span::styled("▌", Style::default().fg(palette::TEXT)),
                    ]),
                    Line::from(""),
                    Line::from(Span::styled(
                        "Enter save · Esc cancel",
                        Style::default().fg(palette::MUTED),
                    )),
                ];
                frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
                return;
            }
            Dialog::RouteText => {
                let lines = vec![
                    Line::from(vec![
                        Span::raw(self.route_text_prompt()),
                        Span::raw(self.dialog_query.clone()),
                        Span::styled("▌", Style::default().fg(palette::TEXT)),
                    ]),
                    Line::from(""),
                    Line::from(Span::styled(
                        "Enter save · Esc cancel",
                        Style::default().fg(palette::MUTED),
                    )),
                ];
                frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
                return;
            }
            Dialog::McpText => {
                let (prompt, hint) = self.mcp_text_prompt();
                let lines = vec![
                    Line::from(vec![
                        Span::raw(prompt),
                        Span::raw(self.mcp_text_shown()),
                        Span::styled("▌", Style::default().fg(palette::TEXT)),
                    ]),
                    Line::from(""),
                    Line::from(Span::styled(hint, Style::default().fg(palette::MUTED))),
                    Line::from(Span::styled(
                        "Enter save · Esc cancel",
                        Style::default().fg(palette::MUTED),
                    )),
                ];
                frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
                return;
            }
            Dialog::ConnectKey => {
                let target = self.connect_target.clone().unwrap_or_default();
                let masked = "•".repeat(self.dialog_query.chars().count().min(48));
                let lines = vec![
                    Line::from(vec![
                        Span::styled(
                            format!("{target}  "),
                            Style::default()
                                .fg(palette::TEXT)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::raw(masked),
                    ]),
                    Line::from(""),
                    Line::from(Span::styled(
                        "paste key · Enter save · Esc cancel",
                        Style::default().fg(palette::MUTED),
                    )),
                ];
                frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
                return;
            }
            Dialog::Goal => {
                let lines = vec![
                    Line::from(vec![
                        Span::raw(self.dialog_query.clone()),
                        Span::styled("▌", Style::default().fg(palette::TEXT)),
                    ]),
                    Line::from(""),
                    Line::from(Span::styled(
                        "session goal (system prompt) · Enter save · Esc cancel · empty clears",
                        Style::default().fg(palette::MUTED),
                    )),
                ];
                frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
                return;
            }
            _ => {}
        }
        // Header: search input replaces title (new-designs), esc at right.
        let items = self.dialog_items();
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
                Span::styled(ph.to_string(), Style::default().fg(palette::MUTED)),
                Span::styled("▌", Style::default().fg(palette::TEXT)),
            ]));
        } else {
            text.lines.push(Line::from(vec![
                Span::raw(self.dialog_query.clone()),
                Span::styled("▌", Style::default().fg(palette::TEXT)),
            ]));
        }
        text.lines.push(Line::from(""));
        let mut flat_idx = 0usize;
        for (label, hint, cur) in items.iter().skip(self.dialog_scroll).take(list_h) {
            if label.starts_with("··") {
                text.lines.push(Line::from(Span::styled(
                    label[2..].trim_start().to_string(),
                    Style::default()
                        .fg(palette::MUTED)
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
                        .bg(palette::TEXT)
                        .add_modifier(Modifier::BOLD),
                    "┃",
                )
            } else if cur {
                (
                    Style::default()
                        .fg(palette::ACCENT)
                        .add_modifier(Modifier::BOLD),
                    "●",
                )
            } else {
                (Style::default().fg(palette::MUTED), " ")
            };
            let mut spans = vec![
                Span::styled(format!("{marker} "), row_style),
                Span::styled(label.clone(), row_style),
            ];
            if !hint.is_empty() {
                let hs = if sel {
                    row_style
                } else {
                    Style::default().fg(palette::MUTED)
                };
                // One row per entry: cut the description to what is left.
                let room = (inner.width as usize).saturating_sub(label.chars().count() + 4);
                let hint = crate::picker::truncate(hint, room);
                spans.push(Span::styled(format!("  {hint}"), hs));
            }
            text.lines.push(Line::from(spans));
            flat_idx += 1;
        }
        if items.is_empty() {
            text.lines.push(Line::from(Span::styled(
                "No results found",
                Style::default().fg(palette::MUTED),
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
                Style::default().fg(palette::MUTED),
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
        foot_spans.push(Span::styled(foot_right, Style::default().fg(palette::TEXT)));
        text.lines.push(Line::from(""));
        text.lines.push(Line::from(foot_spans));
        frame.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }), inner);
    }

    fn draw_editor(&self, frame: &mut Frame<'_>, area: Rect) {
        let accent = Style::default().fg(palette::ACCENT);
        let prompt = Span::styled("› ", accent.add_modifier(Modifier::BOLD));
        self.editor_width.set(area.width);
        let rows = input::wrap(&self.input, input::text_width(area.width));
        let (row, col) = input::cursor(&rows, self.cursor);
        // Keep the cursor's row in view.
        let view = area.height.saturating_sub(2).max(1) as usize;
        let top = (row + 1).saturating_sub(view);
        let lines: Vec<Line> = if self.input.is_empty() {
            let hint = " Message Hadal…  (/help for commands)";
            let hint = Span::styled(hint, Style::default().fg(palette::MUTED));
            vec![Line::from(vec![prompt, hint])]
        } else {
            let shown = rows.iter().enumerate().skip(top).take(view);
            shown
                .map(|(i, r)| {
                    let lead = if i == 0 {
                        prompt.clone()
                    } else {
                        Span::raw("  ")
                    };
                    Line::from(vec![lead, Span::raw(r.text.clone())])
                })
                .collect()
        };
        let block = Block::default().borders(Borders::ALL).border_style(accent);
        frame.render_widget(Paragraph::new(lines).block(block), area);
        if self.focus == Focus::Chat && self.pending_approval.is_none() && area.width > 4 {
            let x = area.x + 3 + (col as u16).min(area.width.saturating_sub(5));
            let y = area.y + 1 + (row - top) as u16;
            frame.set_cursor_position((x, y.min(area.y + area.height.saturating_sub(1))));
        }
    }

    /// The card over the context meter: how full, and when it gets compacted.
    fn draw_ctx_tooltip(&self, frame: &mut Frame<'_>, area: Rect) {
        let Some(meter) = *self.ctx_rect.borrow() else {
            return;
        };
        let (w, h) = (40u16.min(area.width.saturating_sub(2)), 5u16);
        if area.height < h + 2 || w < 24 {
            return;
        }
        let rect = Rect {
            x: (meter.x + meter.width).saturating_sub(w).max(area.x),
            y: area.y + area.height.saturating_sub(2 + h),
            width: w,
            height: h,
        };
        let inner = usize::from(w) - 4;
        let used = format!("{:.0}% used", self.ctx_pct());
        let count = format!(
            "{} / {}",
            fmt_tokens(self.ctx_used_tokens()),
            fmt_tokens(self.ctx_window)
        );
        let gap = inner.saturating_sub(used.len() + count.len());
        let compress_at = f64::from(self.agent.config.compress_at);
        let muted = Style::default().fg(palette::MUTED);
        let text = vec![
            Line::from(vec![
                Span::styled(
                    used,
                    Style::default()
                        .fg(palette::TEXT)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(" ".repeat(gap)),
                Span::styled(count, muted),
            ]),
            Line::from(usage_bar(self.ctx_pct(), inner)),
            Line::from(Span::styled(
                format!(
                    "Auto-compact at {:.0}% ({})",
                    compress_at * 100.0,
                    fmt_tokens((self.ctx_window as f64 * compress_at).round() as u64)
                ),
                muted,
            )),
        ];
        frame.render_widget(ClearWidget, rect);
        let card = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(palette::BORDER))
            .padding(Padding::horizontal(1))
            .title(" Context ");
        frame.render_widget(Paragraph::new(text).block(card), rect);
    }

    fn effort_levels(&self) -> Vec<Effort> {
        if self.model_meta().supports_effort == Some(true) {
            vec![
                Effort::Auto,
                Effort::Off,
                Effort::Low,
                Effort::Medium,
                Effort::High,
                Effort::Max,
            ]
        } else {
            vec![Effort::Auto]
        }
    }

    fn set_effort(&mut self, effort: Effort) {
        if effort != Effort::Auto && self.model_meta().supports_effort != Some(true) {
            self.push(
                "error",
                "this model does not declare a reasoning-effort field",
            );
            return;
        }
        self.session.effort = effort;
        let sid = self.session.id;
        let store = self.agent.store.clone();
        tokio::spawn(async move {
            let _ = store.set_session_effort(sid, effort).await;
        });
        self.config.ui.overrides.effort = Some(effort.key().to_string());
        if let Err(e) = self.config.save(&self.paths) {
            self.push("error", format!("could not save default effort: {e}"));
        }
        self.push("cmd", format!("effort → {}", effort.label()));
    }

    fn effort_menu_rect(&self, area: Rect) -> Option<Rect> {
        let chip = (*self.effort_rect.borrow())?;
        let levels = self.effort_levels();
        let rows = levels.len() + if levels.len() == 1 { 1 } else { 0 };
        // As wide as its longest row, border and padding included.
        let longest = levels
            .iter()
            .map(|e| e.label().len() + 2)
            .max()
            .unwrap_or(0);
        let longest = if levels.len() == 1 {
            NO_EFFORT.len()
        } else {
            longest.max("effort".len() + 2)
        };
        let w = (longest as u16 + 4).min(area.width.saturating_sub(4));
        let h = (rows as u16 + 2).max(3);
        if area.height < h + 2 {
            return None;
        }
        let mut x = chip.x;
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

    fn draw_effort_menu(&self, frame: &mut Frame<'_>, area: Rect) {
        let Some(rect) = self.effort_menu_rect(area) else {
            return;
        };
        let levels = self.effort_levels();
        let inner = usize::from(rect.width.saturating_sub(4));
        let mut text = Text::default();
        for (i, e) in levels.iter().enumerate() {
            let current = *e == self.session.effort;
            let check = if current { "✓" } else { " " };
            let label = format!("{check} {}", e.label());
            text.lines
                .push(menu_row(label, inner, i == self.effort_highlight, current));
        }
        if levels.len() == 1 {
            text.lines.push(Line::from(Span::styled(
                NO_EFFORT,
                Style::default().fg(palette::MUTED),
            )));
        }
        frame.render_widget(ClearWidget, rect);
        frame.render_widget(Paragraph::new(text).block(menu_block(" effort ")), rect);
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
            .map(|m| m.label().chars().count() + 2)
            .chain(["↑↓ Enter · Esc".chars().count()])
            .max()
            .unwrap_or(14) as u16
            + 4;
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
        let inner = usize::from(rect.width.saturating_sub(4));
        let mut text = Text::default();
        for (i, m) in modes.iter().enumerate() {
            let current = *m == cur;
            let check = if current { "✓" } else { " " };
            let label = format!("{check} {}", m.label());
            text.lines.push(menu_row(
                label,
                inner,
                i == self.approval_highlight,
                current,
            ));
        }
        text.lines.push(Line::from(Span::styled(
            "↑↓ Enter · Esc",
            Style::default().fg(palette::MUTED),
        )));
        frame.render_widget(ClearWidget, rect);
        frame.render_widget(Paragraph::new(text).block(menu_block(" approval ")), rect);
    }

    fn draw_approval(&self, frame: &mut Frame<'_>, area: Rect, item: &ApprovalItem) {
        let width = area.width.saturating_sub(4).min(92);
        let inner = width.saturating_sub(4).max(1);
        let high = hadal_core::agent::smart_is_high_risk(&item.req.name, &item.req.arguments);
        let muted = Style::default().fg(palette::MUTED);
        let accent = Style::default()
            .fg(palette::ACCENT)
            .add_modifier(Modifier::BOLD);
        let rows = |line: &Line<'static>| {
            Paragraph::new(line.clone())
                .wrap(Wrap { trim: false })
                .line_count(inner)
        };

        let head = [
            Line::from(vec![
                Span::styled(format!("Allow {}?", item.req.name), accent),
                Span::styled(if high { "  high risk" } else { "" }, muted),
            ]),
            Line::from(""),
        ];
        let foot = [
            Line::from(""),
            Line::from(Span::styled(item.req.reason.clone(), muted)),
            Line::from(vec![
                Span::styled("[y] Allow", accent),
                Span::raw("   "),
                Span::styled("[n] Deny", Style::default().add_modifier(Modifier::BOLD)),
                Span::styled("   Enter allows · Esc denies", muted),
            ]),
        ];
        // Everything the call will do, as much of it as the screen can hold.
        // The keys always stay visible.
        let fixed: usize = head.iter().chain(&foot).map(&rows).sum();
        let room = (area.height as usize).saturating_sub(fixed + 2).max(1);
        let details = call_details(&item.req.arguments);
        let total: usize = details.iter().map(|l| rows(l)).sum();
        let mut body = Vec::new();
        let mut used = 0;
        for line in details {
            let n = rows(&line);
            if used + n > room.saturating_sub(usize::from(total > room)) {
                break;
            }
            used += n;
            body.push(line);
        }
        if total > used {
            body.push(Line::from(Span::styled(
                format!("… {} more rows not shown", total - used),
                accent,
            )));
            used += 1;
        }

        let height = ((fixed + used + 2) as u16).min(area.height);
        let rect = Rect {
            x: area.x + area.width.saturating_sub(width) / 2,
            y: area.y + area.height.saturating_sub(height) / 2,
            width,
            height,
        };
        frame.render_widget(ClearWidget, rect);
        let text: Vec<Line> = head.into_iter().chain(body).chain(foot).collect();
        frame.render_widget(
            Paragraph::new(text)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .padding(Padding::horizontal(1))
                        .border_style(Style::default().fg(palette::ACCENT)),
                )
                .wrap(Wrap { trim: false }),
            rect,
        );
    }

    fn attach_image(&mut self, arg: &str) {
        use hadal_core::attachment::{self, MAX_IMAGES_PER_MESSAGE};
        if arg.trim().is_empty() {
            self.push(
                "error",
                "usage: /image <path> · png, jpg, jpeg, webp or gif · 5 MB max",
            );
            return;
        }
        if self.queued_images.len() >= MAX_IMAGES_PER_MESSAGE {
            self.push(
                "error",
                format!(
                    "{} images per message max · send this turn first",
                    MAX_IMAGES_PER_MESSAGE
                ),
            );
            return;
        }
        match attachment::ingest(&self.paths.home, &self.cwd, arg) {
            Ok(a) => {
                let label = attachment::placeholder(&a);
                self.queued_images.push(a);
                self.push(
                    "cmd",
                    format!(
                        "attached {label} · {} of {} queued",
                        self.queued_images.len(),
                        MAX_IMAGES_PER_MESSAGE
                    ),
                );
            }
            Err(e) => self.push("error", format!("image refused: {e}")),
        }
    }

    /// The one vision check, shared by the send path and its tests.
    fn image_support_error(&self) -> Option<String> {
        if self.model_meta().supports_vision == Some(true) {
            None
        } else {
            Some(format!(
                "model {}/{} cannot receive images · set Vision to Yes in /models → Model editor, or switch models",
                self.session.provider, self.session.model
            ))
        }
    }

    async fn handle_command(&mut self, text: &str) {
        let mut parts = text.splitn(2, char::is_whitespace);
        let cmd = parts.next().unwrap_or("").to_lowercase();
        let arg = parts.next().unwrap_or("").trim();
        match cmd.as_str() {
            "/quit" | "/exit" => self.run_action("/quit").await,
            "/clear" => self.run_action("/clear").await,
            "/status" => self.run_action("/status").await,
            "/backup" => self.run_action("/backup").await,
            "/doctor" => self.run_action("/doctor").await,
            "/new" => self.run_action("/new").await,
            "/sessions" => self.run_action("/sessions").await,
            "/image" | "/attach" => self.attach_image(arg),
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
            "/delegate" => self.open_delegate(),
            "/mcp" => self.open_mcp(),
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
            "/effort" => {
                if arg.is_empty() {
                    self.run_action("/effort").await;
                } else if let Some(e) = Effort::parse(arg) {
                    self.set_effort(e);
                } else {
                    self.push("error", "effort expects auto, low, medium, high or max");
                }
            }
            "/settings" => self.start_settings(),
            "/dir" | "/cd" | "/directory" => {
                if arg.is_empty() {
                    self.start_dir();
                } else {
                    self.change_dir(arg).await;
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

pub async fn run_tui_with_rx(
    agent: std::sync::Arc<Agent>,
    paths: Paths,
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
        paths,
        bus.clone(),
        session,
        sessions,
        approval_rx,
        mode_handle,
    );
    app.refresh_context_window();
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
    if cfg!(unix) {
        execute!(stdout, EnableBracketedPaste)?;
    }
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    let result = run_loop(&mut terminal, &mut app, agent.clone()).await;
    if cfg!(unix) {
        execute!(terminal.backend_mut(), DisableBracketedPaste).ok();
    }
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

fn update_checks_enabled() -> bool {
    !matches!(
        std::env::var("HADAL_NO_UPDATE_CHECK").ok().as_deref(),
        Some("1") | Some("true") | Some("yes")
    )
}

async fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
    agent: std::sync::Arc<Agent>,
) -> Result<()> {
    let mut turn_handles: std::collections::HashMap<
        Uuid,
        tokio::task::JoinHandle<hadal_core::Result<Uuid>>,
    > = std::collections::HashMap::new();
    let mut event_rx = app.bus.subscribe();
    let mut lagged = false;
    // The branch needs the disk. Read it off the draw path, every five seconds.
    let (git_tx, mut git_rx) = mpsc::channel::<Option<String>>(4);
    let git_ws = app.agent.ctx.workspace.clone();
    tokio::spawn(async move {
        loop {
            let ws = git_ws.clone();
            let branch = tokio::task::spawn_blocking(move || git_branch_of(&ws))
                .await
                .ok()
                .flatten();
            if git_tx.send(branch).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
    let mut needs_draw = true;
    let mut mcp_seen = 0;
    let mut was_picking = false;
    let mut last_tick = Instant::now();
    // While a reply streams, redraw at most ~30 times a second; keys and mouse
    // still redraw at once.
    let mut last_draw = Instant::now();
    let mut typed = false;
    // Events read while looking for the rest of a paste.
    let mut ahead: VecDeque<Event> = VecDeque::new();
    loop {
        if app.quit {
            break;
        }
        // Only an active turn moves on its own: its working line, or just a
        // clock while it waits for an approval. Idle screens stay
        // byte-identical: events alone invalidate them.
        let ticking = app.needs_tick();
        let moving = app.turn_started.is_some() && app.pending_approval.is_none();
        let every = if moving && app.animated() {
            work::FRAME
        } else {
            Duration::from_secs(1)
        };
        if ticking && last_tick.elapsed() >= every {
            needs_draw = true;
            last_tick = Instant::now();
        }
        while let Ok(branch) = git_rx.try_recv() {
            if app.git_branch != branch {
                app.git_branch = branch;
                needs_draw = true;
            }
        }
        while let Ok(ev) = app.update_rx.try_recv() {
            app.handle_update_event(ev);
            needs_draw = true;
        }
        if app.pending_reload {
            app.pending_reload = false;
            let sess = app.session.clone();
            app.load_transcript(&sess).await.ok();
            needs_draw = true;
        }
        if app.dialog == Dialog::Wizard && app.wizard_poll() {
            needs_draw = true;
        }
        // Opening the model picker refreshes lists older than an hour.
        let picking = app.dialog == Dialog::Models;
        if picking && !was_picking {
            app.refresh_models(app.agent.providers.stale_models(3600));
            needs_draw = true;
        }
        was_picking = picking;
        if app.models_poll() {
            needs_draw = true;
        }
        if app.login_poll() {
            needs_draw = true;
        }
        if mcp_seen != app.agent.tools.server_changes() {
            mcp_seen = app.agent.tools.server_changes();
            needs_draw = true;
        }
        if app.pending_approval.is_none() {
            if let Some(action) = app.pending_action.take() {
                if let Some(rest) = action.strip_prefix("__switch:") {
                    if let Some((provider, model)) = rest.split_once('/') {
                        app.switch_route(provider, model).await;
                    }
                } else {
                    app.run_action(&action).await;
                }
                needs_draw = true;
            }
        }
        while let Ok(item) = app.approval_rx.try_recv() {
            app.approval_queue.push_back(item);
        }
        if app.offer_approvals() {
            needs_draw = true;
        }
        // Taken before the events are drained: a turn that has ended by now
        // has sent all of them.
        let finished: Vec<Uuid> = turn_handles
            .iter()
            .filter(|(_, h)| h.is_finished())
            .map(|(sid, _)| *sid)
            .collect();
        loop {
            let ev = match event_rx.try_recv() {
                Ok(ev) => ev,
                Err(broadcast::error::TryRecvError::Empty) => break,
                Err(broadcast::error::TryRecvError::Lagged(_)) => {
                    lagged = true;
                    continue;
                }
                Err(broadcast::error::TryRecvError::Closed) => break,
            };
            if let AgentEvent::TurnStarted {
                turn_id,
                session_id,
            } = &ev
            {
                app.turn_sessions.insert(*turn_id, *session_id);
                if let Some(t) = app.tabs.iter_mut().find(|s| s.id == *session_id) {
                    let _ = t;
                }
            }
            if let Some(sid) = app.event_session(&ev) {
                app.enter_hidden_tab(sid);
            }
            match ev {
                AgentEvent::TurnStarted { .. } => {
                    needs_draw = true;
                    app.turn_began();
                }
                AgentEvent::Delta { text, .. } => {
                    needs_draw = true;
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
                    if matches!(app.lines.back().map(|l| l.kind), Some("assistant-stream")) {
                        if let Some(last) = app.lines.back_mut() {
                            last.text.push_str(&text);
                        }
                    } else {
                        app.push("assistant-stream", text.clone());
                    }
                }
                AgentEvent::Reasoning { text, .. } => {
                    needs_draw = true;
                    if app.turn_started.is_none() {
                        app.turn_started = Some(Instant::now());
                    }
                    app.busy = true;
                    app.status = "thinking".into();
                    app.thinking_buf.push_str(&text);
                    if matches!(app.lines.back().map(|l| l.kind), Some("thinking")) {
                        if let Some(last) = app.lines.back_mut() {
                            last.text.push_str(&text);
                        }
                    } else {
                        app.push("thinking", text.clone());
                    }
                }
                AgentEvent::ToolCall {
                    name, arguments, ..
                } => {
                    needs_draw = true;
                    if !app.thinking_buf.trim().is_empty()
                        && !matches!(app.lines.back().map(|l| l.kind), Some("thinking"))
                    {
                        app.push("thinking", app.thinking_buf.clone());
                    }
                    app.thinking_buf.clear();
                    app.push("tool", tool_line(&name, &arguments));
                    app.status = "tool".into();
                }
                AgentEvent::ToolResult {
                    output, is_error, ..
                } => {
                    needs_draw = true;
                    let output = app.short_paths(&truncate(output.trim(), 2000));
                    app.push(
                        if is_error {
                            "tool-error"
                        } else {
                            "tool-result"
                        },
                        output,
                    );
                    // The model has the result and is on to its next step.
                    if app.status == "tool" {
                        app.status = "working".into();
                    }
                }
                AgentEvent::Usage {
                    usage, duration_ms, ..
                } => {
                    needs_draw = true;
                    app.total_in += usage.input_tokens;
                    app.total_out += usage.output_tokens;
                    app.total_cached += usage.cached_tokens;
                    app.record_call(&usage, duration_ms);
                }
                AgentEvent::TurnFinished {
                    duration_ms,
                    steps,
                    usage,
                    finish_reason,
                    ..
                } => {
                    needs_draw = true;
                    if !app.thinking_buf.trim().is_empty()
                        && !matches!(app.lines.back().map(|l| l.kind), Some("thinking"))
                    {
                        app.push("thinking", app.thinking_buf.clone());
                    }
                    app.thinking_buf.clear();
                    if let Some(last) = app.lines.back_mut() {
                        if last.kind == "assistant-stream" {
                            last.kind = "assistant";
                        }
                    }
                    app.busy = false;
                    app.status = "ready".into();
                    // Model time only, as the status bar counts it: not tools
                    // or waiting for an approval.
                    let tps = tokens_per_second(app.calls.iter().rev().take(steps as usize));
                    app.turn_started = None;
                    let s = if steps == 1 { "" } else { "s" };
                    let why = hadal_core::events::cut_short(&finish_reason, steps);
                    let done = if why.is_some() { "stopped" } else { "done" };
                    if let Some(mut why) = why {
                        if finish_reason == "max_steps" {
                            why.push_str(" The limit is in /settings, under Tools and approvals.");
                        }
                        app.push("error", why);
                    }
                    app.push(
                        "system",
                        if let Some(tps) = tps {
                            format!("{done} · {duration_ms}ms · {steps} step{s} · {} in / {} out · {tps:.0} tok/s", usage.input_tokens, usage.output_tokens)
                        } else {
                            format!("{done} · {duration_ms}ms · {steps} step{s} · {} in / {} out", usage.input_tokens, usage.output_tokens)
                        },
                    );
                }
                AgentEvent::Error { message, .. } => {
                    needs_draw = true;
                    app.busy = false;
                    app.status = match app.status.as_str() {
                        "stopping" => "stopped",
                        _ => "error",
                    }
                    .into();
                    app.turn_started = None;
                    app.push("error", message);
                }
                AgentEvent::Title { title, .. } => {
                    needs_draw = true;
                    app.session.title = title.clone();
                    if let Some(t) = app.tabs.iter_mut().find(|s| s.id == app.session.id) {
                        t.title = title;
                    }
                }
                _ => {
                    needs_draw = true;
                }
            }
            app.exit_hidden_tab();
        }
        for sid in finished {
            if let Some(h) = turn_handles.remove(&sid) {
                let error = match h.await {
                    Ok(Ok(_)) => None,
                    Ok(Err(e)) => Some(e.to_string()),
                    Err(e) => Some(format!("turn crashed: {e}")),
                };
                app.finalize_tab(sid, lagged, error).await;
                needs_draw = true;
            }
        }
        if turn_handles.is_empty() {
            lagged = false;
        }

        // Drawing after every key of a paste would make a long one crawl.
        let more = !ahead.is_empty() || event::poll(Duration::ZERO)?;
        let now = if more { false } else { typed || !app.busy };
        if needs_draw && (now || last_draw.elapsed() >= Duration::from_millis(33)) {
            terminal.draw(|f| app.draw(f))?;
            needs_draw = false;
            typed = false;
            last_draw = Instant::now();
        }

        let wait = Duration::from_millis(if app.needs_tick() { 8 } else { 50 });
        if !ahead.is_empty() || event::poll(wait)? {
            let ev = match ahead.pop_front() {
                Some(ev) => ev,
                None => event::read()?,
            };
            // Moving the mouse redraws only when it changes a highlight.
            let moved = matches!(&ev, Event::Mouse(me) if me.kind == MouseEventKind::Moved);
            let hovered = moved.then(|| app.hover_state());
            if !moved {
                needs_draw = true;
                typed = true;
            }
            match ev {
                Event::Mouse(me) => {
                    let col = me.column;
                    let row = me.row;
                    let ring = *app.ctx_rect.borrow();
                    let btn = *app.approval_rect.borrow();
                    let model_chip = *app.model_rect.borrow();
                    let effort_chip = *app.effort_rect.borrow();
                    let inside = |r: Rect| {
                        col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height
                    };
                    app.hover_ctx = ring.map(inside).unwrap_or(false);
                    app.hover_model = model_chip.map(inside).unwrap_or(false);
                    app.hover_effort = effort_chip.map(inside).unwrap_or(false);
                    let plus_rect = *app.plus_rect.borrow();
                    app.hover_plus = plus_rect.map(inside).unwrap_or(false);
                    app.hover_close = app.close_target(col, row);
                    let row_hits: Vec<(Rect, Uuid)> =
                        app.session_rects.borrow().iter().cloned().collect();
                    app.hover_session = row_hits
                        .iter()
                        .find(|(r, _)| inside(*r))
                        .map(|(_, sid)| *sid);
                    let ctrl = me.modifiers.contains(KeyModifiers::CONTROL);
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
                            if app.approval_open {
                                if let Some(mr) = app.approval_menu_rect(area_now) {
                                    for (i, off) in [1u16, 2, 3].iter().enumerate() {
                                        if row == mr.y + off && col >= mr.x && col < mr.x + mr.width
                                        {
                                            app.approval_highlight = i;
                                        }
                                    }
                                }
                            }
                            if app.effort_open {
                                if let Some(mr) = app.effort_menu_rect(area_now) {
                                    let levels = app.effort_levels().len();
                                    for i in 0..levels {
                                        if row == mr.y + 1 + i as u16
                                            && col >= mr.x
                                            && col < mr.x + mr.width
                                        {
                                            app.effort_highlight = i;
                                        }
                                    }
                                }
                            }
                        }
                        MouseEventKind::ScrollDown => {
                            if app.dialog == Dialog::Settings {
                                let n = app.settings_rows(app.settings_section).len();
                                if n > 0 {
                                    app.settings_row = (app.settings_row + 1).min(n - 1);
                                }
                            } else if matches!(
                                app.dialog,
                                Dialog::Models
                                    | Dialog::ConnectProvider
                                    | Dialog::Accounts
                                    | Dialog::Delegate
                                    | Dialog::Mcp
                            ) {
                                let rows = match app.dialog {
                                    Dialog::Models => app.model_rows(),
                                    Dialog::ConnectProvider => app.connect_rows(),
                                    Dialog::Delegate => app.delegate_rows(),
                                    Dialog::Mcp => app.mcp_rows(),
                                    _ => app.account_rows(),
                                };
                                app.dialog_index = crate::picker::step(&rows, app.dialog_index, 1);
                            } else {
                                app.scroll_chat(3);
                            }
                        }
                        MouseEventKind::ScrollUp => {
                            if app.dialog == Dialog::Settings {
                                app.settings_row = app.settings_row.saturating_sub(1);
                            } else if matches!(
                                app.dialog,
                                Dialog::Models
                                    | Dialog::ConnectProvider
                                    | Dialog::Accounts
                                    | Dialog::Delegate
                                    | Dialog::Mcp
                            ) {
                                let rows = match app.dialog {
                                    Dialog::Models => app.model_rows(),
                                    Dialog::ConnectProvider => app.connect_rows(),
                                    Dialog::Delegate => app.delegate_rows(),
                                    Dialog::Mcp => app.mcp_rows(),
                                    _ => app.account_rows(),
                                };
                                app.dialog_index = crate::picker::step(&rows, app.dialog_index, -1);
                            } else {
                                app.scroll_chat(-3);
                            }
                        }
                        MouseEventKind::Down(MouseButton::Left) => {
                            // Dialog rows first (when open): click to select,
                            // single click picks, matching OpenCode.
                            if app.dialog != Dialog::None
                                && app.dialog != Dialog::ConnectKey
                                && app.dialog != Dialog::Goal
                                && app.dialog != Dialog::ModelEditor
                                && app.dialog != Dialog::AccountLabel
                                && app.dialog != Dialog::RouteText
                                && app.dialog != Dialog::McpText
                            {
                                if app.dialog == Dialog::Wizard {
                                    let hit = app
                                        .picker_hits
                                        .borrow()
                                        .iter()
                                        .enumerate()
                                        .find_map(|(i, r)| r.filter(|r| inside(*r)).map(|_| i));
                                    if let Some(idx) = hit {
                                        app.wizard.row = idx;
                                        if app.wizard.step >= 2 {
                                            // Single click chooses the same action Enter does.
                                            if app.wizard.step == 2 {
                                                let rows = app.wizard_choose_rows();
                                                if let Some((kind, id)) =
                                                    crate::picker::selected_route(&rows, idx)
                                                {
                                                    if kind == "__model__" {
                                                        app.wizard_toggle_model(&id);
                                                    } else if kind == "__review__"
                                                        && !app.wizard.selected.is_empty()
                                                    {
                                                        app.wizard.step = 3;
                                                        app.wizard.row =
                                                            crate::picker::first_selectable(
                                                                &app.wizard_review_rows(),
                                                            );
                                                    } else if kind == "__manual__" {
                                                        app.wizard.adding_manual = true;
                                                        app.wizard.manual_input.clear();
                                                    }
                                                }
                                            } else if app.wizard.step == 3 {
                                                let rows = app.wizard_review_rows();
                                                if let Some((kind, id)) =
                                                    crate::picker::selected_route(&rows, idx)
                                                {
                                                    match kind.as_str() {
                                                        "__save__" => app.wizard_save(),
                                                        "__test__" => app.wizard_test(),
                                                        "__back__" => app.wizard.step = 2,
                                                        "__default__" => {
                                                            app.wizard.default_model = Some(id)
                                                        }
                                                        _ => {}
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    continue;
                                }
                                if matches!(
                                    app.dialog,
                                    Dialog::Models
                                        | Dialog::ConnectProvider
                                        | Dialog::Accounts
                                        | Dialog::Delegate
                                        | Dialog::Mcp
                                ) {
                                    let hit = app
                                        .picker_hits
                                        .borrow()
                                        .iter()
                                        .enumerate()
                                        .find_map(|(i, r)| r.filter(|r| inside(*r)).map(|_| i));
                                    if let Some(idx) = hit {
                                        app.dialog_index = idx;
                                        app.picker_search_focus = false;
                                        app.apply_dialog_pick().await;
                                        continue;
                                    }
                                } else {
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
                                            }
                                        }
                                        continue;
                                    }
                                }
                            }
                            // Settings: rail and row clicks.
                            if app.dialog == Dialog::Settings {
                                let w = 88u16.min(area_now.width.saturating_sub(2)).max(20);
                                let h = (area_now.height / 2 + 3)
                                    .min(area_now.height.saturating_sub(2))
                                    .max(6);
                                let x = area_now.x + area_now.width.saturating_sub(w) / 2;
                                let y = area_now.y + area_now.height.saturating_sub(h) / 2;
                                let panel = Rect {
                                    x,
                                    y,
                                    width: w,
                                    height: h,
                                };
                                let rail = if w >= 88 { 24u16 } else { 0 };
                                if inside(panel) {
                                    if rail > 0 && col < panel.x + rail && row > panel.y {
                                        let idx = (row - panel.y - 1) as usize;
                                        if idx < app.settings_sections().len() {
                                            app.settings_section = idx;
                                            app.settings_row = 0;
                                        }
                                        continue;
                                    }
                                    let list_x = panel.x + rail + if rail > 0 { 1 } else { 4 };
                                    if col >= list_x && row >= panel.y + 3 {
                                        let visible = (panel.height as usize).saturating_sub(6);
                                        let start = app
                                            .settings_row
                                            .saturating_sub(visible.saturating_sub(1));
                                        let idx = start + (row - panel.y - 3) as usize;
                                        let n = app.settings_rows(app.settings_section).len();
                                        if idx < n {
                                            app.settings_row = idx;
                                            let key = app
                                                .settings_rows(app.settings_section)
                                                .get(idx)
                                                .and_then(|r| r.route.clone())
                                                .map(|(_, k)| k)
                                                .unwrap_or_default();
                                            app.settings_activate(&key);
                                        }
                                    }
                                    continue;
                                }
                            }
                            // Tab strip clicks, including the add-tab button.
                            if app.click_tab_strip(col, row) {
                                continue;
                            }
                            // Session rows: plain click switches this view,
                            // Ctrl+click opens or focuses a tab.
                            if app.click_session_row(col, row, ctrl) {
                                continue;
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
                                        && row >= my + 1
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
                                let body_top = app.body_top.get();
                                let scroll = app.chat_scroll.get();
                                for (trow, li) in rows_snapshot {
                                    let screen_row = body_top + trow.saturating_sub(scroll);
                                    if trow >= scroll
                                        && row == screen_row
                                        && row < body_top + app.body_view_rows.get()
                                        && col <= app.body_width.get()
                                    {
                                        app.toggle_block(li);
                                        break;
                                    }
                                }
                            }
                            if app.effort_open {
                                let mut picked: Option<Effort> = None;
                                if let Some(mr) = app.effort_menu_rect(area_now) {
                                    let levels = app.effort_levels();
                                    for (i, e) in levels.iter().enumerate() {
                                        if row == mr.y + 1 + i as u16
                                            && col >= mr.x
                                            && col < mr.x + mr.width
                                        {
                                            picked = Some(*e);
                                        }
                                    }
                                }
                                if let Some(e) = picked {
                                    app.set_effort(e);
                                }
                                app.effort_open = false;
                                continue;
                            }
                            if model_chip.map(inside).unwrap_or(false) {
                                app.run_action("/models").await;
                                continue;
                            }
                            if effort_chip.map(inside).unwrap_or(false) {
                                app.effort_open = true;
                                app.effort_highlight = app
                                    .effort_levels()
                                    .iter()
                                    .position(|e| *e == app.session.effort)
                                    .unwrap_or(0);
                                continue;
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
                    if hovered.is_some_and(|before| before != app.hover_state()) {
                        needs_draw = true;
                        typed = true;
                    }
                }
                // Terminals outside Windows can say that text was pasted. It
                // must not answer an approval.
                Event::Paste(text) if app.pending_approval.is_none() => {
                    let message = app.dialog == Dialog::None && app.focus == Focus::Chat;
                    ahead.extend(input::typed(&text, message));
                }
                Event::Key(key) => {
                    if key.kind == KeyEventKind::Release {
                        continue;
                    }
                    app.paste.key();
                    if !matches!(key.code, KeyCode::Up | KeyCode::Down) {
                        app.recall.at = None;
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
                            Dialog::Models
                            | Dialog::ConnectProvider
                            | Dialog::Accounts
                            | Dialog::Delegate
                            | Dialog::Mcp
                            | Dialog::Palette => {
                                let typed = matches!(
                                    app.dialog,
                                    Dialog::Models
                                        | Dialog::ConnectProvider
                                        | Dialog::Accounts
                                        | Dialog::Delegate
                                        | Dialog::Mcp
                                );
                                let rows = match app.dialog {
                                    Dialog::Models => app.model_rows(),
                                    Dialog::ConnectProvider => app.connect_rows(),
                                    Dialog::Accounts => app.account_rows(),
                                    Dialog::Delegate => app.delegate_rows(),
                                    Dialog::Mcp => app.mcp_rows(),
                                    _ => Vec::new(),
                                };
                                match key.code {
                                    KeyCode::Esc => app.escape_dialog(),
                                    KeyCode::Up => {
                                        if typed {
                                            app.dialog_index =
                                                crate::picker::step(&rows, app.dialog_index, -1);
                                        } else {
                                            app.dialog_index = app.dialog_index.saturating_sub(1);
                                        }
                                    }
                                    KeyCode::Down => {
                                        if typed {
                                            app.dialog_index =
                                                crate::picker::step(&rows, app.dialog_index, 1);
                                        } else {
                                            let n = app.dialog_items().len();
                                            if n > 0 {
                                                app.dialog_index =
                                                    (app.dialog_index + 1).min(n - 1);
                                            }
                                        }
                                    }
                                    KeyCode::PageUp => {
                                        if typed {
                                            for _ in 0..10 {
                                                app.dialog_index = crate::picker::step(
                                                    &rows,
                                                    app.dialog_index,
                                                    -1,
                                                );
                                            }
                                        } else {
                                            app.dialog_index = app.dialog_index.saturating_sub(10);
                                        }
                                    }
                                    KeyCode::PageDown => {
                                        if typed {
                                            for _ in 0..10 {
                                                app.dialog_index =
                                                    crate::picker::step(&rows, app.dialog_index, 1);
                                            }
                                        } else {
                                            let n = app.dialog_items().len();
                                            if n > 0 {
                                                app.dialog_index =
                                                    (app.dialog_index + 10).min(n - 1);
                                            }
                                        }
                                    }
                                    KeyCode::Tab | KeyCode::BackTab => {
                                        if typed {
                                            app.picker_search_focus = !app.picker_search_focus;
                                        }
                                    }
                                    KeyCode::Home => {
                                        if typed {
                                            app.dialog_index =
                                                crate::picker::first_selectable(&rows);
                                        }
                                    }
                                    KeyCode::End => {
                                        if typed {
                                            if let Some(last) =
                                                rows.iter().rposition(|r| r.selectable())
                                            {
                                                app.dialog_index = last;
                                            }
                                        }
                                    }
                                    KeyCode::Enter => {
                                        if app.dialog == Dialog::Palette {
                                            let items = app.dialog_items();
                                            if let Some((label, _, _)) = items.get(app.dialog_index)
                                            {
                                                app.pending_action = Some(label.clone());
                                            }
                                            app.close_dialog();
                                        } else {
                                            app.apply_dialog_pick().await;
                                        }
                                    }
                                    KeyCode::Backspace => {
                                        app.dialog_query.pop();
                                        app.dialog_index = 0;
                                        app.dialog_scroll = 0;
                                    }
                                    KeyCode::Char('a') | KeyCode::Char('A')
                                        if key.modifiers.contains(KeyModifiers::CONTROL) =>
                                    {
                                        if app.dialog == Dialog::Models
                                            || app.dialog == Dialog::ConnectProvider
                                        {
                                            app.open_dialog(Dialog::ConnectProvider, "");
                                        } else {
                                            app.dialog_query.push('a');
                                        }
                                    }
                                    KeyCode::Char('f') | KeyCode::Char('F')
                                        if key.modifiers.contains(KeyModifiers::CONTROL) =>
                                    {
                                        if app.dialog == Dialog::Models {
                                            if let Some((pid, mid)) = crate::picker::selected_route(
                                                &app.model_rows(),
                                                app.dialog_index,
                                            ) {
                                                app.prefs.toggle_favorite(&pid, &mid);
                                                app.prefs_rev = app.prefs_rev.wrapping_add(1);
                                                save_ui_prefs(&app.paths, &app.prefs);
                                            }
                                        }
                                    }
                                    KeyCode::Char('r') | KeyCode::Char('R')
                                        if key.modifiers.contains(KeyModifiers::CONTROL)
                                            && app.dialog == Dialog::Models =>
                                    {
                                        app.refresh_models(app.agent.providers.stale_models(0));
                                    }
                                    KeyCode::Char('r') | KeyCode::Char('R')
                                        if key.modifiers.contains(KeyModifiers::CONTROL) =>
                                    {
                                        if app.dialog == Dialog::Accounts {
                                            if let Some((id, _)) = crate::picker::selected_route(
                                                &app.account_rows(),
                                                app.dialog_index,
                                            ) {
                                                if !id.starts_with("__") {
                                                    let provider = app
                                                        .account_target
                                                        .clone()
                                                        .unwrap_or_default();
                                                    let label = crate::creds::accounts(&provider)
                                                        .into_iter()
                                                        .find(|a| a.id == id)
                                                        .map(|a| a.label)
                                                        .unwrap_or_default();
                                                    app.pending_delete = None;
                                                    app.rename_target = Some(id);
                                                    app.account_target = Some(provider);
                                                    app.connect_target = Some(
                                                        app.account_target
                                                            .clone()
                                                            .unwrap_or_default(),
                                                    );
                                                    app.dialog = Dialog::AccountLabel;
                                                    app.dialog_query = label;
                                                    app.cursor = app.dialog_query.chars().count();
                                                }
                                            }
                                        }
                                    }
                                    KeyCode::Char('d') | KeyCode::Char('D')
                                        if key.modifiers.contains(KeyModifiers::CONTROL) =>
                                    {
                                        if app.dialog == Dialog::Accounts {
                                            if let Some((id, _)) = crate::picker::selected_route(
                                                &app.account_rows(),
                                                app.dialog_index,
                                            ) {
                                                if !id.starts_with("__") {
                                                    if app.pending_delete.as_deref()
                                                        == Some(id.as_str())
                                                    {
                                                        let provider = app
                                                            .account_target
                                                            .clone()
                                                            .unwrap_or_default();
                                                        match crate::creds::remove_account(
                                                            &provider, &id,
                                                        ) {
                                                            Ok(()) => {
                                                                let _ = agent
                                                                    .reload_provider(&provider);
                                                                app.pending_delete = None;
                                                                app.dialog_index = 0;
                                                                app.push("cmd", "account removed");
                                                            }
                                                            Err(e) => app.push(
                                                                "error",
                                                                format!(
                                                                    "could not remove account: {e}"
                                                                ),
                                                            ),
                                                        }
                                                    } else {
                                                        app.pending_delete = Some(id);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    KeyCode::Char(ch) => {
                                        if typed && !app.picker_search_focus {
                                            continue;
                                        }
                                        if !key.modifiers.contains(KeyModifiers::CONTROL)
                                            && !key.modifiers.contains(KeyModifiers::ALT)
                                        {
                                            app.dialog_query.push(ch);
                                            app.dialog_index = 0;
                                            app.dialog_scroll = 0;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            Dialog::RouteText => match key.code {
                                KeyCode::Esc => app.escape_dialog(),
                                KeyCode::Enter => app.submit_route_text(),
                                KeyCode::Backspace => {
                                    app.dialog_query.pop();
                                }
                                KeyCode::Char(ch) if types_text(key.modifiers) => {
                                    app.dialog_query.push(ch);
                                }
                                _ => {}
                            },
                            Dialog::McpText => match key.code {
                                KeyCode::Esc => app.escape_dialog(),
                                KeyCode::Enter => app.submit_mcp_text(),
                                KeyCode::Backspace => {
                                    app.dialog_query.pop();
                                }
                                KeyCode::Char(ch) if types_text(key.modifiers) => {
                                    app.dialog_query.push(ch);
                                }
                                _ => {}
                            },
                            Dialog::AccountLabel => match key.code {
                                KeyCode::Esc => {
                                    app.dialog = Dialog::Accounts;
                                    app.dialog_query.clear();
                                }
                                KeyCode::Enter => {
                                    let provider = app
                                        .account_target
                                        .clone()
                                        .or_else(|| app.connect_target.clone())
                                        .unwrap_or_default();
                                    let id = app.rename_target.clone();
                                    if let Some(account_id) = id {
                                        match crate::creds::rename_account(
                                            &provider,
                                            &account_id,
                                            &app.dialog_query,
                                        ) {
                                            Ok(()) => app.push("cmd", "account renamed"),
                                            Err(e) => app.push(
                                                "error",
                                                format!("could not rename account: {e}"),
                                            ),
                                        }
                                    }
                                    app.rename_target = None;
                                    app.dialog_query.clear();
                                    app.dialog = Dialog::Accounts;
                                }
                                KeyCode::Backspace => {
                                    app.dialog_query.pop();
                                }
                                KeyCode::Char(ch) => {
                                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                                        && !key.modifiers.contains(KeyModifiers::ALT)
                                    {
                                        app.dialog_query.push(ch);
                                    }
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
                                    if key_text.is_empty() {
                                        app.push("error", "empty key — Esc to cancel");
                                    } else {
                                        match store_auth_key(&target, &key_text) {
                                            Ok(()) => {
                                                match agent.reload_provider(&target) {
                                                    Ok(()) => {
                                                        app.refresh_models(vec![target.clone()]);
                                                        app.push(
                                                            "cmd",
                                                            format!("connected {target} · key saved, fetching models"),
                                                        );
                                                    }
                                                    Err(e) => app.push(
                                                        "error",
                                                        format!("saved key but provider failed to load: {e}"),
                                                    ),
                                                }
                                                app.dialog_query.clear();
                                                let back_to_accounts = app.connect_add;
                                                if back_to_accounts {
                                                    app.account_target = Some(target.clone());
                                                    app.dialog = Dialog::Accounts;
                                                    app.dialog_index = 0;
                                                } else {
                                                    app.close_dialog();
                                                }
                                            }
                                            Err(e) => app
                                                .push("error", format!("could not save key: {e}")),
                                        }
                                    }
                                }
                                KeyCode::Backspace => {
                                    app.dialog_query.pop();
                                }
                                KeyCode::Char(ch) => {
                                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                                        && !key.modifiers.contains(KeyModifiers::ALT)
                                    {
                                        app.dialog_query.push(ch);
                                    }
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
                                KeyCode::Char(ch) => {
                                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                                        && !key.modifiers.contains(KeyModifiers::ALT)
                                    {
                                        app.dialog_query.push(ch);
                                    }
                                }
                                _ => {}
                            },
                            Dialog::ModelEditor => {
                                if let Some((_, text)) = &mut app.editor.edit {
                                    match key.code {
                                        KeyCode::Esc => app.editor.edit = None,
                                        KeyCode::Enter => app.editor_commit(),
                                        KeyCode::Backspace => {
                                            text.pop();
                                        }
                                        KeyCode::Char(ch) => {
                                            if !key.modifiers.contains(KeyModifiers::CONTROL) {
                                                text.push(ch);
                                            }
                                        }
                                        _ => {}
                                    }
                                    continue;
                                }
                                match key.code {
                                    KeyCode::Esc => {
                                        let back = app.editor.return_to.take();
                                        app.dialog = back.unwrap_or(Dialog::Settings);
                                    }
                                    KeyCode::Up => {
                                        app.editor.row = app.editor.row.saturating_sub(1);
                                    }
                                    KeyCode::Down => {
                                        let n = app.editor_rows().len();
                                        if n > 0 {
                                            app.editor.row = (app.editor.row + 1).min(n - 1);
                                        }
                                    }
                                    KeyCode::Enter => app.editor_activate(),
                                    KeyCode::Char('r') | KeyCode::Char('R')
                                        if key.modifiers.contains(KeyModifiers::CONTROL) =>
                                    {
                                        app.editor_reset();
                                    }
                                    _ => {}
                                }
                            }
                            Dialog::Wizard => {
                                if app.wizard.adding_manual {
                                    match key.code {
                                        KeyCode::Esc => {
                                            app.wizard.adding_manual = false;
                                            app.wizard.manual_input.clear();
                                        }
                                        KeyCode::Enter => {
                                            let id = app.wizard.manual_input.trim().to_string();
                                            if !id.is_empty() && !id.chars().any(|c| c.is_control())
                                            {
                                                if !app.wizard.manual.contains(&id) {
                                                    app.wizard.manual.push(id.clone());
                                                }
                                                if !app.wizard.selected.contains(&id) {
                                                    app.wizard.selected.push(id.clone());
                                                }
                                                if app.wizard.default_model.is_none() {
                                                    app.wizard.default_model = Some(id);
                                                }
                                            }
                                            app.wizard.manual_input.clear();
                                            app.wizard.adding_manual = false;
                                        }
                                        KeyCode::Backspace => {
                                            app.wizard.manual_input.pop();
                                        }
                                        KeyCode::Char(ch) => {
                                            if !key.modifiers.contains(KeyModifiers::CONTROL) {
                                                app.wizard.manual_input.push(ch);
                                            }
                                        }
                                        _ => {}
                                    }
                                    continue;
                                }
                                match app.wizard.step {
                                    0 => match key.code {
                                        KeyCode::Esc => app.close_dialog(),
                                        KeyCode::Tab => {
                                            let mut f = (app.wizard.focus + 1) % 5;
                                            if f == 3 {
                                                f = 4;
                                            }
                                            app.wizard.focus = f;
                                        }
                                        KeyCode::BackTab => {
                                            let mut f = (app.wizard.focus + 4) % 5;
                                            if f == 3 {
                                                f = 2;
                                            }
                                            app.wizard.focus = f;
                                        }
                                        KeyCode::Enter => app.wizard_continue(),
                                        KeyCode::Backspace => match app.wizard.focus {
                                            0 => {
                                                app.wizard.base_url.pop();
                                            }
                                            1 => {
                                                app.wizard.display_name.pop();
                                            }
                                            2 => {
                                                app.wizard.key.pop();
                                            }
                                            4 => {
                                                app.wizard.provider_id.pop();
                                            }
                                            _ => {}
                                        },
                                        KeyCode::Char(ch) => {
                                            if !key.modifiers.contains(KeyModifiers::CONTROL) {
                                                match app.wizard.focus {
                                                    0 => app.wizard.base_url.push(ch),
                                                    1 => app.wizard.display_name.push(ch),
                                                    2 => app.wizard.key.push(ch),
                                                    4 => app.wizard.provider_id.push(ch),
                                                    _ => {}
                                                }
                                            }
                                        }
                                        _ => {}
                                    },
                                    1 => match key.code {
                                        KeyCode::Esc => app.close_dialog(),
                                        KeyCode::Up => {
                                            app.wizard.focus = app.wizard.focus.saturating_sub(1);
                                        }
                                        KeyCode::Down => {
                                            app.wizard.focus = (app.wizard.focus + 1).min(2);
                                        }
                                        KeyCode::Enter => match app.wizard.focus {
                                            0 => app.wizard_fetch(),
                                            1 => {
                                                app.wizard.step = 2;
                                                app.wizard.adding_manual = true;
                                                app.wizard.manual_input.clear();
                                            }
                                            _ => {
                                                app.wizard.step = 0;
                                                app.wizard.focus = 0;
                                            }
                                        },
                                        _ => {}
                                    },
                                    2 => {
                                        let rows = app.wizard_choose_rows();
                                        match key.code {
                                            KeyCode::Esc => {
                                                app.wizard.step = 1;
                                                app.wizard.focus = 0;
                                            }
                                            KeyCode::Up => {
                                                app.wizard.row =
                                                    crate::picker::step(&rows, app.wizard.row, -1);
                                            }
                                            KeyCode::Down => {
                                                app.wizard.row =
                                                    crate::picker::step(&rows, app.wizard.row, 1);
                                            }
                                            KeyCode::Char(' ') => {
                                                if let Some((kind, id)) =
                                                    crate::picker::selected_route(
                                                        &rows,
                                                        app.wizard.row,
                                                    )
                                                {
                                                    if kind == "__model__" {
                                                        app.wizard_toggle_model(&id);
                                                    }
                                                }
                                            }
                                            KeyCode::Enter => {
                                                if let Some((kind, id)) =
                                                    crate::picker::selected_route(
                                                        &rows,
                                                        app.wizard.row,
                                                    )
                                                {
                                                    match kind.as_str() {
                                                        "__manual__" => {
                                                            app.wizard.adding_manual = true;
                                                            app.wizard.manual_input.clear();
                                                        }
                                                        "__review__" => {
                                                            if !app.wizard.selected.is_empty() {
                                                                app.wizard.step = 3;
                                                                app.wizard.row =
                                                                    crate::picker::first_selectable(
                                                                        &app.wizard_review_rows(),
                                                                    );
                                                            }
                                                        }
                                                        "__all__" => {
                                                            let q =
                                                                app.wizard.filter.to_lowercase();
                                                            let all = app.wizard.all_models();
                                                            let shown: Vec<String> = all
                                                                .into_iter()
                                                                .filter(|m| {
                                                                    q.is_empty()
                                                                        || m.to_lowercase()
                                                                            .contains(&q)
                                                                })
                                                                .collect();
                                                            let every = shown.iter().all(|m| {
                                                                app.wizard.selected.contains(m)
                                                            });
                                                            for m in shown {
                                                                if every {
                                                                    app.wizard
                                                                        .selected
                                                                        .retain(|x| *x != m);
                                                                } else if !app
                                                                    .wizard
                                                                    .selected
                                                                    .contains(&m)
                                                                {
                                                                    app.wizard.selected.push(m);
                                                                }
                                                            }
                                                            if app.wizard.selected.is_empty() {
                                                                app.wizard.default_model = None;
                                                            }
                                                        }
                                                        "__model__" => {
                                                            app.wizard_toggle_model(&id);
                                                        }
                                                        _ => {}
                                                    }
                                                }
                                            }
                                            KeyCode::Backspace => {
                                                app.wizard.filter.pop();
                                                app.wizard.row = 0;
                                            }
                                            KeyCode::Char(ch) => {
                                                if !key.modifiers.contains(KeyModifiers::CONTROL) {
                                                    app.wizard.filter.push(ch);
                                                    app.wizard.row = 0;
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                    _ => {
                                        let rows = app.wizard_review_rows();
                                        match key.code {
                                            KeyCode::Esc => {
                                                app.wizard.step = 2;
                                                app.wizard.row = crate::picker::first_selectable(
                                                    &app.wizard_choose_rows(),
                                                );
                                            }
                                            KeyCode::Up => {
                                                app.wizard.row =
                                                    crate::picker::step(&rows, app.wizard.row, -1);
                                            }
                                            KeyCode::Down => {
                                                app.wizard.row =
                                                    crate::picker::step(&rows, app.wizard.row, 1);
                                            }
                                            KeyCode::Enter => {
                                                if let Some((kind, id)) =
                                                    crate::picker::selected_route(
                                                        &rows,
                                                        app.wizard.row,
                                                    )
                                                {
                                                    match kind.as_str() {
                                                        "__save__" => app.wizard_save(),
                                                        "__test__" => app.wizard_test(),
                                                        "__back__" => {
                                                            app.wizard.step = 2;
                                                            app.wizard.row =
                                                                crate::picker::first_selectable(
                                                                    &app.wizard_choose_rows(),
                                                                );
                                                        }
                                                        "__default__" => {
                                                            app.wizard.default_model = Some(id);
                                                        }
                                                        _ => {}
                                                    }
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                            }

                            Dialog::Settings => match key.code {
                                KeyCode::Esc => {
                                    if app.settings_edit.take().is_some() {
                                    } else {
                                        app.close_dialog();
                                        app.settings_query.clear();
                                    }
                                }
                                KeyCode::Left => {
                                    app.settings_section = app.settings_section.saturating_sub(1);
                                    app.settings_row = 0;
                                }
                                KeyCode::Right => {
                                    let n = app.settings_sections().len();
                                    app.settings_section = (app.settings_section + 1).min(n - 1);
                                    app.settings_row = 0;
                                }
                                KeyCode::Tab => {
                                    let n = app.settings_sections().len();
                                    app.settings_section = (app.settings_section + 1) % n;
                                    app.settings_row = 0;
                                }
                                KeyCode::BackTab => {
                                    let n = app.settings_sections().len();
                                    app.settings_section = (app.settings_section + n - 1) % n;
                                    app.settings_row = 0;
                                }
                                KeyCode::Up => {
                                    if app.settings_edit.is_none() {
                                        app.settings_row = app.settings_row.saturating_sub(1);
                                    }
                                }
                                KeyCode::Down => {
                                    if app.settings_edit.is_none() {
                                        let n = app.settings_rows(app.settings_section).len();
                                        if n > 0 {
                                            app.settings_row = (app.settings_row + 1).min(n - 1);
                                        }
                                    }
                                }
                                KeyCode::Enter => {
                                    if app.settings_edit.is_some() {
                                        app.settings_commit_edit();
                                    } else {
                                        let rows = app.settings_rows(app.settings_section);
                                        if let Some((_, key)) =
                                            rows.get(app.settings_row).and_then(|r| r.route.clone())
                                        {
                                            app.settings_activate(&key);
                                        }
                                    }
                                }
                                KeyCode::Char('r') | KeyCode::Char('R')
                                    if key.modifiers.contains(KeyModifiers::CONTROL) =>
                                {
                                    let rows = app.settings_rows(app.settings_section);
                                    if let Some((_, key)) =
                                        rows.get(app.settings_row).and_then(|r| r.route.clone())
                                    {
                                        app.settings_reset(&key);
                                    }
                                }
                                KeyCode::Backspace => {
                                    if let Some((_, text)) = &mut app.settings_edit {
                                        text.pop();
                                    } else {
                                        app.settings_query.pop();
                                    }
                                }
                                KeyCode::Char(ch) => {
                                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                                        && !key.modifiers.contains(KeyModifiers::ALT)
                                    {
                                        if let Some((_, text)) = &mut app.settings_edit {
                                            text.push(ch);
                                        } else {
                                            app.settings_query.push(ch);
                                            app.settings_row = 0;
                                        }
                                    }
                                }
                                _ => {}
                            },
                            Dialog::None => {}
                        }
                        continue;
                    }
                    if app.effort_open && app.pending_approval.is_none() {
                        let levels = app.effort_levels();
                        match key.code {
                            KeyCode::Up => {
                                app.effort_highlight = app.effort_highlight.saturating_sub(1);
                                continue;
                            }
                            KeyCode::Down => {
                                app.effort_highlight =
                                    (app.effort_highlight + 1).min(levels.len().saturating_sub(1));
                                continue;
                            }
                            KeyCode::Enter => {
                                if let Some(e) = levels.get(app.effort_highlight).copied() {
                                    app.set_effort(e);
                                }
                                app.effort_open = false;
                                continue;
                            }
                            KeyCode::Esc => {
                                app.effort_open = false;
                                continue;
                            }
                            _ => {}
                        }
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
                                let m = modes[app.approval_highlight as usize];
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
                    // Tabs. Modal commands already took precedence above.
                    if key.modifiers.contains(KeyModifiers::CONTROL)
                        && matches!(key.code, KeyCode::Tab)
                    {
                        app.cycle_tab(1);
                        continue;
                    }
                    if key.modifiers.contains(KeyModifiers::CONTROL)
                        && matches!(key.code, KeyCode::BackTab)
                    {
                        app.cycle_tab(-1);
                        continue;
                    }
                    if key.modifiers.contains(KeyModifiers::ALT)
                        && matches!(key.code, KeyCode::Down)
                    {
                        app.cycle_tab(1);
                        continue;
                    }
                    if key.modifiers.contains(KeyModifiers::ALT) && matches!(key.code, KeyCode::Up)
                    {
                        app.cycle_tab(-1);
                        continue;
                    }
                    if key.modifiers.contains(KeyModifiers::CONTROL)
                        && matches!(key.code, KeyCode::Char('w') | KeyCode::Char('W'))
                    {
                        app.close_tab();
                        continue;
                    }
                    if key.modifiers.contains(KeyModifiers::CONTROL)
                        && key.modifiers.contains(KeyModifiers::SHIFT)
                        && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T'))
                    {
                        app.restore_tab();
                        continue;
                    }
                    if key.modifiers.contains(KeyModifiers::CONTROL) {
                        if let KeyCode::Char(ch) = key.code {
                            if ('1'..='9').contains(&ch) {
                                let idx = ch as usize - '1' as usize;
                                app.goto_tab(idx);
                                continue;
                            }
                        }
                    }
                    if key.modifiers.contains(KeyModifiers::CONTROL)
                        && matches!(key.code, KeyCode::Char('p') | KeyCode::Char('P'))
                    {
                        app.open_dialog(Dialog::Palette, "");
                        continue;
                    }
                    if key.modifiers.contains(KeyModifiers::CONTROL)
                        && matches!(key.code, KeyCode::Char('m') | KeyCode::Char('M'))
                    {
                        app.run_action("/models").await;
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
                                app.run_action("/models").await;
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
                            // Terminals differ in which of these they can send.
                            KeyCode::Enter | KeyCode::Char('j')
                                if key.code == KeyCode::Enter
                                    || key.modifiers == KeyModifiers::CONTROL =>
                            {
                                let plain = key.modifiers.is_empty();
                                let pasted = plain && app.paste.goes_on(&mut ahead)?;
                                let sends = if app.enter_sends() {
                                    plain
                                } else {
                                    let command =
                                        app.input.starts_with('/') && !app.input.contains('\n');
                                    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
                                    if plain { command } else { !shift }
                                };
                                if pasted || !sends {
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
                                let mut text = app.input.trim().to_string();
                                if text.is_empty() && app.queued_images.is_empty() {
                                    continue;
                                }
                                app.input.clear();
                                app.cursor = 0;
                                let pasted = pasted_image_path(&text);
                                if text.starts_with('/') && pasted.is_none() {
                                    app.handle_command(&text).await;
                                    continue;
                                }
                                let mut attachments: Vec<Attachment> =
                                    std::mem::take(&mut app.queued_images);
                                if let Some(path) = pasted {
                                    match hadal_core::attachment::ingest(
                                        &app.paths.home,
                                        &app.cwd,
                                        &path,
                                    ) {
                                        Ok(a) => {
                                            text.clear();
                                            attachments.push(a);
                                        }
                                        Err(e) => {
                                            app.push("error", format!("image refused: {e}"));
                                            app.queued_images = attachments;
                                            continue;
                                        }
                                    }
                                }
                                if !attachments.is_empty() {
                                    if let Some(err) = app.image_support_error() {
                                        app.push("error", err);
                                        app.queued_images = attachments;
                                        continue;
                                    }
                                }
                                let mut shown = Queued::new();
                                if !text.is_empty() {
                                    shown.push(("user", text.clone()));
                                }
                                for a in &attachments {
                                    let image = hadal_core::attachment::placeholder(a);
                                    shown.push(("image", image));
                                }
                                app.queued.push_back(shown);
                                app.follow_bottom = true;
                                // Otherwise it waits for the running turn to end.
                                if !app.busy {
                                    app.show_queued();
                                    app.busy = true;
                                    app.status = "working".into();
                                    app.turn_started = Some(Instant::now());
                                }
                                let agent2 = agent.clone();
                                let bus2 = app.bus.clone();
                                let sid = app.session.id;
                                let handle = tokio::spawn(async move {
                                    agent2.run_turn_attached(sid, text, attachments, bus2).await
                                });
                                turn_handles.insert(sid, handle);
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
                                app.scroll_chat_page(-1);
                            }
                            KeyCode::PageDown => {
                                app.scroll_chat_page(1);
                            }
                            KeyCode::Up => {
                                let n = app.slash_matches().len();
                                if n > 0 {
                                    app.slash_index = app.slash_index.saturating_sub(1);
                                } else if key.modifiers.contains(KeyModifiers::CONTROL) {
                                    app.scroll_chat(-1);
                                } else {
                                    app.arrow(true).await;
                                }
                            }
                            KeyCode::Down => {
                                let n = app.slash_matches().len();
                                if n > 0 {
                                    app.slash_index =
                                        (app.slash_index + 1).min(n.saturating_sub(1));
                                } else if key.modifiers.contains(KeyModifiers::CONTROL) {
                                    app.scroll_chat(1);
                                } else {
                                    app.arrow(false).await;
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
                                    let sid = s.id;
                                    let session = s.clone();
                                    app.open_tab(session);
                                    if !app.switch_to(sid) {
                                        app.pending_reload = true;
                                    }
                                    app.focus = Focus::Chat;
                                }
                            }
                            KeyCode::Char(ch) => {
                                app.session_filter.push(ch);
                            }
                            KeyCode::Up => {
                                app.scroll_chat(-1);
                            }
                            KeyCode::Down => {
                                app.scroll_chat(1);
                            }
                            _ => {}
                        },
                    }
                }
                _ => {}
            }
        }
    }
    for (_, h) in turn_handles {
        let _ = h.await;
    }
    Ok(())
}

fn store_auth_key(provider: &str, key: &str) -> std::result::Result<(), String> {
    // A key saved from /connect becomes one account in the private store.
    crate::creds::add_account(provider, "", key).map(|_| ())
}

fn section_name(sections: &[&'static str], i: usize) -> &'static str {
    sections.get(i).copied().unwrap_or("")
}

fn strip_verbatim(path: std::path::PathBuf) -> std::path::PathBuf {
    let text = path.to_string_lossy().to_string();
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        std::path::PathBuf::from(rest)
    } else {
        path
    }
}

/// Trim, reject credentials/query/fragments, keep the path case and add `/v1`
/// once when the endpoint has no path.
/// Whether a key press types its character. Ctrl+Alt is AltGr.
fn types_text(modifiers: KeyModifiers) -> bool {
    modifiers.contains(KeyModifiers::CONTROL) == modifiers.contains(KeyModifiers::ALT)
}

fn normalize_base_url(raw: &str) -> std::result::Result<String, String> {
    let mut s = raw.trim().to_string();
    if s.is_empty() {
        return Err("Enter a base URL with a host".into());
    }
    // `localhost:11434` is enough: add the scheme that host most likely speaks.
    if !s.contains("://") {
        let host = s.split(['/', ':']).next().unwrap_or("");
        let local = host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| ip.is_loopback() || ip.is_private() || ip.is_unspecified())
            || !host.contains('.')
            || host.ends_with(".local");
        s = format!("{}://{s}", if local { "http" } else { "https" });
    }
    let lower = s.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err("Enter a base URL with a host".into());
    }
    if s.contains('@') {
        return Err("Remove credentials and query parameters".into());
    }
    if s.contains('?') || s.contains('#') {
        return Err("Remove credentials and query parameters".into());
    }
    let rest = s.split_once("://").map(|(_, r)| r).unwrap_or("");
    let host = rest.split('/').next().unwrap_or("");
    if host.trim().is_empty() {
        return Err("Enter a base URL with a host".into());
    }
    while s.ends_with('/') {
        s.pop();
    }
    let after_scheme = s.split_once("://").map(|(_, r)| r).unwrap_or("");
    if !after_scheme.contains('/') {
        s.push_str("/v1");
    }
    Ok(s)
}

fn valid_provider_id(id: &str) -> bool {
    let mut chars = id.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit() => {}
        _ => return false,
    }
    id.chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

fn unique_provider_id(cfg: &Config, base: &str) -> String {
    if !cfg.providers.contains_key(base) {
        return base.to_string();
    }
    for n in 2..100 {
        let id = format!("{base}-{n}");
        if !cfg.providers.contains_key(&id) {
            return id;
        }
    }
    format!("{base}-{}", cfg.providers.len() + 1)
}

fn host_label(base_url: &str) -> String {
    base_url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(base_url)
        .split('/')
        .next()
        .unwrap_or("Endpoint")
        .to_string()
}

/// A key must not cross plain HTTP to a remote host. Loopback is fine.
fn key_over_remote_http(base_url: &str) -> bool {
    let lower = base_url.trim().to_ascii_lowercase();
    if !lower.starts_with("http://") {
        return false;
    }
    let host = lower
        .trim_start_matches("http://")
        .split(['/', ':'])
        .next()
        .unwrap_or("");
    !(host == "localhost" || host == "127.0.0.1" || host == "[::1]" || host.ends_with(".localhost"))
}

fn fetch_error_copy(err: &str) -> String {
    let lower = err.to_ascii_lowercase();
    if lower.contains("timed out") || lower.contains("timeout") {
        "Timed out".into()
    } else if lower.contains("401") || lower.contains("403") {
        "Access denied · Check key or permissions".into()
    } else if lower.contains("404") || lower.contains("405") {
        "Model listing unavailable · Check base URL".into()
    } else if lower.contains("429") {
        "Rate limited · Try later".into()
    } else if lower.contains("500") || lower.contains("502") || lower.contains("503") {
        "Server unavailable".into()
    } else if lower.contains("json") || lower.contains("parse") || lower.contains("models response")
    {
        "Couldn’t read model list".into()
    } else if lower.contains("no ids") || lower.contains("empty") {
        "No models returned".into()
    } else if lower.contains("connect") || lower.contains("unreachable") || lower.contains("dns") {
        "Couldn’t reach server".into()
    } else {
        "Couldn’t reach server".into()
    }
}

fn source(set_here: bool) -> String {
    if set_here {
        "Set here".to_string()
    } else {
        "Default".to_string()
    }
}

fn bool_label(v: bool) -> String {
    if v { "On".into() } else { "Off".into() }
}

fn cycle(values: &[&str], current: Option<&str>) -> String {
    let cur = current.unwrap_or(values.first().copied().unwrap_or(""));
    let pos = values.iter().position(|v| v.eq_ignore_ascii_case(cur));
    let next = match pos {
        Some(i) => values[(i + 1) % values.len()],
        None => values[0],
    };
    next.to_string()
}

fn display_provider(cfg: &Config, id: &str) -> String {
    match id {
        "chatgpt" => return "ChatGPT plan".to_string(),
        "claude-code" => return "Claude Code".to_string(),
        _ => {}
    }
    cfg.providers
        .get(id)
        .map(|pc| {
            if pc.display_name.trim().is_empty() {
                id.to_string()
            } else {
                pc.display_name.clone()
            }
        })
        .unwrap_or_else(|| id.to_string())
}

fn prefs_path(paths: &Paths) -> std::path::PathBuf {
    paths.home.join("ui.json")
}

fn load_ui_prefs(paths: &Paths) -> UiPrefs {
    std::fs::read_to_string(prefs_path(paths))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_ui_prefs(paths: &Paths, prefs: &UiPrefs) {
    if let Ok(text) = serde_json::to_string_pretty(prefs) {
        let _ = hadal_core::config::write_atomic(&prefs_path(paths), text.as_bytes());
    }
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

/// Block-letter wordmark used when the pufferfish cannot be drawn: a pane
/// too short for the smallest fish mask, or a terminal where half blocks are
/// not wanted. 45 columns wide, so narrower panes use the plain text hint.
const HADAL_WORDMARK: &[&str] = &[
    "▄▄▄   ▄▄▄   ▄▄▄▄   ▄▄▄▄▄▄     ▄▄▄▄   ▄▄▄",
    "███   ███ ▄██▀▀██▄ ███▀▀██▄ ▄██▀▀██▄ ███",
    "█████████ ███  ███ ███  ███ ███  ███ ███",
    "███▀▀▀███ ███▀▀███ ███  ███ ███▀▀███ ███",
    "███   ███ ███  ███ ██████▀  ███  ███ ████████",
];

/// Pick the largest pre-rendered half-block mask that fits inside
/// (max_w, max_h). Each mask was built offline from the reference artwork
/// (50% coverage, two vertical samples per cell), so runtime never
/// resamples, stretches or upscales the fish: it only steps down to the
/// next ready-made grid. Empty means even the smallest mask would not fit;
/// the caller then falls back to the plain "hadal" wordmark and /help hint.
fn splash_art(max_w: usize, max_h: usize) -> Vec<String> {
    if max_w == 0 || max_h == 0 {
        return Vec::new();
    }
    for mask in PUFFER_MASKS {
        let w = mask.iter().map(|l| l.chars().count()).max().unwrap_or(0);
        if w <= max_w && mask.len() <= max_h {
            return mask.iter().map(|l| (*l).to_string()).collect();
        }
    }
    Vec::new()
}

/// Lay the splash out inside one pane: art centred as a single block, then
/// a blank row and the two hint rows. The art is centred once on both axes
/// so its outline never shifts from line to line.
fn splash_layout(area: Rect) -> (Vec<String>, Rect, Rect, bool) {
    let max_w = area.width.saturating_sub(1) as usize;
    let max_h = area.height.saturating_sub(3) as usize;
    let mut art = splash_art(max_w, max_h);
    let mut wordmark = false;
    if art.is_empty() {
        let w = HADAL_WORDMARK
            .iter()
            .map(|l| l.chars().count())
            .max()
            .unwrap_or(0);
        if w <= max_w && HADAL_WORDMARK.len() <= max_h {
            art = HADAL_WORDMARK.iter().map(|l| (*l).to_string()).collect();
            wordmark = true;
        }
    }
    let art_h = (art.len() as u16).min(area.height);
    let top = area.height.saturating_sub(art_h.saturating_add(3)) / 2;
    let art_rect = Rect {
        x: area.x,
        y: area.y.saturating_add(top),
        width: area.width,
        height: art_h,
    };
    let hint_y = art_rect.y.saturating_add(art_rect.height);
    let hints = Rect {
        x: area.x,
        y: hint_y,
        width: area.width,
        height: (area.y + area.height).saturating_sub(hint_y),
    };
    (art, art_rect, hints, wordmark)
}

fn tokens_per_second<'a>(calls: impl Iterator<Item = &'a CallStat>) -> Option<f64> {
    let timed = calls.filter(|c| c.output > 0 && c.ms > 0);
    let (tokens, ms) = timed.fold((0, 0), |(t, m), c| (t + c.output, m + c.ms));
    (ms > 0).then(|| tokens as f64 * 1000.0 / ms as f64)
}

const NO_EFFORT: &str = "not supported by this model";

/// The frame shared by the small menus over the status bar.
fn menu_block(title: &'static str) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(palette::BORDER))
        .padding(Padding::horizontal(1))
        .title(title)
}

/// One row of such a menu; the highlight runs the full width.
fn menu_row(label: String, width: usize, highlighted: bool, current: bool) -> Line<'static> {
    let style = if highlighted {
        Style::default()
            .fg(Color::Black)
            .bg(palette::ACCENT)
            .add_modifier(Modifier::BOLD)
    } else if current {
        Style::default()
            .fg(palette::ACCENT)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(palette::TEXT)
    };
    Line::from(Span::styled(format!("{label:<width$}"), style))
}

/// A thin bar `cells` wide, filled to `pct`. Any use shows at least one cell.
fn usage_bar(pct: f64, cells: usize) -> Vec<Span<'static>> {
    let filled = ((pct / 100.0 * cells as f64).ceil().max(0.0) as usize).min(cells);
    vec![
        Span::styled("━".repeat(filled), Style::default().fg(palette::ACCENT)),
        Span::styled(
            "─".repeat(cells - filled),
            Style::default().fg(palette::BORDER),
        ),
    ]
}

fn draw_splash(frame: &mut Frame<'_>, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let (art, art_rect, hints, wordmark) = splash_layout(area);
    if !art.is_empty() && art_rect.height > 0 {
        let art_w = art.iter().map(|l| l.chars().count()).max().unwrap_or(0);
        let pad = (area.width as usize).saturating_sub(art_w) / 2;
        let indent = " ".repeat(pad);
        let style = if wordmark {
            Style::default().fg(palette::ACCENT)
        } else {
            Style::default()
        };
        let lines: Vec<Line> = art
            .iter()
            .map(|row| Line::from(Span::styled(format!("{indent}{row}"), style)))
            .collect();
        frame.render_widget(Paragraph::new(lines), art_rect);
    }
    if hints.height > 0 {
        let mut text = Text::default();
        text.lines.push(Line::from(""));
        if area.width >= 56 {
            text.lines.push(Line::from(vec![
                Span::styled(
                    "hadal",
                    Style::default()
                        .fg(palette::TEXT)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    " · inflated and ready  ·  type below, or ",
                    Style::default().fg(palette::MUTED),
                ),
                Span::styled("/help", Style::default().fg(palette::ACCENT)),
                Span::styled(" for commands", Style::default().fg(palette::MUTED)),
            ]));
            text.lines.push(Line::from(Span::styled(
                "hover the context bar · click approval ▾ to switch",
                Style::default().fg(palette::MUTED),
            )));
        } else {
            text.lines.push(Line::from(vec![
                Span::styled(
                    "hadal",
                    Style::default()
                        .fg(palette::TEXT)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" · type ", Style::default().fg(palette::MUTED)),
                Span::styled("/help", Style::default().fg(palette::ACCENT)),
            ]));
            text.lines.push(Line::from(Span::styled(
                "click approval ▾",
                Style::default().fg(palette::MUTED),
            )));
        }
        frame.render_widget(Paragraph::new(text).alignment(Alignment::Center), hints);
    }
}

/// One transcript line for a tool call: its name and what it acts on.
fn tool_line(name: &str, args: &serde_json::Value) -> String {
    let text = |key: &str| args.get(key).and_then(|v| v.as_str());
    let subject = match (text("command"), text("url"), text("query"), text("path")) {
        (Some(command), ..) => command.to_string(),
        (_, Some(url), ..) => url.to_string(),
        (_, _, Some(query), path) => {
            format!(
                "{query}{}",
                path.map(|p| format!(" in {p}")).unwrap_or_default()
            )
        }
        (.., Some(path)) => path.to_string(),
        _ if args.as_object().is_none_or(|o| o.is_empty()) => String::new(),
        _ => args.to_string(),
    };
    format!("{name}  {}", truncate(subject.trim(), 360))
}

/// Every argument of a tool call, laid out to be read before approving it.
fn call_details(args: &serde_json::Value) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    add_details(&mut out, args, "");
    out
}

fn add_details(out: &mut Vec<Line<'static>>, value: &serde_json::Value, indent: &str) {
    let Some(object) = value.as_object() else {
        out.extend(split_rows(&format!("{indent}{value}"), Style::default()));
        return;
    };
    // The command or target first, then whatever goes into it.
    let lead = ["command", "path", "method", "url", "old_text"];
    let first = lead.iter().filter_map(|k| object.get_key_value(*k));
    let rest = object.iter().filter(|(k, _)| !lead.contains(&k.as_str()));
    for (key, value) in first.chain(rest) {
        let sign = match key.as_str() {
            "old_text" => Some("- "),
            "new_text" => Some("+ "),
            _ => None,
        };
        match (value, sign) {
            (serde_json::Value::String(text), Some(sign)) => {
                for line in text.lines() {
                    let style = Style::default().fg(palette::MUTED);
                    let style = if sign == "+ " {
                        Style::default()
                    } else {
                        style
                    };
                    out.extend(split_rows(&format!("{indent}{sign}{line}"), style));
                }
            }
            (serde_json::Value::String(text), None) if key == "command" => {
                out.extend(split_rows(&format!("{indent}$ {text}"), Style::default()));
            }
            (serde_json::Value::String(text), None) if text.contains('\n') => {
                out.extend(split_rows(&format!("{indent}{key}:"), Style::default()));
                let body = text.lines().map(|l| format!("{indent}  {l}"));
                out.extend(split_rows(
                    &body.collect::<Vec<_>>().join("\n"),
                    Style::default(),
                ));
            }
            (serde_json::Value::String(text), None) => {
                out.extend(split_rows(
                    &format!("{indent}{key}: {text}"),
                    Style::default(),
                ));
            }
            (serde_json::Value::Array(items), _) => {
                out.extend(split_rows(&format!("{indent}{key}:"), Style::default()));
                for item in items {
                    add_details(out, item, &format!("{indent}  "));
                }
            }
            _ => out.extend(split_rows(
                &format!("{indent}{key}: {value}"),
                Style::default(),
            )),
        }
    }
}

fn pasted_image_path(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() || t.contains('\n') {
        return None;
    }
    let quoted =
        (t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\''));
    let inner = if quoted && t.len() >= 2 {
        &t[1..t.len() - 1]
    } else {
        t
    };
    // Unquoted prose that happens to end in .png is still prose.
    if !quoted && inner.contains(char::is_whitespace) {
        return None;
    }
    let ext = Path::new(inner)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif") {
        Some(inner.to_string())
    } else {
        None
    }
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

/// One measured width rule for every footer chip: brackets, one space, arrow.
/// No interior padding, so `[Low ▾]` and `[High ▾]` never look different.
fn chip(label: &str) -> String {
    format!("[{label} ▾]")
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
    // Windows canonicalize returns `\\?\C:\...`; strip the verbatim prefix so
    // home-relative shortening works and the footer never shows `//?/C:/`.
    let text = ws.to_string_lossy().to_string();
    let ws_norm = text.strip_prefix(r"\\?\").map(std::path::PathBuf::from);
    let ws = ws_norm.as_deref().unwrap_or(ws);
    let home = hadal_core::config::home_dir();
    let hh = hadal_core::config::hadal_home();
    let clean = |p: &Path| {
        p.components()
            .filter_map(|c| match c {
                std::path::Component::Normal(s) => Some(s.to_string_lossy().to_string()),
                std::path::Component::ParentDir => Some("..".to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/")
    };
    // Hadal home first: `~/.hadal/workspace` reads better than
    // `~\.hadal/workspace` and must not become `.\.hadal`.
    if ws == hh || ws.starts_with(&hh) {
        let rel = ws.strip_prefix(&hh).map(clean).unwrap_or_default();
        return if rel.is_empty() {
            "~/.hadal".to_string()
        } else {
            format!("~/.hadal/{rel}")
        };
    }
    if ws == home || ws.starts_with(&home) {
        let rel = ws.strip_prefix(&home).map(clean).unwrap_or_default();
        return if rel.is_empty() {
            "~".to_string()
        } else {
            format!("~/{rel}")
        };
    }
    // Not under home: keep the drive/root and use forward slashes.
    ws.to_string_lossy()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string()
}

fn truncate_left(s: &str, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max {
        return s.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let tail: String = chars[chars.len() - (max.saturating_sub(1))..]
        .iter()
        .collect();
    format!("…{tail}")
}

/// The branch checked out at `ws`, or `None` outside a repository and on a
/// detached HEAD. Read from `.git` because this is polled: starting `git` every
/// few seconds costs far more.
fn git_branch_of(ws: &Path) -> Option<String> {
    let dot_git = ws
        .ancestors()
        .map(|d| d.join(".git"))
        .find(|p| p.exists())?;
    let git_dir = if dot_git.is_file() {
        // Worktrees and submodules have a file that points at the directory.
        let link = std::fs::read_to_string(&dot_git).ok()?;
        dot_git.parent()?.join(link.strip_prefix("gitdir:")?.trim())
    } else {
        dot_git
    };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let branch = head.trim().strip_prefix("ref: refs/heads/")?;
    // What a repository with the reftable format has there instead.
    (branch != ".invalid").then(|| branch.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_that_grows_as_the_next_entry_arrives_is_measured_again() {
        let mut lines = VecDeque::from([TurnLine::new("assistant-stream", "one\n")]);
        let mut cache = WrapCache::default();
        cache.sync(&lines, 80, false);
        lines[0].text.push_str("two\nthree\nfour");
        lines[0].kind = "assistant";
        lines.push_back(TurnLine::new("system", "done"));
        let fresh = WrapCache::default().sync(&lines, 80, false);
        assert_eq!(cache.sync(&lines, 80, false), fresh);
        // And the cache is still right for what comes next.
        lines[1].text.push_str("\nmore");
        lines.push_back(TurnLine::new("user", "next"));
        let fresh = WrapCache::default().sync(&lines, 80, false);
        assert_eq!(cache.sync(&lines, 80, false), fresh);
    }

    #[test]
    fn the_branch_is_read_from_the_repository() {
        let dir = std::env::temp_dir().join(format!("hadal-branch-{}", Uuid::new_v4()));
        let (repo, tree) = (dir.join("repo"), dir.join("tree"));
        std::fs::create_dir_all(repo.join(".git/worktrees/tree")).unwrap();
        std::fs::create_dir_all(repo.join("src/deep")).unwrap();
        std::fs::create_dir_all(&tree).unwrap();
        let head = |at: &str, text: &str| std::fs::write(repo.join(at), text).unwrap();
        head(".git/HEAD", "ref: refs/heads/feat/one\n");
        head(".git/worktrees/tree/HEAD", "ref: refs/heads/two\n");
        std::fs::write(tree.join(".git"), "gitdir: ../repo/.git/worktrees/tree\n").unwrap();
        assert_eq!(
            git_branch_of(&repo.join("src/deep")).as_deref(),
            Some("feat/one")
        );
        assert_eq!(git_branch_of(&tree).as_deref(), Some("two"));
        head(".git/HEAD", "0123456789abcdef0123456789abcdef01234567\n");
        assert_eq!(git_branch_of(&repo), None);
        std::fs::remove_dir_all(dir).ok();
    }

    fn test_app() -> (App, Terminal<ratatui::backend::TestBackend>) {
        let dir = std::env::temp_dir().join(format!(
            "hadal-tui-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let paths = Paths::from_home(dir);
        paths.ensure().unwrap();
        let mut cfg = Config::default();
        cfg.providers.insert(
            "desk".into(),
            hadal_core::config::ProviderConfig {
                base_url: "http://127.0.0.1:9911/v1".into(),
                auth_mode: hadal_core::config::AuthMode::None,
                default_model: "mock-1".into(),
                models: vec!["mock-1".into()],
                ..Default::default()
            },
        );
        cfg.save(&paths).unwrap();
        let registry =
            std::sync::Arc::new(hadal_core::provider::ProviderRegistry::from_config(&cfg).unwrap());
        let store = std::sync::Arc::new(SqliteStore::open_memory().unwrap());
        let tools = std::sync::Arc::new(hadal_core::tools::default_registry());
        let ctx = hadal_core::tools::ToolCtx::new(
            paths.workspace.clone(),
            Vec::new(),
            64_000,
            Duration::from_secs(120),
            Vec::new(),
        );
        let agent = std::sync::Arc::new(Agent::new(
            registry,
            store,
            tools,
            cfg.agent.clone(),
            ctx,
            std::sync::Arc::new(hadal_core::agent::AutoApprover),
            ("desk".into(), "mock-1".into()),
        ));
        let session = {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(agent.create_session("Test"))
        }
        .unwrap();
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        let (approver, mode_handle) = approver_with_mode(tx);
        let _ = approver;
        let (bus, _) = tokio::sync::broadcast::channel(8);
        let mut app = App::new(agent, paths, bus, session, Vec::new(), rx, mode_handle);
        app.refresh_context_window();
        let terminal = Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        (app, terminal)
    }

    fn line_text(buffer: &ratatui::buffer::Buffer, y: u16) -> String {
        let mut out = String::new();
        for x in 0..buffer.area.width {
            out.push_str(buffer[(x, y)].symbol());
        }
        out
    }

    #[test]
    fn model_editor_override_beats_detected_and_resets() {
        let (mut app, _terminal) = test_app();
        app.editor = EditorState {
            provider: "desk".into(),
            model: "mock-1".into(),
            ..Default::default()
        };
        app.editor_set("context_window", Some(512_000));
        assert_eq!(
            app.agent
                .providers
                .model_meta("desk", "mock-1")
                .context_window,
            Some(512_000)
        );
        app.editor_set("context_window", None);
        assert_ne!(
            app.agent
                .providers
                .model_meta("desk", "mock-1")
                .context_window,
            Some(512_000)
        );
    }

    #[test]
    fn shell_and_http_switches_reach_the_agent() {
        let (mut app, _) = test_app();
        for (key, tool) in [("shell", "shell"), ("http", "http_fetch")] {
            app.settings_cycle(key);
            assert!(app.agent.tools.get(tool).is_none(), "{key} off");
            app.settings_cycle(key);
            assert!(app.agent.tools.get(tool).is_some(), "{key} on");
            app.settings_cycle(key);
            app.settings_reset(key);
            assert!(app.agent.tools.get(tool).is_some(), "{key} reset");
        }
    }

    #[test]
    fn tabs_keep_separate_transcripts() {
        let (mut app, _terminal) = test_app();
        let first = app.session.id;
        app.push("user", "first tab text");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let second = rt.block_on(app.agent.create_session("Second")).unwrap();
        app.open_tab(second.clone());
        assert!(!app.switch_to(second.id));
        app.push("user", "second tab text");
        assert!(app.switch_to(first));
        let text: Vec<&str> = app.lines.iter().map(|l| l.text.as_str()).collect();
        assert!(text.contains(&"first tab text"));
        assert!(!text.contains(&"second tab text"));
    }

    #[test]
    fn models_dialog_covers_the_splash() {
        let (mut app, mut terminal) = test_app();
        app.open_dialog(Dialog::Models, "");
        terminal.draw(|f| app.draw(f)).unwrap();
        let buf = terminal.backend().buffer();
        let geo = crate::picker::geometry(Rect::new(0, 0, 80, 24));
        for y in geo.panel.y..geo.panel.y + geo.panel.height {
            for x in geo.panel.x..geo.panel.x + geo.panel.width {
                let sym = buf[(x, y)].symbol();
                assert!(
                    !matches!(sym, "▀" | "▄" | "█"),
                    "splash glyph {sym:?} at ({x},{y}) inside the panel"
                );
            }
        }
    }

    #[test]
    fn long_replies_end_on_screen_at_every_size() {
        for (w, h) in [(80u16, 24u16), (100, 30), (120, 40)] {
            for bytes in [4_000usize, 25_600] {
                let (mut app, mut terminal) = test_app();
                terminal.backend_mut().resize(w, h);
                terminal.resize(Rect::new(0, 0, w, h)).unwrap();
                app.push("user", "count this");
                let mut body = "lorem ipsum dolor sit amet ".repeat(bytes / 25 + 1);
                body.push_str("HB3999 FINAL-MARKER");
                app.push("assistant", body);
                terminal.draw(|f| app.draw(f)).unwrap();
                let buf = terminal.backend().buffer();
                let all: Vec<String> = (0..h).map(|y| line_text(buf, y)).collect();
                assert!(
                    all.iter().any(|l| l.contains("FINAL-MARKER")),
                    "end marker off screen at {w}x{h}, {bytes} bytes: {all:?}"
                );
            }
        }
    }

    #[test]
    fn manual_scroll_holds_until_the_bottom() {
        let (mut app, mut terminal) = test_app();
        let mut body = "line ".repeat(2000);
        body.push_str("FINAL-MARKER");
        app.push("assistant", body);
        terminal.draw(|f| app.draw(f)).unwrap();
        assert!(app.follow_bottom);
        app.scroll_chat_page(-1);
        assert!(!app.follow_bottom, "page up must stop following");
        app.scroll_chat_page(1);
        app.scroll_chat_page(1);
        app.scroll_chat(u16::MAX as isize);
        assert!(app.follow_bottom, "reaching the bottom resumes following");
        terminal.draw(|f| app.draw(f)).unwrap();
        let buf = terminal.backend().buffer();
        let all: Vec<String> = (0..24).map(|y| line_text(buf, y)).collect();
        assert!(all.iter().any(|l| l.contains("FINAL-MARKER")));
    }

    #[test]
    #[ignore = "manual timing probe"]
    fn key_echo_median_at_4k() {
        for (w, h) in [(80u16, 24u16), (120, 40)] {
            let (mut app, mut terminal) = test_app();
            terminal.backend_mut().resize(w, h);
            terminal.resize(Rect::new(0, 0, w, h)).unwrap();
            app.lines.clear();
            for i in 0..4000usize {
                app.push(
                    if i % 2 == 0 { "assistant" } else { "tool" },
                    format!("entry {i} with some ordinary reply text"),
                );
            }
            let mut samples: Vec<f64> = Vec::new();
            for _ in 0..40 {
                app.input.push('x');
                app.cursor = app.input.chars().count();
                let t = Instant::now();
                terminal.draw(|f| app.draw(f)).unwrap();
                samples.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            samples.sort_by(f64::total_cmp);
            let median = samples[samples.len() / 2];
            eprintln!("key echo median {w}x{h}: {median:.2} ms (4k history)");
        }
    }

    fn screen(terminal: &Terminal<ratatui::backend::TestBackend>) -> Vec<String> {
        let buf = terminal.backend().buffer();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect())
            .collect()
    }

    #[test]
    fn a_result_sits_under_its_call_and_says_something() {
        let (mut app, mut terminal) = test_app();
        app.lines.clear();
        app.push("tool", "shell  echo hi");
        app.push(
            "tool-result",
            "exit_code: 0\nduration_ms: 3\n--- stdout ---\nhi\n",
        );
        app.fold_work(0, true);
        terminal.draw(|f| app.draw(f)).unwrap();
        let rows = screen(&terminal);
        let call = rows
            .iter()
            .position(|r| r.contains("shell  echo hi"))
            .unwrap();
        assert!(rows[call + 1].contains("+ hi"), "{}", rows[call + 1]);
    }

    /// The screen row that shows `text`.
    fn row_of(terminal: &Terminal<ratatui::backend::TestBackend>, text: &str) -> Option<usize> {
        screen(terminal).iter().position(|r| r.contains(text))
    }

    #[test]
    fn steps_fold_under_one_line_that_opens_and_closes() {
        let (mut app, mut terminal) = test_app();
        app.lines.clear();
        app.push("user", "go");
        app.push("thinking", "let me look");
        app.push("tool", "read_file  src/a.rs");
        app.push("tool-result", "fn a() {}");
        app.push("tool", "shell  cargo test");
        app.push("tool-error", "exit_code: 1\nboom\nbang");
        app.push("assistant", "It fails.");
        terminal.draw(|f| app.draw(f)).unwrap();
        let line = "Read a.rs, ran cargo test · 1 failed";
        let at = row_of(&terminal, &format!("+ {line}")).expect("folded line");
        assert!(row_of(&terminal, "→").is_none(), "steps start folded");
        assert!(row_of(&terminal, "It fails.").unwrap() == at + 2);
        // The header is what a click on its row finds.
        assert!(
            app.block_rows
                .borrow()
                .contains(&(at as u16 - app.body_top.get(), 1))
        );
        assert_eq!(app.block_rows.borrow().len(), 1);

        app.toggle_block(1);
        terminal.draw(|f| app.draw(f)).unwrap();
        assert_eq!(row_of(&terminal, &format!("- {line}")), Some(at));
        assert!(row_of(&terminal, "→ read_file  src/a.rs").unwrap() == at + 2);
        assert!(row_of(&terminal, "+ ✗ exit_code: 1 · 2 more lines").is_some());
        assert!(
            row_of(&terminal, "bang").is_none(),
            "each step folds by itself"
        );
        let error = app.lines.iter().position(|l| l.kind == "tool-error");
        app.toggle_block(error.unwrap());
        terminal.draw(|f| app.draw(f)).unwrap();
        assert!(row_of(&terminal, "bang").is_some());

        app.toggle_block(1);
        terminal.draw(|f| app.draw(f)).unwrap();
        assert!(row_of(&terminal, "→").is_none());
        assert_eq!(row_of(&terminal, "It fails."), Some(at + 2));
        // A lone step opens with its line.
        app.push("tool", "shell  echo hi");
        app.push("tool-result", "one\ntwo");
        app.toggle_block(app.lines.len() - 3);
        terminal.draw(|f| app.draw(f)).unwrap();
        assert!(row_of(&terminal, "      two").is_some());
    }

    #[test]
    fn opening_work_keeps_the_clicked_line_in_place() {
        let (mut app, mut terminal) = test_app();
        app.lines.clear();
        app.push("assistant", vec!["para"; 40].join("\n\n"));
        for n in 0..30 {
            app.push("tool", format!("read_file  {n}.rs"));
            app.push("tool-result", "text");
        }
        terminal.draw(|f| app.draw(f)).unwrap();
        let at = row_of(&terminal, "+ Read 30 files").unwrap();
        app.toggle_block(1);
        terminal.draw(|f| app.draw(f)).unwrap();
        assert_eq!(row_of(&terminal, "- Read 30 files"), Some(at));
        assert!(!app.follow_bottom);
        app.toggle_block(1);
        terminal.draw(|f| app.draw(f)).unwrap();
        assert_eq!(row_of(&terminal, "+ Read 30 files"), Some(at));
        assert!(app.follow_bottom, "closing it returns to the bottom");
    }

    #[test]
    fn a_message_sent_during_a_turn_waits_its_turn_on_screen() {
        let (mut app, mut terminal) = test_app();
        app.lines.clear();
        let message = |text: &str| vec![("user", text.to_string())];
        app.queued.push_back(message("first"));
        app.show_queued();
        app.turn_began();
        app.queued.push_back(message("second"));
        app.push("assistant", "answer one");
        terminal.draw(|f| app.draw(f)).unwrap();
        let live = row_of(&terminal, "esc to stop").expect("working line");
        assert_eq!(row_of(&terminal, "next: second"), Some(live + 1));
        assert!(row_of(&terminal, "▌ second").is_none());
        // The first turn ends and the second begins.
        app.busy = false;
        app.turn_started = None;
        app.status = "ready".into();
        app.turn_began();
        terminal.draw(|f| app.draw(f)).unwrap();
        assert!(app.busy, "Esc stops it");
        assert!(row_of(&terminal, "esc to stop").is_some());
        assert!(row_of(&terminal, "next:").is_none());
        assert!(row_of(&terminal, "▌ second") > row_of(&terminal, "answer one"));
        // A turn that fails before it begins still shows its message.
        app.queued.push_back(message("third"));
        let rt = tokio::runtime::Runtime::new().unwrap();
        let sid = app.session.id;
        rt.block_on(app.finalize_tab(sid, false, Some("no such provider".into())));
        let last: Vec<_> = app.lines.iter().rev().take(2).map(|l| &*l.text).collect();
        assert_eq!(last, ["no such provider", "third"]);
    }

    #[test]
    fn the_up_arrow_brings_back_messages_from_any_chat() {
        let (mut app, _terminal) = test_app();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let other = app.agent.create_session("other").await.unwrap().id;
            for text in ["older", "newer\ntwo lines"] {
                let message = hadal_core::model::ChatMessage::user(text);
                app.agent
                    .store
                    .append_message(other, &message)
                    .await
                    .unwrap();
            }
            app.queued.push_back(vec![("user", "waiting".into())]);
            app.input = "draft".into();
            for expected in ["waiting", "newer\ntwo lines", "older", "older"] {
                app.arrow(true).await;
                assert_eq!(app.input, expected);
            }
            for expected in ["newer\ntwo lines", "waiting", "draft", "draft"] {
                app.arrow(false).await;
                assert_eq!(app.input, expected);
            }
            // Once it is being edited, the arrow moves within the message.
            app.input = "one\ntwo".into();
            app.cursor = 7;
            app.arrow(true).await;
            assert_eq!((app.input.as_str(), app.cursor), ("one\ntwo", 3));
        });
    }

    #[test]
    fn help_opens_at_its_first_line() {
        let (mut app, mut terminal) = test_app();
        app.push("assistant", vec!["para"; 40].join("\n\n"));
        draw_at(&mut app, &mut terminal, 80, 24);
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(app.run_action("/help"));
        draw_at(&mut app, &mut terminal, 80, 24);
        assert!(row_of(&terminal, "commands (Ctrl+P").unwrap() <= 3);
        // The next command's answer is on screen again.
        rt.block_on(app.run_action("/status"));
        draw_at(&mut app, &mut terminal, 80, 24);
        assert!(row_of(&terminal, "provider/model:").is_some());
    }

    #[test]
    fn the_message_box_shows_its_lines_and_follows_the_cursor() {
        let (mut app, mut terminal) = test_app();
        app.input = (1..=9)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        app.cursor = app.input.chars().count();
        draw_at(&mut app, &mut terminal, 80, 24);
        let nine = row_of(&terminal, "line 9").unwrap();
        assert_eq!(row_of(&terminal, "line 5"), Some(nine - 4));
        assert!(row_of(&terminal, "line 4").is_none());
        app.cursor = 0;
        draw_at(&mut app, &mut terminal, 80, 24);
        assert!(row_of(&terminal, "› line 1").is_some());
    }

    #[test]
    fn every_setting_shows_a_value_and_limits_apply_at_once() {
        let (mut app, _terminal) = test_app();
        for section in 0..app.settings_sections().len() {
            assert!(!app.settings_rows(section).is_empty());
        }
        app.settings_cycle("step_limit");
        app.settings_edit = Some(("step_limit".into(), "7".into()));
        app.settings_commit_edit();
        assert_eq!(app.config.agent.max_steps, 7);
        app.settings_edit = Some(("step_limit".into(), "0".into()));
        app.settings_commit_edit();
        assert_eq!(app.config.agent.max_steps, 7, "zero is refused");
        app.settings_cycle("animations");
        assert!(!app.animated());
        assert!(app.enter_sends());
        app.settings_cycle("enter_to_send");
        assert!(!app.enter_sends());
    }

    #[test]
    fn a_running_turn_says_so_under_the_chat() {
        let (mut app, mut terminal) = test_app();
        app.lines.clear();
        app.push("user", "go");
        terminal.draw(|f| app.draw(f)).unwrap();
        assert!(row_of(&terminal, "esc to stop").is_none());
        app.busy = true;
        app.status = "working".into();
        app.turn_started = Some(Instant::now());
        terminal.draw(|f| app.draw(f)).unwrap();
        let you = row_of(&terminal, "▌ go").unwrap();
        assert_eq!(row_of(&terminal, "…  0s · esc to stop"), Some(you + 2));
        app.push("tool", "shell  cargo test");
        app.status = "tool".into();
        terminal.draw(|f| app.draw(f)).unwrap();
        assert!(row_of(&terminal, "Running cargo test…").is_some());
        // A long chat keeps it on screen, below the last line.
        app.push("assistant", vec!["para"; 60].join("\n\n"));
        for (w, h) in [(80, 24), (140, 40), (40, 10)] {
            draw_at(&mut app, &mut terminal, w, h);
            let live = row_of(&terminal, "Running cargo test…").expect("working line");
            let last = screen(&terminal).iter().rposition(|r| r.contains("para"));
            assert_eq!(last, Some(live - 2), "{w}x{h}");
        }
        app.turn_started = None;
        app.busy = false;
        terminal.draw(|f| app.draw(f)).unwrap();
        assert!(row_of(&terminal, "Running cargo test…").is_none());
    }

    #[test]
    fn tool_calls_read_as_text_not_json() {
        let args = serde_json::json!({"command": "echo hi"});
        assert_eq!(tool_line("shell", &args), "shell  echo hi");
        let args = serde_json::json!({
            "path": "a.txt",
            "edits": [{"old_text": "one", "new_text": "two"}],
        });
        assert_eq!(tool_line("apply_patch", &args), "apply_patch  a.txt");
        let shown: Vec<String> = call_details(&args).iter().map(|l| l.to_string()).collect();
        assert_eq!(shown, ["path: a.txt", "edits:", "  - one", "  + two"]);
    }

    #[test]
    fn finishing_a_turn_keeps_what_its_events_put_on_screen() {
        let (mut app, _) = test_app();
        app.lines.clear();
        app.push("assistant", "the reply");
        app.push("system", "done · 5ms");
        let sid = app.session.id;
        let rt = test_runtime();
        rt.block_on(app.finalize_tab(sid, false, None));
        rt.block_on(app.finalize_tab(sid, false, Some("boom".into())));
        let lines: Vec<_> = app.lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(lines, ["the reply", "done · 5ms", "boom"]);
    }

    #[test]
    fn newlines_and_indentation_survive_in_the_transcript() {
        let (mut app, mut terminal) = test_app();
        app.lines.clear();
        app.push("user", "u-first\nu-second");
        app.push("assistant", "alpha\n\n\tbravo");
        terminal.draw(|f| app.draw(f)).unwrap();
        let rows = screen(&terminal);
        let row = |word: &str| rows.iter().position(|r| r.contains(word)).unwrap();
        assert_eq!(row("u-second"), row("u-first") + 1);
        assert_eq!(row("bravo"), row("alpha") + 2);
        assert!(rows[row("bravo")].contains("    bravo"));
    }

    #[test]
    fn a_streaming_reply_stays_pinned_to_its_last_line() {
        let (mut app, mut terminal) = test_app();
        app.lines.clear();
        app.push("assistant-stream", "line 0");
        for i in 1..300 {
            let text = &mut app.lines.back_mut().unwrap().text;
            if i % 5 == 0 {
                text.push('\n');
            }
            text.push_str(&format!("\nline {i}"));
            if i % 7 == 0 {
                text.push_str(&" long words that wrap".repeat(12));
            }
            terminal.draw(|f| app.draw(f)).unwrap();
        }
        assert!(screen(&terminal).iter().any(|r| r.contains("line 299")));
        // Measuring only the new lines gives the same total as measuring all.
        let incremental = app.wrap_cache.borrow().total;
        app.wrap_cache.borrow_mut().clear();
        terminal.draw(|f| app.draw(f)).unwrap();
        assert_eq!(app.wrap_cache.borrow().total, incremental);
    }

    #[test]
    #[ignore = "manual timing probe"]
    fn long_reply_draw_cost() {
        let (mut app, mut terminal) = test_app();
        for paragraphs in [50usize, 250, 1000] {
            app.lines.clear();
            app.wrap_cache.borrow_mut().clear();
            let block = "Some ordinary reply text with `code` and a few more words to wrap.\n\n```rust\nlet x = 1;\n```\n\n";
            app.push("assistant-stream", block.repeat(paragraphs));
            terminal.draw(|f| app.draw(f)).unwrap();
            let mut samples = Vec::new();
            for _ in 0..20 {
                app.lines.back_mut().unwrap().text.push_str(" more");
                let t = Instant::now();
                terminal.draw(|f| app.draw(f)).unwrap();
                samples.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            samples.sort_by(f64::total_cmp);
            let bytes = app.lines.back().unwrap().text.len();
            println!("streaming draw, {bytes} bytes: {:.2} ms", samples[10]);
        }
    }

    #[test]
    fn idle_never_requests_a_tick() {
        let (mut app, mut terminal) = test_app();
        app.busy = false;
        app.turn_started = None;
        app.pending_approval = None;
        assert!(!app.needs_tick(), "idle must not tick");
        terminal.draw(|f| app.draw(f)).unwrap();
        app.push("assistant", "hello");
        assert!(!app.needs_tick(), "finishing a reply returns to idle");
        app.busy = true;
        app.turn_started = Some(Instant::now());
        assert!(app.needs_tick(), "active turn advances its clock");
    }

    fn assert_no_green(buf: &ratatui::buffer::Buffer, what: &str) {
        let banned = [
            Color::Green,
            Color::LightGreen,
            Color::Yellow,
            Color::LightYellow,
            Color::Red,
            Color::LightRed,
        ];
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                let fg = buf[(x, y)].fg;
                assert!(
                    !banned.contains(&fg),
                    "{what}: banned colour {fg:?} at ({x},{y})"
                );
                if let Color::Rgb(r, g, b) = fg {
                    assert!(
                        !(g > r + 16 && g > b + 16),
                        "{what}: green tint at ({x},{y})"
                    );
                    assert!(
                        !(r > 160 && g > 160 && b < 80),
                        "{what}: lime tint at ({x},{y})"
                    );
                }
                let bg = buf[(x, y)].bg;
                if let Color::Rgb(r, g, b) = bg {
                    assert!(
                        !(g > r + 16 && g > b + 16),
                        "{what}: green background at ({x},{y})"
                    );
                }
            }
        }
    }

    #[test]
    fn palette_has_no_green_on_any_screen() {
        let (mut app, mut terminal) = test_app();
        app.push("user", "hello");
        app.push("cmd", "/doctor ok");
        app.push("error", "something failed");
        app.push("assistant", "reply body stays high contrast");
        terminal.draw(|f| app.draw(f)).unwrap();
        assert_no_green(terminal.backend().buffer(), "transcript");

        app.open_dialog(Dialog::Models, "");
        terminal.draw(|f| app.draw(f)).unwrap();
        assert_no_green(terminal.backend().buffer(), "models picker");

        app.close_dialog();
        app.start_settings();
        terminal.draw(|f| app.draw(f)).unwrap();
        assert_no_green(terminal.backend().buffer(), "settings");
    }

    #[test]
    fn resumed_session_shows_the_last_id() {
        let (mut app, mut terminal) = test_app();
        // Leftover offset from the previous session (the old bug).
        app.scroll = 2010;
        app.follow_bottom = true;
        app.lines.clear();
        app.wrap_cache.borrow_mut().clear();
        app.push("user", "old turn");
        app.push("assistant", "HB2010");
        for i in 0..300 {
            app.push("assistant", format!("filler reply {i}"));
        }
        app.push("user", "new turn");
        app.push("assistant", "HB3999");
        terminal.draw(|f| app.draw(f)).unwrap();
        let buf = terminal.backend().buffer();
        let all: Vec<String> = (0..24).map(|y| line_text(buf, y)).collect();
        assert!(
            all.iter().any(|l| l.contains("HB3999")),
            "last message not shown on resume: {all:?}"
        );
        assert!(
            !all.iter().any(|l| l.contains("HB2010")),
            "stale first message still on screen: {all:?}"
        );
    }

    #[test]
    fn status_rows_are_clean_at_80_columns() {
        let (mut app, mut terminal) = test_app();
        terminal.draw(|f| app.draw(f)).unwrap();
        let buf = terminal.backend().buffer();
        let all: Vec<String> = (0..24).map(|y| line_text(buf, y)).collect();
        let chip_row = all
            .iter()
            .find(|l| l.contains("[desk/mock-1"))
            .cloned()
            .expect("model chip missing");
        assert!(
            chip_row.contains("[Auto"),
            "effort chip missing: {chip_row:?}"
        );
        assert!(
            !all.iter().any(|l| l.contains("~/.hadal ·")),
            "session id leaked"
        );
        assert!(
            !chip_row.contains("ready"),
            "footer duplicates header state"
        );
        assert!(
            !chip_row.contains("cache"),
            "empty cache in footer: {chip_row:?}"
        );
        // Chips and approval fit inside the terminal.
        let m = app.model_rect.borrow().unwrap();
        let e = app.effort_rect.borrow().unwrap();
        let a = app.approval_rect.borrow().unwrap();
        assert!(m.x + m.width <= 80);
        assert!(e.x + e.width <= 80);
        assert!(a.x + a.width <= 80);
        assert!(m.x + m.width <= e.x, "model chip overlaps effort chip");
        assert!(e.x + e.width <= a.x, "effort chip overlaps approval chip");
    }

    #[test]
    fn full_app_draws_at_every_size() {
        for (w, h) in [
            (80u16, 24u16),
            (100, 30),
            (120, 40),
            (60, 20),
            (100, 12),
            (100, 11),
            (60, 8),
        ] {
            let (mut app, mut terminal) = test_app();
            terminal.backend_mut().resize(w, h);
            terminal.resize(Rect::new(0, 0, w, h)).unwrap();
            // Three tabs: the strip plus its spacer eats two body rows.
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            for name in ["Second", "Third"] {
                let s = rt.block_on(app.agent.create_session(name)).unwrap();
                app.open_tab(s);
            }
            // Splash first: the first frame of a fresh session is the risky one.
            terminal
                .draw(|f| app.draw(f))
                .unwrap_or_else(|e| panic!("splash draw failed at {w}x{h}: {e}"));
            app.push("user", "hello");
            app.push("assistant", "reply");
            terminal
                .draw(|f| app.draw(f))
                .unwrap_or_else(|e| panic!("draw failed at {w}x{h}: {e}"));
        }
    }

    #[test]
    fn tabs_close_and_restore_keep_one_session() {
        let (mut app, _terminal) = test_app();
        let first = app.session.id.clone();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let second = rt.block_on(app.agent.create_session("Second")).unwrap();
        app.open_tab(second.clone());
        let _ = app.switch_to(second.id);
        assert_eq!(app.tabs.len(), 2);

        // Ctrl+W closes the active tab and switches to the neighbour.
        assert!(app.close_tab());
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.closed_tabs.len(), 1);
        assert_eq!(app.session.id, first);

        // Ctrl+Shift+T restores it as the active tab.
        app.restore_tab();
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.session.id, second.id);
        assert!(app.closed_tabs.is_empty());

        // The last tab is never closed.
        assert!(app.close_tab());
        assert_eq!(app.tabs.len(), 1);
        assert!(!app.close_tab(), "last tab must stay open");
        assert_eq!(app.tabs.len(), 1);
    }

    #[test]
    fn tab_strip_is_accented_with_a_blank_spacer() {
        let (mut app, mut terminal) = test_app();
        app.config.ui.overrides.tabs = Some("on".into());
        terminal.draw(|f| app.draw(f)).unwrap();
        let buf = terminal.backend().buffer();
        let lines: Vec<String> = (0..24).map(|y| line_text(buf, y)).collect();
        assert!(
            lines[0].contains("Test"),
            "tab strip missing title: {:?}",
            lines[0]
        );
        assert!(
            lines[1].trim().is_empty(),
            "no blank row under the strip: {:?}",
            lines[1]
        );
        assert!(
            !lines[2].contains("Test"),
            "header repeats the tab title: {:?}",
            lines[2]
        );
        // Selected tab is cyan text, never a reversed/filled slab.
        let x = lines[0].find("Test").unwrap() as u16;
        let cell = &buf[(x, 0)];
        assert_eq!(cell.fg, palette::ACCENT, "selected tab is not the accent");
        assert!(
            !cell.modifier.contains(Modifier::REVERSED),
            "tab chip is a solid slab"
        );
        assert_eq!(cell.bg, Color::Reset, "tab chip paints a background");
    }

    #[test]
    fn effort_chips_use_one_width_rule() {
        let (mut app, mut terminal) = test_app();
        app.editor = EditorState {
            provider: "desk".into(),
            model: "mock-1".into(),
            ..Default::default()
        };
        app.editor_set("supports_effort", Some(1));
        for (effort, label) in [
            (Effort::Auto, "Auto"),
            (Effort::Off, "Off"),
            (Effort::Low, "Low"),
            (Effort::Medium, "Medium"),
            (Effort::High, "High"),
            (Effort::Max, "Max"),
        ] {
            app.session.effort = effort;
            terminal.draw(|f| app.draw(f)).unwrap();
            let buf = terminal.backend().buffer();
            let row = (0..24)
                .map(|y| line_text(buf, y))
                .find(|l| l.contains("[desk/mock-1"))
                .expect("model chip missing");
            let want = chip(label);
            assert!(row.contains(&want), "{label}: {:?} missing {want:?}", row);
            assert!(
                !row.contains(&format!("[{label}  ")),
                "{label}: interior padding in {:?}",
                row
            );
            let m = app.model_rect.borrow().unwrap();
            let e = app.effort_rect.borrow().unwrap();
            assert_eq!(
                e.width as usize,
                want.chars().count(),
                "{label}: chip width"
            );
            assert_eq!(e.x, m.x + m.width + 1, "{label}: chip gap is not one cell");
        }
    }

    #[test]
    fn long_model_and_effort_chips_fit_80_columns() {
        let (mut app, mut terminal) = test_app();
        let provider = "provider-with-a-long-name";
        let model = "model-with-a-very-long-context-id-128k-preview";
        app.session.provider = provider.into();
        app.session.model = model.into();
        app.editor = EditorState {
            provider: provider.into(),
            model: model.into(),
            ..Default::default()
        };
        app.editor_set("supports_effort", Some(1));
        app.session.effort = Effort::Max;
        terminal.draw(|f| app.draw(f)).unwrap();
        let buf = terminal.backend().buffer();
        let row = (0..24)
            .map(|y| line_text(buf, y))
            .find(|l| l.contains("[provider-with"))
            .expect("model chip missing");
        assert!(row.contains(&chip("Max")), "effort chip missing: {row:?}");
        assert!(!row.contains("  ▾"), "double space in chips: {row:?}");
        let m = app.model_rect.borrow().unwrap();
        let e = app.effort_rect.borrow().unwrap();
        let a = app.approval_rect.borrow().unwrap();
        assert!(m.x + m.width <= e.x, "model overlaps effort");
        assert!(e.x + e.width <= a.x, "effort overlaps approval");
        assert!(m.x + m.width <= 80 && e.x + e.width <= 80 && a.x + a.width <= 80);
        assert!(m.width >= 8, "model chip got squeezed away: {}", m.width);
    }

    #[test]
    fn zero_state_hides_empty_stats() {
        let (mut app, mut terminal) = test_app();
        terminal.draw(|f| app.draw(f)).unwrap();
        let buf = terminal.backend().buffer();
        let all: Vec<String> = (0..24).map(|y| line_text(buf, y)).collect();
        let text = all.join("\n");
        assert!(!text.contains("cache"), "cache shown with no usage");
        assert!(!text.contains("tok/s"), "TPS shown while idle");
        assert!(!text.contains("R0"), "raw cached counter shown");
        assert!(
            app.ctx_rect.borrow().is_none(),
            "empty context bar still paints"
        );
        assert!(!text.contains("0%"), "zero context percent shown");

        // A session that drops back to zero must clear the old hit rect.
        app.ctx_window = 1_000;
        app.ctx_last = 5;
        terminal.draw(|f| app.draw(f)).unwrap();
        assert!(app.ctx_rect.borrow().is_some(), "ring hidden while in use");
        app.ctx_last = 0;
        terminal.draw(|f| app.draw(f)).unwrap();
        assert!(
            app.ctx_rect.borrow().is_none(),
            "stale ring rect survived a zero session"
        );
    }

    #[test]
    fn picker_rows_fit_and_last_row_is_hittable() {
        use crate::picker::{Row, View};
        let rows: Vec<Row> = (0..120)
            .map(|i| {
                Row::item(
                    format!("vendor/model-{i}-long-context"),
                    format!("provider-{i}"),
                    (format!("provider-{i}"), format!("model-{i}")),
                    i == 4,
                )
            })
            .collect();
        for (w, h) in [(80u16, 24u16), (100, 30), (120, 40)] {
            let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
            let mut last: Option<Rect> = None;
            terminal
                .draw(|f| {
                    let view = View {
                        title: "Select model",
                        query: "",
                        placeholder: "Search models",
                        rows: &rows,
                        index: rows.len() - 1,
                        scroll: rows.len() - 1,
                        detail: "provider-119/model-119    120/120",
                        footer: &["ctrl+a connect", "ctrl+f favorite", "enter select"],
                        error: None,
                    };
                    last = crate::picker::draw(f, f.area(), &view)
                        .get(rows.len() - 1)
                        .copied()
                        .flatten();
                })
                .unwrap();
            assert!(last.is_some(), "last row is not hittable at {w}x{h}");
        }
    }
    use ratatui::backend::TestBackend;
    #[test]
    fn display_path_hides_verbatim_prefix_and_left_truncates() {
        let p = display_path(Path::new(r"\\?\C:\Users\someone\project"));
        assert!(!p.contains("//?/"), "{p}");
        assert!(p.ends_with("project"));
        assert_eq!(truncate_left("abcdef", 4), "…def");
    }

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
    fn approval_parse() {
        assert_eq!(ApprovalChoice::parse("smart"), Some(ApprovalChoice::Smart));
        assert_eq!(
            ApprovalChoice::parse("full access"),
            Some(ApprovalChoice::Full)
        );
        assert_eq!(
            ApprovalChoice::parse("always-ask"),
            Some(ApprovalChoice::Ask)
        );
    }
    #[test]
    fn puffer_masks_keep_cell_aspect_and_never_upscale() {
        // Half-block masks are built for 1x2 cells: width / rows ~= 2.36.
        for mask in PUFFER_MASKS {
            let w = mask.iter().map(|l| l.chars().count()).max().unwrap_or(0);
            let h = mask.len();
            assert!(w > 0 && h > 0, "empty mask");
            let ratio = w as f64 / h as f64;
            assert!(
                (2.2..=2.6).contains(&ratio),
                "mask {w}x{h} warps cells: {ratio:.2}"
            );
        }
        // The biggest terminal still gets the natural 78-column art, never more.
        for (mw, mh) in [(78usize, 33usize), (120, 40), (200, 60), (500, 500)] {
            let out = splash_art(mw, mh);
            assert!(!out.is_empty(), "no art at {mw}x{mh}");
            let w = out.iter().map(|l| l.chars().count()).max().unwrap_or(0);
            assert!(w <= mw, "too wide at {mw}x{mh}: {w}");
            assert!(out.len() <= mh, "too tall at {mw}x{mh}: {} rows", out.len());
            assert!(w <= 78, "upscaled past natural size at {mw}x{mh}: {w}");
        }
    }

    #[test]
    fn puffer_steps_down_on_small_terminals() {
        // Pane sizes the app hands the splash at these terminal sizes.
        let cases = [
            ((78usize, 17usize), (30usize, 13usize)),
            ((98, 23), (44, 19)),
            ((86, 33), (68, 29)),
            ((166, 53), (78, 33)),
        ];
        for ((pw, ph), (want_w, want_h)) in cases {
            let out = splash_art(pw - 1, ph - 3);
            let w = out.iter().map(|l| l.chars().count()).max().unwrap_or(0);
            assert_eq!(
                (w, out.len()),
                (want_w, want_h),
                "wrong tier at pane {pw}x{ph}"
            );
        }
        assert!(splash_art(17, 14).is_empty(), "tiny pane should fall back");
    }

    fn fish_rows(width: u16, height: u16) -> Vec<String> {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw_splash(f, f.area())).unwrap();
        let buf = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect()
    }

    fn is_fish(sym: &str) -> bool {
        matches!(sym, "█" | "▀" | "▄")
    }

    fn fish_bounds(rows: &[String]) -> Option<(usize, usize, usize, usize)> {
        let mut min_x = usize::MAX;
        let mut max_x = 0usize;
        let mut min_y = usize::MAX;
        let mut max_y = 0usize;
        let mut found = false;
        for (y, row) in rows.iter().enumerate() {
            for (x, ch) in row.chars().enumerate() {
                if is_fish(&ch.to_string()) {
                    found = true;
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
        }
        found.then_some((min_x, max_x, min_y, max_y))
    }

    #[test]
    fn splash_renders_centred_at_standard_sizes() {
        // Body-pane sizes at 80x24, 100x30, 120x40 and 200x60.
        let cases = [
            ((78u16, 17u16), (30usize, 13usize)),
            ((98, 23), (44, 19)),
            ((86, 33), (68, 29)),
            ((166, 53), (78, 33)),
        ];
        for ((w, h), (art_w, art_h)) in cases {
            let rows = fish_rows(w, h);
            let (min_x, max_x, min_y, max_y) =
                fish_bounds(&rows).unwrap_or_else(|| panic!("no fish at {w}x{h}"));
            assert_eq!(
                (max_x - min_x + 1, max_y - min_y + 1),
                (art_w, art_h),
                "wrong art box at {w}x{h}"
            );
            let left = min_x;
            let right = w as usize - 1 - max_x;
            assert!(
                left.abs_diff(right) <= 1,
                "not horizontally centred at {w}x{h}: {left} vs {right}"
            );
            // artwork plus blank and two hint rows is centred vertically too
            let group_top = min_y;
            let group_bottom = (h as usize).saturating_sub(max_y + 4);
            assert!(
                group_top.abs_diff(group_bottom) <= 1,
                "not vertically centred at {w}x{h}: {group_top} vs {group_bottom}"
            );
            let below = rows
                .iter()
                .skip(max_y + 1)
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            assert!(
                below.contains("hadal"),
                "hint missing below the fish at {w}x{h}"
            );
            assert!(below.contains("/help"), "/help hint missing at {w}x{h}");
            // every art row starts at the same block x, so the outline never drifts
            let art = splash_art(w.saturating_sub(1) as usize, h.saturating_sub(3) as usize);
            let art_w = art.iter().map(|l| l.chars().count()).max().unwrap_or(0);
            let pad = (w as usize).saturating_sub(art_w) / 2;
            for (i, line) in art.iter().enumerate() {
                let indent = line.chars().take_while(|c| *c == ' ').count();
                let expected = pad + indent;
                let actual = rows[min_y + i]
                    .chars()
                    .position(|c| is_fish(&c.to_string()))
                    .unwrap_or(expected);
                assert_eq!(actual, expected, "row {i} shifted at {w}x{h}");
            }
        }
    }

    #[test]
    fn wordmark_fallback_renders_and_clears_the_editor() {
        // 60 columns is narrower than the puffer's smallest mask width at
        // this height, so the block wordmark is used instead.
        let rows = fish_rows(60, 10);
        let (min_x, max_x, min_y, max_y) =
            fish_bounds(&rows).unwrap_or_else(|| panic!("no wordmark at 60x10"));
        assert_eq!(
            (max_x - min_x + 1, max_y - min_y + 1),
            (45, 5),
            "wordmark cropped"
        );
        let below = rows
            .iter()
            .skip(max_y + 1)
            .cloned()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(below.contains("hadal"), "wordmark hint line missing");
        assert!(below.contains("/help"), "/help hint missing");

        // Same fallback inside a body pane with an editor below it.
        let backend = TestBackend::new(80, 14);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                draw_splash(
                    f,
                    Rect {
                        x: 0,
                        y: 0,
                        width: 80,
                        height: 10,
                    },
                );
                f.render_widget(
                    Paragraph::new("> "),
                    Rect {
                        x: 0,
                        y: 10,
                        width: 80,
                        height: 3,
                    },
                );
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        for y in 10..14u16 {
            for x in 0..80u16 {
                assert!(
                    !is_fish(buf[(x, y)].symbol()),
                    "wordmark overlapped the editor at y={y}"
                );
            }
        }
        assert!(buf[(0, 10)].symbol().contains('>'), "editor not drawn");
    }

    #[test]
    fn splash_tiny_terminal_uses_wordmark_and_resize_refits() {
        let rows = fish_rows(18, 17);
        assert!(fish_bounds(&rows).is_none(), "tiny pane still drew art");
        let text = rows.join(" ");
        assert!(text.contains("hadal"), "wordmark missing on tiny pane");
        assert!(text.contains("/help"), "/help hint missing on tiny pane");

        let backend = TestBackend::new(86, 33);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw_splash(f, f.area())).unwrap();
        terminal.backend_mut().resize(78, 17);
        terminal.resize(Rect::new(0, 0, 78, 17)).unwrap();
        terminal.draw(|f| draw_splash(f, f.area())).unwrap();
        let buf = terminal.backend().buffer();
        let rows: Vec<String> = (0..17)
            .map(|y| {
                (0..78)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect();
        let (min_x, max_x, min_y, max_y) = fish_bounds(&rows).expect("no fish after resize");
        assert_eq!(
            (max_x - min_x + 1, max_y - min_y + 1),
            (30, 13),
            "resize did not refit"
        );
    }

    #[test]
    fn splash_stays_inside_its_pane() {
        // Wide layout: body pane 86 wide, then a 32-column sidebar and an editor strip.
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                let body = Rect {
                    x: 1,
                    y: 1,
                    width: 86,
                    height: 33,
                };
                draw_splash(f, body);
                let sidebar = Rect {
                    x: 87,
                    y: 1,
                    width: 32,
                    height: 33,
                };
                f.render_widget(Paragraph::new("side"), sidebar);
                let editor = Rect {
                    x: 1,
                    y: 34,
                    width: 118,
                    height: 3,
                };
                f.render_widget(Paragraph::new("> "), editor);
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        for y in 0..40u16 {
            for x in 0..120u16 {
                let sym = buf[(x, y)].symbol();
                if is_fish(sym) {
                    assert!(x >= 1 && x < 87, "fish leaked into sidebar at x={x}");
                    assert!(y >= 1 && y < 34, "fish leaked into editor at y={y}");
                }
            }
        }
        assert!(buf[(87, 1)].symbol().contains('s'), "sidebar not drawn");
    }

    #[test]
    #[ignore = "manual timing probe"]
    fn streaming_append_cost() {
        let delta = "abcd";
        let n = 4096;
        let start = std::time::Instant::now();
        let mut old = String::new();
        for _ in 0..n {
            old.push_str(delta);
            std::hint::black_box(old.clone());
        }
        let old_ms = start.elapsed().as_secs_f64() * 1000.0;

        let start = std::time::Instant::now();
        let mut new = String::new();
        for _ in 0..n {
            new.push_str(delta);
        }
        std::hint::black_box(&new);
        let new_ms = start.elapsed().as_secs_f64() * 1000.0;
        println!("stream append: old {old_ms:.3} ms, new {new_ms:.3} ms for {n} deltas");
        assert!(new_ms < old_ms, "append did not beat the prefix clone");
    }

    #[test]
    fn fmt_tokens_large() {
        assert_eq!(fmt_tokens(1_500_000), "1.5M");
    }

    fn test_runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    /// Create sessions, open each as a tab and refresh the sidebar list.
    fn seed_sessions(app: &mut App, names: &[&str]) -> Vec<Uuid> {
        let rt = test_runtime();
        let mut ids = vec![app.session.id];
        for name in names {
            let s = rt.block_on(app.agent.create_session(name)).unwrap();
            ids.push(s.id);
            app.open_tab(s);
        }
        app.sessions = rt
            .block_on(app.agent.store.list_sessions(50))
            .unwrap_or_default();
        ids
    }

    fn draw_at(
        app: &mut App,
        terminal: &mut Terminal<ratatui::backend::TestBackend>,
        w: u16,
        h: u16,
    ) {
        terminal.backend_mut().resize(w, h);
        terminal.resize(Rect::new(0, 0, w, h)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
    }

    #[test]
    fn click_plus_opens_a_tab_at_80x24() {
        let (mut app, mut terminal) = test_app();
        seed_sessions(&mut app, &["Second", "Third"]);
        draw_at(&mut app, &mut terminal, 80, 24);

        let plus = app.plus_rect.borrow().expect("add-tab button has no rect");
        assert_eq!(plus.width, 3, "hit area must include one cell of padding");
        assert!(plus.x + plus.width <= 80, "plus must fit 80 columns");

        let before = app.tabs.len();
        assert!(
            app.click_tab_strip(plus.x, plus.y),
            "click on + not consumed"
        );
        let action = app
            .pending_action
            .take()
            .expect("click on + queued no action");
        assert_eq!(action, "/new");
        test_runtime().block_on(app.run_action(&action));
        assert_eq!(app.tabs.len(), before + 1, "click on + did not add a tab");
        assert_eq!(app.session.id, app.tabs.last().unwrap().id);
    }

    #[test]
    fn plus_hit_area_maps_to_exactly_one_action() {
        let (mut app, mut terminal) = test_app();
        seed_sessions(&mut app, &["Second", "Third"]);
        draw_at(&mut app, &mut terminal, 80, 24);
        let plus = app.plus_rect.borrow().expect("add-tab button has no rect");
        // Directly left and right of the button are separate targets.
        app.pending_action = None;
        assert!(!app.click_tab_strip(plus.x + plus.width, plus.y));
        assert!(app.pending_action.is_none(), "miss queued an action");
        assert!(app.click_tab_strip(plus.x, plus.y));
        assert_eq!(app.pending_action.as_deref(), Some("/new"));
        // A second click is a second action, never a stacked duplicate.
        assert!(app.click_tab_strip(plus.x + 2, plus.y));
        assert_eq!(app.pending_action.as_deref(), Some("/new"));
    }

    #[test]
    fn sidebar_click_switches_the_current_view() {
        let (mut app, mut terminal) = test_app();
        let ids = seed_sessions(&mut app, &["Second"]);
        let first = ids[0];
        let second = ids[1];
        assert!(!app.switch_to(second));
        draw_at(&mut app, &mut terminal, 120, 40);

        let row = (*app.session_rects.borrow())
            .iter()
            .find(|(_, sid)| *sid == first)
            .map(|(r, _)| *r)
            .expect("first session row missing");
        assert!(app.click_session_row(row.x + 2, row.y, false));
        assert_eq!(app.session.id, first, "plain click did not switch the view");
        assert!(app.focus == Focus::Chat);
    }

    #[test]
    fn ctrl_click_focuses_an_open_tab_without_duplicating() {
        let (mut app, mut terminal) = test_app();
        let ids = seed_sessions(&mut app, &["Second"]);
        let first = ids[0];
        let second = ids[1];
        assert!(!app.switch_to(second));
        draw_at(&mut app, &mut terminal, 120, 40);
        let tabs_before = app.tabs.len();

        let row = (*app.session_rects.borrow())
            .iter()
            .find(|(_, sid)| *sid == first)
            .map(|(r, _)| *r)
            .expect("first session row missing");
        assert!(app.click_session_row(row.x + 2, row.y, true));
        assert_eq!(app.session.id, first, "Ctrl+click did not focus the tab");
        assert_eq!(app.tabs.len(), tabs_before, "Ctrl+click duplicated a tab");

        // A session that is not open yet gets one new tab, not two.
        let third = test_runtime()
            .block_on(app.agent.create_session("Third"))
            .unwrap();
        app.sessions = test_runtime()
            .block_on(app.agent.store.list_sessions(50))
            .unwrap_or_default();
        assert!(!app.tabs.iter().any(|s| s.id == third.id));
        draw_at(&mut app, &mut terminal, 120, 40);
        let row = (*app.session_rects.borrow())
            .iter()
            .find(|(_, sid)| *sid == third.id)
            .map(|(r, _)| *r)
            .expect("third session row missing");
        assert!(app.click_session_row(row.x + 2, row.y, true));
        assert_eq!(app.tabs.len(), tabs_before + 1);
        assert_eq!(app.session.id, third.id);
        assert!(app.click_session_row(row.x + 2, row.y, true));
        assert_eq!(app.tabs.len(), tabs_before + 1, "re-click duplicated");
    }

    #[test]
    fn click_on_empty_or_filtered_sidebar_does_nothing() {
        let (mut app, mut terminal) = test_app();
        seed_sessions(&mut app, &["Second"]);
        app.session_filter = "definitely-no-such-session".into();
        draw_at(&mut app, &mut terminal, 120, 40);
        assert!(
            app.session_rects.borrow().is_empty(),
            "filtered sidebar still had rows"
        );
        let before = app.session.id;
        assert!(!app.click_session_row(118, 6, false));
        assert_eq!(app.session.id, before);
    }

    #[test]
    fn session_row_rects_clear_after_resize() {
        let (mut app, mut terminal) = test_app();
        seed_sessions(&mut app, &["Second"]);
        draw_at(&mut app, &mut terminal, 120, 40);
        assert!(
            !app.session_rects.borrow().is_empty(),
            "wide sidebar had no rows"
        );
        assert!(app.plus_rect.borrow().is_some());
        draw_at(&mut app, &mut terminal, 80, 24);
        assert!(
            app.session_rects.borrow().is_empty(),
            "row rects survived the resize"
        );
    }

    #[test]
    fn narrow_sessions_panel_rows_are_clickable() {
        let (mut app, mut terminal) = test_app();
        let ids = seed_sessions(&mut app, &["Second"]);
        assert!(!app.switch_to(ids[1]));
        // /sessions focus in a narrow pane draws the panel list.
        app.focus = Focus::Sessions;
        draw_at(&mut app, &mut terminal, 80, 24);
        let row = (*app.session_rects.borrow())
            .iter()
            .find(|(_, sid)| *sid == ids[0])
            .map(|(r, _)| *r)
            .expect("narrow panel row missing");
        assert!(app.click_session_row(row.x + 2, row.y, false));
        assert_eq!(app.session.id, ids[0]);
        assert!(app.focus == Focus::Chat);
    }

    #[test]
    fn plus_stays_clickable_with_overflow_at_80() {
        let (mut app, mut terminal) = test_app();
        let names: Vec<String> = (2..=13).map(|i| format!("s{i}")).collect();
        let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
        seed_sessions(&mut app, &refs);
        // A middle tab keeps both overflow counters on screen.
        assert!(!app.switch_to(app.tabs[6].id));
        draw_at(&mut app, &mut terminal, 80, 24);

        let plus = app.plus_rect.borrow().expect("add-tab button has no rect");
        assert!(plus.x + plus.width <= 80, "plus does not fit 80 columns");
        let buf = terminal.backend().buffer();
        let row_text = line_text(buf, plus.y);
        let found = row_text.chars().position(|c| c == '+');
        assert_eq!(
            found,
            Some((plus.x + 1) as usize),
            "plus glyph moved: {row_text:?}"
        );
        let tail: String = row_text
            .chars()
            .skip((plus.x + plus.width) as usize)
            .collect();
        assert!(
            tail.contains('›'),
            "overflow counter missing or overlapped: {row_text:?}"
        );
        assert!(
            !tail.trim_start().starts_with('+'),
            "plus painted twice: {row_text:?}"
        );
        assert!(app.click_tab_strip(plus.x + 1, plus.y));
        assert_eq!(app.pending_action.as_deref(), Some("/new"));
    }

    #[test]
    fn tab_strip_plus_sits_next_to_the_last_tab() {
        for w in [80u16, 120] {
            let (mut app, mut terminal) = test_app();
            seed_sessions(&mut app, &["Second", "Third"]);
            draw_at(&mut app, &mut terminal, w, 40);
            let tabs = (*app.tab_rects.borrow()).clone();
            let plus = app.plus_rect.borrow().expect("add-tab button has no rect");
            assert_eq!(tabs.len(), 3, "three tabs must be visible at {w} cols");
            let last = tabs.last().unwrap().0;
            assert_eq!(
                plus.x,
                last.x + last.width,
                "plus is not next to the last tab at {w} cols"
            );
            assert!(plus.x + plus.width <= w, "plus clipped at {w} cols");
            let strip_end = plus.x + plus.width;
            eprintln!(
                "tab strip at {w}x40: {} tabs, {strip_end} cells used, plus at x={}",
                tabs.len(),
                plus.x
            );
            for (r, _) in &tabs {
                assert!(r.x + r.width <= plus.x, "tab overlaps the plus at {w} cols");
            }
        }
    }

    #[test]
    fn status_bar_averages_the_last_ten_calls() {
        let (mut app, mut terminal) = test_app();
        app.ctx_window = 400_000;
        // The first call falls out of the window of ten.
        for n in 0..11u64 {
            let usage = hadal_core::model::Usage {
                input_tokens: 1_000 * (n + 1),
                output_tokens: if n == 0 { 9_000 } else { 50 },
                cached_tokens: if n == 0 { 0 } else { 500 * (n + 1) },
            };
            app.record_call(&usage, 1_000);
        }
        assert_eq!(app.calls.len(), 10);
        // The context holds the latest call, not the sum of all of them.
        assert_eq!(app.ctx_used_tokens(), 11_050);
        draw_at(&mut app, &mut terminal, 120, 24);
        let meter = app.ctx_rect.borrow().expect("context meter");
        let row = line_text(terminal.backend().buffer(), meter.y);
        assert!(row.contains("50 tok/s · cache 50%"), "{row}");
        assert!(row.contains("3% 11.1k/400.0k"), "{row}");
        assert!(!row.contains('↑'), "{row}");

        app.hover_ctx = true;
        draw_at(&mut app, &mut terminal, 120, 24);
        let buf = terminal.backend().buffer();
        let all: String = (0..24).map(|y| line_text(buf, y)).collect();
        assert!(all.contains("Context") && all.contains("3% used"), "{all}");
        assert!(all.contains("Auto-compact at"), "{all}");
    }

    #[test]
    fn a_tab_closes_from_its_cross() {
        let (mut app, mut terminal) = test_app();
        draw_at(&mut app, &mut terminal, 120, 40);
        assert!(app.close_rects.borrow().is_empty(), "only tab has a cross");

        seed_sessions(&mut app, &["Second", "Third"]);
        draw_at(&mut app, &mut terminal, 120, 40);
        let closes = app.close_rects.borrow().clone();
        assert_eq!(closes.len(), 3);
        let strip = line_text(terminal.backend().buffer(), closes[0].0.y);
        assert!(!strip.contains('›'), "nothing is hidden: {strip}");

        // A tab behind the active one goes, and the active one stays.
        let active = app.session.id;
        let (cross, other) = *closes.iter().find(|(_, id)| *id != active).unwrap();
        assert!(app.click_tab_strip(cross.x, cross.y));
        assert_eq!(app.session.id, active);
        assert!(app.tabs.iter().all(|s| s.id != other));
        assert_eq!(app.closed_tabs.len(), 1);
    }

    const TEST_PNG: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x00,
        0x00,
    ];

    fn write_test_image(app: &App, name: &str) -> std::path::PathBuf {
        let dir = app.paths.home.join("test images");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, TEST_PNG).unwrap();
        path
    }

    #[test]
    fn four_images_accepted_and_fifth_refused() {
        let (mut app, _terminal) = test_app();
        let path = write_test_image(&app, "puffer one.png");
        let quoted = format!("\"{}\"", path.display());
        for _ in 0..4 {
            app.attach_image(&quoted);
        }
        assert_eq!(app.queued_images.len(), 4, "four images must be accepted");
        app.attach_image(&quoted);
        assert_eq!(app.queued_images.len(), 4, "the fifth image was accepted");
        let last = app.lines.back().unwrap();
        assert_eq!(last.kind, "error");
        assert!(
            last.text.contains("4 images per message max"),
            "unclear cap message: {}",
            last.text
        );
        // A pasted path with spaces is recognised and resolves.
        assert_eq!(
            pasted_image_path(&quoted).as_deref(),
            Some(path.to_str().unwrap())
        );
        assert!(pasted_image_path("look at puffer.png").is_none());
    }

    #[test]
    fn oversize_image_is_refused_with_its_size() {
        let (mut app, _terminal) = test_app();
        let path = app.paths.home.join("huge.png");
        std::fs::write(&path, vec![0u8; 6 * 1024 * 1024]).unwrap();
        app.attach_image(path.to_string_lossy().as_ref());
        assert!(app.queued_images.is_empty());
        let last = app.lines.back().unwrap();
        assert_eq!(last.kind, "error");
        assert!(
            last.text.contains("6.0 MB") && last.text.contains("max 5.0 MB"),
            "size or limit missing: {}",
            last.text
        );
    }

    #[test]
    fn non_vision_model_refuses_before_any_request() {
        let (mut app, _terminal) = test_app();
        let rt = test_runtime();
        let listener = rt
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let mut pc = hadal_core::config::ProviderConfig {
            base_url: format!("http://{addr}/v1"),
            auth_mode: hadal_core::config::AuthMode::None,
            default_model: "mock-1".into(),
            models: vec!["mock-1".into()],
            ..Default::default()
        };
        pc.enabled = true;
        let provider = hadal_core::provider::build_provider("desk", &pc).unwrap();
        app.agent.providers.upsert("desk", provider, true);
        assert_eq!(
            app.agent
                .providers
                .model_meta("desk", "mock-1")
                .supports_vision,
            None,
            "test model must not claim vision"
        );
        let path = write_test_image(&app, "no-vision.png");
        app.attach_image(path.to_string_lossy().as_ref());
        let attachment = app.queued_images.pop().unwrap();
        let (bus, _) = tokio::sync::broadcast::channel(8);
        let err = rt
            .block_on(app.agent.run_turn_attached(
                app.session.id,
                "look".into(),
                vec![attachment],
                bus,
            ))
            .expect_err("non-vision model accepted an image");
        assert!(
            err.to_string().contains("cannot receive images")
                && err.to_string().contains("/models"),
            "refusal does not say how to enable vision: {err}"
        );
        let accepted = rt.block_on(async {
            tokio::time::timeout(std::time::Duration::from_millis(200), listener.accept()).await
        });
        assert!(accepted.is_err(), "a request reached the provider");
    }

    #[test]
    fn resume_shows_image_placeholder_and_keeps_the_reference() {
        let (mut app, _terminal) = test_app();
        let rt = test_runtime();
        let path = write_test_image(&app, "resume pixel.png");
        let a = hadal_core::attachment::ingest(
            &app.paths.home,
            &app.cwd,
            path.to_string_lossy().as_ref(),
        )
        .unwrap();
        let expected = hadal_core::attachment::placeholder(&a);
        let mut msg = hadal_core::model::ChatMessage::user("what is this?");
        msg.attachments = vec![a.clone()];
        rt.block_on(app.agent.store.append_message(app.session.id, &msg))
            .unwrap();
        let stored = rt
            .block_on(app.agent.store.list_messages(app.session.id))
            .unwrap();
        assert_eq!(
            stored.last().unwrap().attachments.first().unwrap().path,
            a.path,
            "attachment reference was lost"
        );
        let sess = app.session.clone();
        rt.block_on(app.load_transcript(&sess)).unwrap();
        let rendered = app
            .lines
            .iter()
            .find(|l| l.kind == "image")
            .map(|l| l.text.clone());
        assert_eq!(rendered.as_deref(), Some(expected.as_str()));
    }
}
