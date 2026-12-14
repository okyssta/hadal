//! Hadal Desktop: a native Rust client for a Hadal gateway.
//!
//! It talks to the same HTTP API and WebSocket the web app uses. There is no
//! webview: the UI is egui, the transport is reqwest + tungstenite.

use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use eframe::egui;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tungstenite::client::IntoClientRequest;
use tungstenite::{connect, Message};

const ACCENT: egui::Color32 = egui::Color32::from_rgb(166, 140, 255);

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1120.0, 760.0])
            .with_min_inner_size([760.0, 520.0])
            .with_title("Hadal"),
        ..Default::default()
    };
    eframe::run_native(
        "Hadal",
        options,
        Box::new(|cc| Ok(Box::new(HadalApp::new(cc)))),
    )
}

#[derive(Default, Serialize, Deserialize)]
struct DesktopConfig {
    #[serde(default = "default_base")]
    base: String,
    #[serde(default)]
    token: String,
}

fn default_base() -> String {
    "http://127.0.0.1:8788".into()
}

fn config_path() -> std::path::PathBuf {
    std::env::var("HADAL_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".hadal")
        })
        .join("desktop.json")
}

fn load_config() -> DesktopConfig {
    std::fs::read_to_string(config_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_config(cfg: &DesktopConfig) {
    let path = config_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(cfg) {
        if std::fs::write(&path, text).is_ok() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct SessionInfo {
    id: String,
    title: String,
    #[serde(default)]
    updated_at: String,
}

#[derive(Debug, Clone, Deserialize)]
struct ChatMsg {
    role: String,
    #[serde(default)]
    content: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct ProviderInfo {
    id: String,
    #[serde(default)]
    models: Vec<String>,
    #[serde(default)]
    default_model: String,
    #[serde(default)]
    enabled: bool,
}

#[derive(Debug, Deserialize, Default)]
struct ProvidersResponse {
    #[serde(default)]
    configured: Vec<ProviderInfo>,
    #[serde(default)]
    default_model: String,
}

#[derive(Debug)]
enum Cmd {
    Connect {
        base: String,
        code: String,
        token: String,
    },
    Sessions,
    Load {
        sid: String,
    },
    New {
        provider: String,
        model: String,
    },
    Delete {
        sid: String,
    },
}

#[derive(Debug)]
enum Evt {
    Connected {
        base: String,
        token: String,
        sessions: Vec<SessionInfo>,
        providers: Vec<ProviderInfo>,
        default_route: String,
    },
    Sessions(Vec<SessionInfo>),
    Session {
        sid: String,
        messages: Vec<ChatMsg>,
    },
    NewSession(String),
    Status(String),
    Error(String),
    Agent {
        sid: String,
        event: Value,
    },
    WsClosed {
        sid: String,
        reason: String,
    },
}

struct Approval {
    id: String,
    name: String,
    args: String,
    reason: String,
}

struct ToolView {
    call_id: String,
    name: String,
    args: String,
    output: Option<String>,
    is_error: bool,
}

struct HadalApp {
    base: String,
    code: String,
    token: String,
    connected: bool,
    status: String,
    search: String,
    sessions: Vec<SessionInfo>,
    providers: Vec<ProviderInfo>,
    provider: String,
    model: String,
    selected: Option<String>,
    messages: Vec<ChatMsg>,
    streaming: String,
    tools: Vec<ToolView>,
    approval: Option<Approval>,
    input: String,
    busy: bool,
    tx: Sender<Cmd>,
    evt: Sender<Evt>,
    rx: Receiver<Evt>,
    ctx: egui::Context,
    ws_session: Option<String>,
}

impl HadalApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let cfg = load_config();
        let (tx, cmd_rx) = mpsc::channel();
        let (evt_tx, rx) = mpsc::channel();
        spawn_worker(cmd_rx, evt_tx.clone());
        let mut app = Self {
            base: if cfg.base.is_empty() {
                default_base()
            } else {
                cfg.base
            },
            code: String::new(),
            token: cfg.token,
            connected: false,
            status: "Not connected".into(),
            search: String::new(),
            sessions: Vec::new(),
            providers: Vec::new(),
            provider: String::new(),
            model: String::new(),
            selected: None,
            messages: Vec::new(),
            streaming: String::new(),
            tools: Vec::new(),
            approval: None,
            input: String::new(),
            busy: false,
            tx,
            evt: evt_tx,
            rx,
            ctx: cc.egui_ctx.clone(),
            ws_session: None,
        };
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        if !app.token.is_empty() {
            app.status = "Reconnecting…".into();
            let _ = app.tx.send(Cmd::Connect {
                base: app.base.clone(),
                code: String::new(),
                token: app.token.clone(),
            });
        }
        app
    }

    fn connect(&mut self) {
        self.status = "Connecting…".into();
        let _ = self.tx.send(Cmd::Connect {
            base: self.base.trim_end_matches('/').to_string(),
            code: self.code.clone(),
            token: self.token.clone(),
        });
    }

    fn select(&mut self, sid: &str) {
        self.selected = Some(sid.to_string());
        self.messages.clear();
        self.streaming.clear();
        self.tools.clear();
        self.approval = None;
        let _ = self.tx.send(Cmd::Load {
            sid: sid.to_string(),
        });
        if self.ws_session.as_deref() != Some(sid) {
            self.ws_session = Some(sid.to_string());
            spawn_ws(
                self.base.clone(),
                self.token.clone(),
                sid.to_string(),
                self.evt.clone(),
                self.ctx.clone(),
            );
        }
    }

    fn send_prompt(&mut self) {
        let Some(sid) = self.selected.clone() else {
            return;
        };
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.input.clear();
        self.streaming.clear();
        self.tools.clear();
        self.busy = true;
        self.status = "Working…".into();
        spawn_prompt(
            self.base.clone(),
            self.token.clone(),
            sid,
            text,
            self.evt.clone(),
        );
    }

    fn cancel_prompt(&mut self) {
        let Some(sid) = self.selected.clone() else {
            return;
        };
        if !self.busy {
            return;
        }
        self.status = "Stopping…".into();
        spawn_cancel(self.base.clone(), self.token.clone(), sid);
    }

    fn resolve_approval(&mut self, allow: bool) {
        let Some(a) = self.approval.take() else {
            return;
        };
        spawn_approval(self.base.clone(), self.token.clone(), a.id, allow);
    }

    fn drain_events(&mut self) {
        while let Ok(evt) = self.rx.try_recv() {
            match evt {
                Evt::Connected {
                    base,
                    token,
                    sessions,
                    providers,
                    default_route,
                } => {
                    self.base = base;
                    self.token = token;
                    self.connected = true;
                    self.status = "Connected".into();
                    self.sessions = sessions;
                    self.providers = providers;
                    if self.provider.is_empty() {
                        if let Some((provider, model)) = default_route.split_once('/') {
                            self.provider = provider.to_string();
                            self.model = model.to_string();
                        } else if let Some(first) = self.providers.iter().find(|p| p.enabled) {
                            self.provider = first.id.clone();
                            self.model = first.default_model.clone();
                        }
                    }
                    save_config(&DesktopConfig {
                        base: self.base.clone(),
                        token: self.token.clone(),
                    });
                    if self.selected.is_none() {
                        if let Some(s) = self.sessions.first() {
                            let sid = s.id.clone();
                            self.select(&sid);
                        } else {
                            // A fresh gateway has no sessions. Create one so the
                            // composer is usable without a separate New chat click.
                            let _ = self.tx.send(Cmd::New { provider: self.provider.clone(), model: self.model.clone() });
                        }
                    }
                }
                Evt::Sessions(sessions) => {
                    self.sessions = sessions;
                    if self
                        .selected
                        .as_deref()
                        .is_some_and(|sid| !self.sessions.iter().any(|s| s.id == sid))
                    {
                        self.selected = None;
                        self.messages.clear();
                        self.streaming.clear();
                        self.tools.clear();
                        self.approval = None;
                    }
                    if self.selected.is_none() {
                        if let Some(s) = self.sessions.first() {
                            let sid = s.id.clone();
                            self.select(&sid);
                        }
                    }
                    self.status = "Connected".into();
                }
                Evt::Session { sid, messages } => {
                    if self.selected.as_deref() == Some(sid.as_str()) {
                        self.messages = messages;
                        self.streaming.clear();
                    }
                }
                Evt::NewSession(sid) => {
                    self.status = "Session created".into();
                    self.select(&sid);
                    let _ = self.tx.send(Cmd::Sessions);
                }
                Evt::Agent { sid, event } => {
                    if self.selected.as_deref() != Some(sid.as_str()) {
                        continue;
                    }
                    self.handle_agent_event(event);
                }
                Evt::Status(message) => {
                    self.status = message;
                }
                Evt::WsClosed { sid, reason } => {
                    if self.selected.as_deref() == Some(sid.as_str()) {
                        // Clear the session marker so selecting this chat again
                        // opens a fresh socket instead of silently doing nothing.
                        self.ws_session = None;
                        self.status = format!("Live stream closed: {reason} (select the chat to reconnect)");
                    }
                }
                Evt::Error(e) => {
                    self.status = e;
                }
            }
        }
    }

    fn handle_agent_event(&mut self, event: Value) {
        match event["type"].as_str().unwrap_or("") {
            "turn_started" => {
                self.streaming.clear();
                self.tools.clear();
                self.approval = None;
                self.busy = true;
                self.status = "Working…".into();
            }
            "delta" => {
                if let Some(text) = event["text"].as_str() {
                    self.streaming.push_str(text);
                }
            }
            "reasoning" => {}
            "tool_call" => {
                self.tools.push(ToolView {
                    call_id: event["call_id"].as_str().unwrap_or("").to_string(),
                    name: event["name"].as_str().unwrap_or("tool").into(),
                    args: event["arguments"].to_string(),
                    output: None,
                    is_error: false,
                });
            }
            "tool_result" => {
                let call_id = event["call_id"].as_str().unwrap_or("");
                if let Some(t) = self.tools.iter_mut().find(|t| t.call_id == call_id) {
                    t.output = event["output"].as_str().map(str::to_string);
                    t.is_error = event["is_error"].as_bool().unwrap_or(false);
                }
            }
            "approval_request" => {
                self.approval = Some(Approval {
                    id: event["approval_id"].as_str().unwrap_or("").into(),
                    name: event["name"].as_str().unwrap_or("tool").into(),
                    args: event["arguments"].to_string(),
                    reason: event["reason"].as_str().unwrap_or("").into(),
                });
                self.status = "Waiting for approval".into();
            }
            "turn_finished" => {
                self.busy = false;
                self.status = "Ready".into();
                if let Some(sid) = self.selected.clone() {
                    let _ = self.tx.send(Cmd::Load { sid });
                }
                // The gateway derives a title from the first prompt; refresh so
                // the sidebar stops showing "New chat".
                let _ = self.tx.send(Cmd::Sessions);
            }
            "error" => {
                self.busy = false;
                let message = event["message"].as_str().unwrap_or("turn failed");
                self.status = if message.contains("cancelled") {
                    "Stopped".into()
                } else {
                    format!("Error: {message}")
                };
            }
            _ => {}
        }
    }
}

fn spawn_worker(rx: Receiver<Cmd>, tx: Sender<Evt>) {
    std::thread::spawn(move || {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .expect("http client");
        let mut base = String::new();
        let mut token = String::new();
        while let Ok(cmd) = rx.recv() {
            match cmd {
                Cmd::Connect {
                    base: b,
                    code,
                    token: t,
                } => {
                    base = b.trim_end_matches('/').to_string();
                    token = t;
                    if !code.trim().is_empty() {
                        match pair(&client, &base, code.trim()) {
                            Ok(new_token) => token = new_token,
                            Err(e) => {
                                let _ = tx.send(Evt::Error(e));
                                continue;
                            }
                        }
                    }
                    match fetch_sessions(&client, &base, &token) {
                        Ok(sessions) => {
                            let providers = fetch_providers(&client, &base, &token).unwrap_or_default();
                            let _ = tx.send(Evt::Connected {
                                base: base.clone(),
                                token: token.clone(),
                                sessions,
                                providers: providers.configured,
                                default_route: providers.default_model,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(Evt::Error(e));
                        }
                    }
                }
                Cmd::Sessions => {
                    if base.is_empty() {
                        continue;
                    }
                    match fetch_sessions(&client, &base, &token) {
                        Ok(sessions) => {
                            let _ = tx.send(Evt::Sessions(sessions));
                        }
                        Err(e) => {
                            let _ = tx.send(Evt::Error(e));
                        }
                    }
                }
                Cmd::Load { sid } => {
                    if base.is_empty() {
                        continue;
                    }
                    match fetch_session(&client, &base, &token, &sid) {
                        Ok(messages) => {
                            let _ = tx.send(Evt::Session { sid, messages });
                        }
                        Err(e) => {
                            let _ = tx.send(Evt::Error(e));
                        }
                    }
                }
                Cmd::New { provider, model } => {
                    if base.is_empty() {
                        continue;
                    }
                    match create_session(&client, &base, &token, &provider, &model) {
                        Ok(sid) => {
                            let _ = tx.send(Evt::NewSession(sid));
                        }
                        Err(e) => {
                            let _ = tx.send(Evt::Error(e));
                        }
                    }
                }
                Cmd::Delete { sid } => {
                    if base.is_empty() {
                        continue;
                    }
                    match delete_session(&client, &base, &token, &sid) {
                        Ok(()) => {
                            if let Ok(sessions) = fetch_sessions(&client, &base, &token) {
                                let _ = tx.send(Evt::Sessions(sessions));
                            }
                            let _ = tx.send(Evt::Status("Chat deleted".into()));
                        }
                        Err(e) => {
                            let _ = tx.send(Evt::Error(e));
                        }
                    }
                }
            }
        }
    });
}

fn pair(client: &reqwest::blocking::Client, base: &str, code: &str) -> Result<String, String> {
    let resp = client
        .post(format!("{base}/api/pair"))
        .json(&json!({"code": code}))
        .send()
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("pair failed: {}", resp.status()));
    }
    let v: Value = resp.json().map_err(|e| e.to_string())?;
    v["token"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| "pair returned no token".into())
}

fn fetch_providers(
    client: &reqwest::blocking::Client,
    base: &str,
    token: &str,
) -> Result<ProvidersResponse, String> {
    let resp = client
        .get(format!("{base}/api/providers"))
        .bearer_auth(token)
        .send()
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("providers failed: {}", resp.status()));
    }
    resp.json::<ProvidersResponse>().map_err(|e| e.to_string())
}

fn fetch_sessions(
    client: &reqwest::blocking::Client,
    base: &str,
    token: &str,
) -> Result<Vec<SessionInfo>, String> {
    let resp = client
        .get(format!("{base}/api/sessions"))
        .bearer_auth(token)
        .send()
        .map_err(|e| e.to_string())?;
    if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err("pairing required: enter a pairing code".into());
    }
    if !resp.status().is_success() {
        return Err(format!("sessions failed: {}", resp.status()));
    }
    let v: Value = resp.json().map_err(|e| e.to_string())?;
    Ok(serde_json::from_value(v["sessions"].clone()).unwrap_or_default())
}

fn fetch_session(
    client: &reqwest::blocking::Client,
    base: &str,
    token: &str,
    sid: &str,
) -> Result<Vec<ChatMsg>, String> {
    let resp = client
        .get(format!("{base}/api/sessions/{sid}"))
        .bearer_auth(token)
        .send()
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("session failed: {}", resp.status()));
    }
    let v: Value = resp.json().map_err(|e| e.to_string())?;
    Ok(serde_json::from_value(v["messages"].clone()).unwrap_or_default())
}

fn delete_session(
    client: &reqwest::blocking::Client,
    base: &str,
    token: &str,
    sid: &str,
) -> Result<(), String> {
    let resp = client
        .delete(format!("{base}/api/sessions/{sid}"))
        .bearer_auth(token)
        .send()
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("delete failed: {}", resp.status()));
    }
    Ok(())
}

fn create_session(
    client: &reqwest::blocking::Client,
    base: &str,
    token: &str,
    provider: &str,
    model: &str,
) -> Result<String, String> {
    let resp = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(token)
        .json(&json!({"title": "New chat", "provider": provider, "model": model}))
        .send()
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("new session failed: {}", resp.status()));
    }
    let v: Value = resp.json().map_err(|e| e.to_string())?;
    v["id"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| "new session returned no id".into())
}

fn spawn_prompt(base: String, token: String, sid: String, text: String, tx: Sender<Evt>) {
    std::thread::spawn(move || {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .expect("http client");
        let resp = client
            .post(format!("{base}/api/sessions/{sid}/prompt"))
            .bearer_auth(&token)
            .json(&json!({"text": text}))
            .send();
        let resp = match resp {
            Ok(r) => r,
            Err(e) => {
                let _ = tx.send(Evt::Error(e.to_string()));
                return;
            }
        };
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            let _ = tx.send(Evt::Error(format!("prompt failed {status}: {body}")));
            return;
        }
        let v: Value = match resp.json() {
            Ok(v) => v,
            Err(e) => {
                let _ = tx.send(Evt::Error(e.to_string()));
                return;
            }
        };
        let turn = v["turn_id"].as_str().unwrap_or_default().to_string();
        if turn.is_empty() {
            return;
        }
        // The WebSocket carries the live turn. This poll is the fallback that
        // refreshes the persisted transcript when the turn ends.
        for _ in 0..120 {
            std::thread::sleep(Duration::from_millis(700));
            let Ok(r) = client
                .get(format!("{base}/api/turns/{turn}"))
                .bearer_auth(&token)
                .send()
            else {
                continue;
            };
            let Ok(v) = r.json::<Value>() else { continue };
            match v["status"].as_str().unwrap_or("") {
                "done" | "error" | "interrupted" => break,
                _ => {}
            }
        }
        if let Ok(messages) = fetch_session(&client, &base, &token, &sid) {
            let _ = tx.send(Evt::Session { sid, messages });
        }
    });
}

fn spawn_approval(base: String, token: String, approval_id: String, allow: bool) {
    std::thread::spawn(move || {
        let client = reqwest::blocking::Client::new();
        let _ = client
            .post(format!("{base}/api/approvals/{approval_id}"))
            .bearer_auth(token)
            .json(&json!({"decision": if allow {"allow"} else {"deny"}}))
            .send();
    });
}

fn spawn_set_route(
    base: String,
    token: String,
    sid: String,
    provider: String,
    model: String,
    tx: Sender<Evt>,
) {
    std::thread::spawn(move || {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .expect("http client");
        match client
            .patch(format!("{base}/api/sessions/{sid}"))
            .bearer_auth(token)
            .json(&json!({"provider": provider, "model": model}))
            .send()
        {
            Ok(r) if r.status().is_success() => {
                let _ = tx.send(Evt::Status("Route updated".into()));
            }
            Ok(r) => {
                let _ = tx.send(Evt::Error(format!("route update failed: {}", r.status())));
            }
            Err(e) => {
                let _ = tx.send(Evt::Error(e.to_string()));
            }
        }
    });
}

fn spawn_cancel(base: String, token: String, sid: String) {
    std::thread::spawn(move || {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .expect("http client");
        let _ = client
            .post(format!("{base}/api/sessions/{sid}/cancel"))
            .bearer_auth(token)
            .send();
    });
}

fn spawn_ws(base: String, token: String, sid: String, tx: Sender<Evt>, ctx: egui::Context) {
    std::thread::spawn(move || {
        let ws_base = base
            .replacen("https://", "wss://", 1)
            .replacen("http://", "ws://", 1);
        let url = format!(
            "{}/ws?token={}",
            ws_base.trim_end_matches('/'),
            urlencode(&token)
        );
        let mut request = match url.as_str().into_client_request() {
            Ok(r) => r,
            Err(e) => {
                let _ = tx.send(Evt::WsClosed {
                    sid,
                    reason: e.to_string(),
                });
                return;
            }
        };
        if !token.is_empty() {
            if let Ok(value) = format!("Bearer {token}").parse() {
                request.headers_mut().insert("authorization", value);
            }
        }
        match connect(request) {
            Ok((mut socket, _)) => {
                let _ = socket.send(Message::Text(
                    json!({"type":"subscribe","session_id":sid})
                        .to_string()
                        .into(),
                ));
                loop {
                    match socket.read() {
                        Ok(Message::Text(text)) => {
                            if let Ok(value) = serde_json::from_str::<Value>(&text) {
                                if value["type"] == "hello" {
                                    let _ = tx.send(Evt::Status("Connected".into()));
                                    ctx.request_repaint();
                                    continue;
                                }
                                if value["type"] == "subscribed" {
                                    continue;
                                }
                                let _ = tx.send(Evt::Agent {
                                    sid: sid.clone(),
                                    event: value,
                                });
                                ctx.request_repaint();
                            }
                        }
                        Ok(Message::Close(_)) => break,
                        Ok(_) => {}
                        Err(e) => {
                            let _ = tx.send(Evt::WsClosed {
                                sid: sid.clone(),
                                reason: e.to_string(),
                            });
                            ctx.request_repaint();
                            break;
                        }
                    }
                }
            }
            Err(e) => {
                let _ = tx.send(Evt::WsClosed {
                    sid,
                    reason: e.to_string(),
                });
                ctx.request_repaint();
            }
        }
    });
}

fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

impl eframe::App for HadalApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_events();
        ctx.request_repaint_after(Duration::from_millis(120));
        ctx.style_mut(|s| {
            s.visuals.selection.bg_fill = ACCENT;
            s.visuals.hyperlink_color = ACCENT;
        });

        if !self.connected {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(90.0);
                    ui.heading(egui::RichText::new("Hadal").size(40.0));
                    ui.label(egui::RichText::new("Native desktop client").color(ACCENT));
                    ui.add_space(24.0);
                    egui::Frame::default().inner_margin(20.0).show(ui, |ui| {
                        ui.set_width(420.0);
                        ui.label("Gateway URL");
                        ui.text_edit_singleline(&mut self.base);
                        ui.add_space(8.0);
                        ui.label("Pairing code (optional on loopback)");
                        ui.text_edit_singleline(&mut self.code);
                        ui.add_space(14.0);
                        if ui
                            .add(egui::Button::new("Connect").fill(ACCENT))
                            .clicked()
                        {
                            self.connect();
                        }
                        ui.add_space(8.0);
                        ui.label(egui::RichText::new(&self.status).small());
                    });
                });
            });
            return;
        }

        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading(egui::RichText::new("Hadal").size(22.0));
                ui.label(egui::RichText::new(&self.base).small().weak());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Refresh").clicked() {
                        let _ = self.tx.send(Cmd::Sessions);
                    }
                    ui.label(egui::RichText::new(&self.status).small().weak());
                });
            });
        });

        egui::TopBottomPanel::top("route").show(ctx, |ui| {
            let providers = self.providers.clone();
            let mut provider = self.provider.clone();
            let mut model = self.model.clone();
            let mut route_changed = false;
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("New chats").small().weak());
                egui::ComboBox::from_id_salt("provider")
                    .selected_text(if provider.is_empty() { "choose provider".into() } else { provider.clone() })
                    .show_ui(ui, |ui| {
                        for p in &providers {
                            if !p.enabled {
                                continue;
                            }
                            let label = p.id.clone();
                            if ui.selectable_value(&mut provider, p.id.clone(), label).changed() {
                                model = p
                                    .models
                                    .first()
                                    .cloned()
                                    .unwrap_or_else(|| p.default_model.clone());
                                route_changed = true;
                            }
                        }
                    });
                let models = providers
                    .iter()
                    .find(|p| p.id == provider)
                    .map(|p| p.models.clone())
                    .unwrap_or_default();
                egui::ComboBox::from_id_salt("model")
                    .selected_text(if model.is_empty() { "model".into() } else { model.clone() })
                    .show_ui(ui, |ui| {
                        for m in &models {
                            if ui.selectable_value(&mut model, m.clone(), m).changed() {
                                route_changed = true;
                            }
                        }
                    });
                if ui.button("+ New chat").clicked() {
                    let _ = self.tx.send(Cmd::New {
                        provider: provider.clone(),
                        model: model.clone(),
                    });
                }
            });
            self.provider = provider;
            self.model = model;
            if route_changed {
                if let Some(sid) = self.selected.clone() {
                    self.status = "Updating route…".into();
                    spawn_set_route(
                        self.base.clone(),
                        self.token.clone(),
                        sid,
                        self.provider.clone(),
                        self.model.clone(),
                        self.evt.clone(),
                    );
                }
            }
        });

        egui::SidePanel::left("sessions")
            .resizable(false)
            .default_width(250.0)
            .show(ctx, |ui| {
                ui.add_space(8.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text("Search chats…")
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(4.0);
                if ui
                    .add(egui::Button::new("+ New chat").fill(ACCENT))
                    .clicked()
                {
                    let _ = self.tx.send(Cmd::New { provider: self.provider.clone(), model: self.model.clone() });
                }
                ui.add_space(8.0);
                let needle = self.search.trim().to_lowercase();
                let sessions: Vec<SessionInfo> = self
                    .sessions
                    .iter()
                    .filter(|s| needle.is_empty() || s.title.to_lowercase().contains(&needle))
                    .cloned()
                    .collect();
                if sessions.is_empty() {
                    let message = if self.sessions.is_empty() {
                        "No chats yet"
                    } else {
                        "No chats match"
                    };
                    ui.label(egui::RichText::new(message).weak());
                }
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for s in &sessions {
                        let selected = self.selected.as_deref() == Some(s.id.as_str());
                        let label = if s.title.trim().is_empty() {
                            "Untitled"
                        } else {
                            &s.title
                        };
                        let text = egui::RichText::new(label).size(13.0);
                        let text = if selected {
                            text.color(egui::Color32::WHITE)
                        } else {
                            text
                        };
                        let response = ui.selectable_label(selected, text);
                        if response.clicked() {
                            self.select(&s.id);
                        }
                        response.context_menu(|ui| {
                            if ui.button("Delete chat").clicked() {
                                let _ = self.tx.send(Cmd::Delete {
                                    sid: s.id.clone(),
                                });
                                ui.close_menu();
                            }
                        });
                        if !s.updated_at.is_empty() {
                            ui.label(egui::RichText::new(&s.updated_at).size(10.0).weak());
                        }
                    }
                });
            });

        egui::TopBottomPanel::bottom("composer")
            .exact_height(72.0)
            .show(ctx, |ui| {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let width = (ui.available_width() - 88.0).max(120.0);
                    let response = ui.add_sized(
                        [width, 34.0],
                        egui::TextEdit::singleline(&mut self.input)
                            .hint_text("Message Hadal…"),
                    );
                    if self.busy {
                        if ui
                            .add_sized(
                                [64.0, 34.0],
                                egui::Button::new("Stop").fill(egui::Color32::from_rgb(120, 70, 70)),
                            )
                            .clicked()
                        {
                            self.cancel_prompt();
                        }
                    } else {
                        let enabled = !self.input.trim().is_empty() && self.selected.is_some();
                        let send = ui
                            .add_enabled(enabled, egui::Button::new("Send").fill(ACCENT))
                            .clicked();
                        if send
                            || (response.has_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift))
                        {
                            self.send_prompt();
                        }
                    }
                });
            });

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for m in &self.messages {
                        if m.role == "system" {
                            continue;
                        }
                        let label = match m.role.as_str() {
                            "user" => "You",
                            "assistant" => "Hadal",
                            "tool" => "Tool",
                            other => other,
                        };
                        ui.label(
                            egui::RichText::new(label)
                                .strong()
                                .color(ACCENT)
                                .size(11.0),
                        );
                        ui.label(egui::RichText::new(&m.content).size(14.0));
                        ui.add_space(10.0);
                    }
                    for t in &self.tools {
                        ui.label(
                            egui::RichText::new(format!("⚙ {}", t.name))
                                .color(if t.is_error {
                                    egui::Color32::from_rgb(255, 120, 110)
                                } else {
                                    ACCENT
                                })
                                .size(11.0),
                        );
                        ui.label(egui::RichText::new(&t.args).monospace().size(10.0).weak());
                        if let Some(out) = &t.output {
                            ui.label(egui::RichText::new(out).monospace().size(10.0).weak());
                        }
                    }
                    if !self.streaming.is_empty() {
                        ui.label(
                            egui::RichText::new("Hadal")
                                .strong()
                                .color(ACCENT)
                                .size(11.0),
                        );
                        ui.label(egui::RichText::new(&self.streaming).size(14.0));
                    }
                });
        });

        if let Some(a) = &self.approval {
            let mut resolve: Option<bool> = None;
            egui::Window::new("Approval required")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(egui::RichText::new(&a.name).strong().color(ACCENT));
                    ui.label(&a.reason);
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(&a.args).monospace().size(10.0).weak());
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.add(egui::Button::new("Allow").fill(ACCENT)).clicked() {
                            resolve = Some(true);
                        }
                        if ui.button("Deny").clicked() {
                            resolve = Some(false);
                        }
                    });
                });
            if let Some(allow) = resolve {
                self.resolve_approval(allow);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_query_is_url_encoded() {
        assert_eq!(urlencode("abc-_.~"), "abc-_.~");
        assert_eq!(urlencode("a b&c"), "a%20b%26c");
    }
}
