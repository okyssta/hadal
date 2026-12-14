//! End-to-end gateway tests: real axum listener, real SQLite, real WebSocket,
//! mock model provider. No network and no API keys required.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use hadal_core::agent::{Agent, Approver, AutoApprover};
use hadal_core::hooks::{HookCall, HookDecision, ToolHook};
use hadal_core::config::{AgentConfig, ApprovalMode, BotConfig, ChannelsConfig, Config, DiscordConfig, ProviderConfig, ProviderKind, ServerConfig, SlackConfig, ToolsConfig, WebhookConfig, WhatsAppConfig};
use hadal_core::model::{ChatOutcome, ChatRequest, ProviderEvent, ToolCall, Usage};
use hadal_core::provider::{Provider, ProviderRegistry};
use hadal_core::skills::SkillRegistry;
use hadal_core::tools::{default_registry, ToolCtx};
use hadal_gateway::{new_state, serve_listener};
use hadal_store::SqliteStore;

struct MockProvider {
    script: Mutex<VecDeque<ChatOutcome>>,
    seen: Mutex<Vec<ChatRequest>>,
    delay: Duration,
}

impl MockProvider {
    fn new(script: Vec<ChatOutcome>) -> Arc<Self> {
        Arc::new(Self {
            script: Mutex::new(script.into()),
            seen: Mutex::new(Vec::new()),
            delay: Duration::ZERO,
        })
    }

    fn with_delay(self: Arc<Self>, delay: Duration) -> Arc<Self> {
        Arc::new(Self {
            script: Mutex::new(self.script.lock().unwrap().drain(..).collect()),
            seen: Mutex::new(Vec::new()),
            delay,
        })
    }
}

#[async_trait]
impl Provider for MockProvider {
    fn id(&self) -> &str {
        "mock"
    }
    fn kind(&self) -> ProviderKind {
        ProviderKind::Openai
    }
    fn models(&self) -> Vec<String> {
        vec!["mock-1".into()]
    }
    fn default_model(&self) -> String {
        "mock-1".into()
    }
    async fn stream_chat(
        &self,
        req: ChatRequest,
        tx: mpsc::Sender<ProviderEvent>,
    ) -> hadal_core::Result<ChatOutcome> {
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        self.seen.lock().unwrap().push(req);
        let next = self.script.lock().unwrap().pop_front().unwrap_or(ChatOutcome {
            content: "(script exhausted)".into(),
            finish_reason: "stop".into(),
            ..Default::default()
        });
        if !next.content.is_empty() {
            let _ = tx.send(ProviderEvent::TextDelta(next.content.clone())).await;
        }
        Ok(next)
    }
}

struct FailingProvider;

#[async_trait]
impl Provider for FailingProvider {
    fn id(&self) -> &str {
        "broken"
    }
    fn kind(&self) -> ProviderKind {
        ProviderKind::Openai
    }
    fn models(&self) -> Vec<String> {
        vec!["mock-1".into()]
    }
    fn default_model(&self) -> String {
        "mock-1".into()
    }
    async fn stream_chat(
        &self,
        _req: ChatRequest,
        _tx: mpsc::Sender<ProviderEvent>,
    ) -> hadal_core::Result<ChatOutcome> {
        Err(hadal_core::HadalError::Provider {
            provider: "broken".into(),
            message: "connection refused".into(),
        })
    }
}

fn text_outcome(text: &str) -> ChatOutcome {
    ChatOutcome {
        content: text.into(),
        usage: Usage {
            input_tokens: 11,
            output_tokens: 7,
            cached_tokens: 0,
        },
        finish_reason: "stop".into(),
        model: "mock-1".into(),
        ..Default::default()
    }
}

async fn test_state(
    script: Vec<ChatOutcome>,
    approval: ApprovalMode,
    trust_loopback: bool,
) -> (hadal_gateway::AppState, Arc<MockProvider>, tempdir::TempDir, String) {
    test_state_delayed(script, approval, trust_loopback, Duration::ZERO).await
}

async fn test_state_delayed(
    script: Vec<ChatOutcome>,
    approval: ApprovalMode,
    trust_loopback: bool,
    delay: Duration,
) -> (hadal_gateway::AppState, Arc<MockProvider>, tempdir::TempDir, String) {
    test_state_delayed_hooks(script, approval, trust_loopback, delay, Vec::new()).await
}

async fn test_state_delayed_hooks(
    script: Vec<ChatOutcome>,
    approval: ApprovalMode,
    trust_loopback: bool,
    delay: Duration,
    hooks: Vec<Arc<dyn ToolHook>>,
) -> (hadal_gateway::AppState, Arc<MockProvider>, tempdir::TempDir, String) {
    test_state_full(
        script,
        approval,
        trust_loopback,
        delay,
        hooks,
        Vec::new(),
        Vec::new(),
        AgentConfig::default(),
    )
    .await
}

async fn test_state_budget(
    script: Vec<ChatOutcome>,
    context_window: u64,
) -> (hadal_gateway::AppState, Arc<MockProvider>, tempdir::TempDir, String) {
    let mut agent = AgentConfig::default();
    agent.context_window = context_window;
    agent.compress_at = 0.25;
    test_state_full(
        script,
        ApprovalMode::Auto,
        false,
        Duration::ZERO,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        agent,
    )
    .await
}

async fn test_state_full(
    script: Vec<ChatOutcome>,
    approval: ApprovalMode,
    trust_loopback: bool,
    delay: Duration,
    hooks: Vec<Arc<dyn ToolHook>>,
    extra_providers: Vec<(String, Arc<dyn Provider>)>,
    fallbacks: Vec<String>,
    agent_config: AgentConfig,
) -> (hadal_gateway::AppState, Arc<MockProvider>, tempdir::TempDir, String) {
    let tmp = tempdir::TempDir::new("hadal-gw");
    let mut cfg = Config {
        server: ServerConfig {
            host: "127.0.0.1".into(),
            port: 0,
            public_url: String::new(),
            trust_loopback,
        },
        agent: AgentConfig {
            default_model: "mock/mock-1".into(),
            approval_mode: approval,
            ..agent_config
        },
        tools: ToolsConfig {
            workspace: tmp.path().join("ws").to_string_lossy().to_string(),
            ..Default::default()
        },
        providers: {
            let mut m = BTreeMap::new();
            m.insert(
                "mock".to_string(),
                ProviderConfig {
                    kind: ProviderKind::Openai,
                    base_url: "http://127.0.0.1:1".into(),
                    api_key_env: String::new(),
                    api_key: Some("x".into()),
                    api_key_file: String::new(),
                    refresh_url: String::new(),
                    client_id: String::new(),
                    client_secret_env: String::new(),
                    refresh_token_env: String::new(),
                    refresh_token_file: String::new(),
                    api_key_header: String::new(),
                    default_model: "mock-1".into(),
                    models: vec!["mock-1".into()],
                    headers: Default::default(),
                    query: Default::default(),
                    include_usage: true,
                    enabled: true,
                },
            );
            for (id, _) in &extra_providers {
                m.insert(
                    id.clone(),
                    ProviderConfig {
                        kind: ProviderKind::Openai,
                        base_url: "http://127.0.0.1:1".into(),
                        api_key: Some("x".into()),
                        default_model: "mock-1".into(),
                        models: vec!["mock-1".into()],
                        enabled: true,
                        ..Default::default()
                    },
                );
            }
            m
        },
        mcp: BTreeMap::new(),
        channels: ChannelsConfig {
            webhook: WebhookConfig {
                enabled: true,
                secret_env: String::new(),
            },
            slack: SlackConfig {
                enabled: true,
                signing_secret_env: String::new(),
                ..Default::default()
            },
            discord: DiscordConfig {
                enabled: true,
                public_key_env: "HADAL_DISCORD_TEST_PUBLIC".into(),
                ..Default::default()
            },
            whatsapp: WhatsAppConfig {
                enabled: true,
                verify_token_env: "HADAL_WHATSAPP_TEST_VERIFY".into(),
                app_secret_env: String::new(),
                ..Default::default()
            },
            ..Default::default()
        },
        bots: vec![BotConfig {
            id: "tester".into(),
            name: "Tester".into(),
            emoji: "🧪".into(),
            description: "fixture bot".into(),
            system_extra: "You are the test bot; answer in one short sentence.".into(),
            provider: String::new(),
            model: String::new(),
            allowed_tools: Vec::new(),
        }],
        agui_agents: Vec::new(),
    };
    cfg.agent.fallback_models = fallbacks;
    let store = Arc::new(SqliteStore::open_memory().unwrap());
    let provider = MockProvider::new(script).with_delay(delay);
    let mut map: BTreeMap<String, Arc<dyn Provider>> = BTreeMap::new();
    map.insert("mock".into(), provider.clone());
    for (id, p) in extra_providers {
        map.insert(id, p);
    }
    let providers = Arc::new(ProviderRegistry::from_providers(map));
    let skills = Arc::new(SkillRegistry::load(&tmp.path().join("skills")));
    let mut ctx = ToolCtx::new(
        tmp.path().join("ws"),
        vec![],
        64_000,
        Duration::from_secs(10),
        vec![],
    );
    ctx.skills = Some(skills);
    let broker = Arc::new(hadal_gateway::ApprovalBroker::default());
    let approver: Arc<dyn Approver> = if approval == ApprovalMode::Ask {
        broker.clone()
    } else {
        Arc::new(AutoApprover)
    };
    let agent = Agent::new(
        providers,
        store.clone(),
        Arc::new(default_registry()),
        cfg.agent.clone(),
        ctx,
        approver,
        ("mock".into(), "mock-1".into()),
    )
    .with_hooks(hooks);
    let state = new_state(
        cfg,
        tmp.path().to_path_buf(),
        store,
        agent,
        "TEST-CODE".into(),
        broker,
    )
    .await;
    (state, provider, tmp, "TEST-CODE".into())
}

async fn spawn(state: hadal_gateway::AppState) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = serve_listener(state, listener).await;
    });
    format!("http://{addr}")
}

async fn pair(base: &str, code: &str) -> String {
    let client = reqwest::Client::new();
    let resp = client
        .post(format!("{base}/api/pair"))
        .json(&json!({"code": code, "name": "test"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "pairing failed: {}", resp.text().await.unwrap());
    let v: Value = resp.json().await.unwrap();
    v["token"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn pair_create_prompt_over_websocket() {
    let (state, _provider, _tmp, code) = test_state(vec![text_outcome("Hello from mock")], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;

    let client = reqwest::Client::new();
    let s: Value = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .json(&json!({"title": "Test"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let session_id = s["id"].as_str().unwrap().to_string();

    let ws_url = base.replace("http://", "ws://") + &format!("/ws?token={token}");
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_url).await.unwrap();

    // hello
    let hello = ws.next().await.unwrap().unwrap();
    let hello: Value = serde_json::from_str(hello.to_text().unwrap()).unwrap();
    assert_eq!(hello["type"], "hello");

    ws.send(Message::Text(
        json!({"type":"subscribe","session_id":session_id}).to_string().into(),
    ))
    .await
    .unwrap();
    loop {
        let m = ws.next().await.unwrap().unwrap();
        let v: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
        if v["type"] == "subscribed" {
            break;
        }
    }

    ws.send(Message::Text(
        json!({"type":"prompt","session_id":session_id,"text":"say hi"}).to_string().into(),
    ))
    .await
    .unwrap();

    let mut streamed = String::new();
    let mut finished = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next()).await;
        let Ok(Some(Ok(m))) = msg else { break };
        let v: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
        match v["type"].as_str().unwrap_or("") {
            "delta" => streamed.push_str(v["text"].as_str().unwrap_or("")),
            "turn_finished" => {
                finished = true;
                break;
            }
            "error" => panic!("turn error: {v}"),
            _ => {}
        }
    }
    assert!(finished, "no turn_finished; streamed={streamed}");
    assert_eq!(streamed, "Hello from mock");

    // Message history persisted.
    let detail: Value = client
        .get(format!("{base}/api/sessions/{session_id}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let roles: Vec<String> = detail["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(roles, vec!["system", "user", "assistant"]);
}

#[tokio::test]
async fn tool_loop_executes_and_persists() {
    let first = ChatOutcome {
        content: String::new(),
        tool_calls: vec![ToolCall {
            id: "c1".into(),
            name: "write_file".into(),
            arguments: json!({"path":"note.txt","content":"hello disk","token":"supersecret"}).to_string(),
        }],
        finish_reason: "tool_calls".into(),
        model: "mock-1".into(),
        ..Default::default()
    };
    let (state, provider, tmp, code) =
        test_state(vec![first, text_outcome("done writing")], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();
    let s: Value = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();

    let resp = client
        .post(format!("{base}/api/sessions/{sid}/prompt"))
        .bearer_auth(&token)
        .json(&json!({"text":"write a file"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 202);

    // Poll history until the second assistant message lands.
    let mut ok = false;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let detail: Value = client
            .get(format!("{base}/api/sessions/{sid}"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let msgs = detail["messages"].as_array().unwrap();
        if msgs.iter().any(|m| m["role"] == "tool") && msgs.iter().any(|m| m["content"] == "done writing") {
            ok = true;
            break;
        }
    }
    assert!(ok, "tool loop did not complete");
    let path = tmp.path().join("ws/note.txt");
    assert_eq!(std::fs::read_to_string(path).unwrap(), "hello disk");

    let calls = provider.seen.lock().unwrap().len();
    assert_eq!(calls, 2, "provider should be called twice (tool, then final)");

    let audit: Value = client
        .get(format!("{base}/api/audit?session={sid}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let entry = audit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["tool"] == "write_file")
        .unwrap_or_else(|| panic!("missing audit entry: {audit}"));
    assert_eq!(entry["decision"], "allowed");
    assert_eq!(entry["ok"], true);
    let args = entry["arguments"].as_str().unwrap();
    assert!(!args.contains("supersecret"), "arguments not redacted: {args}");
    assert!(args.contains("[REDACTED]"), "{args}");

    let profile: Value = client
        .get(format!("{base}/api/profiling"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tool = profile["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["tool"] == "write_file")
        .unwrap_or_else(|| panic!("missing profiling row: {profile}"));
    assert!(tool["calls"].as_u64().unwrap() >= 1, "{profile}");
    assert!(tool["p95_ms"].as_u64().is_some(), "{profile}");
    assert!(profile["sessions"].as_u64().unwrap() >= 1, "{profile}");
}

#[tokio::test]
async fn oversized_tool_results_are_capped_in_the_transcript() {
    let first = ChatOutcome {
        content: String::new(),
        tool_calls: vec![ToolCall {
            id: "c-big".into(),
            name: "read_file".into(),
            arguments: json!({"path":"big.txt"}).to_string(),
        }],
        finish_reason: "tool_calls".into(),
        model: "mock-1".into(),
        ..Default::default()
    };
    let (state, _provider, tmp, code) =
        test_state(vec![first, text_outcome("read it")], ApprovalMode::Auto, false).await;
    std::fs::create_dir_all(tmp.path().join("ws")).unwrap();
    std::fs::write(tmp.path().join("ws/big.txt"), "x".repeat(40_000)).unwrap();
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();
    let s: Value = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    client
        .post(format!("{base}/api/sessions/{sid}/prompt"))
        .bearer_auth(&token)
        .json(&json!({"text":"read the big file"}))
        .send()
        .await
        .unwrap();

    let mut tool_content = String::new();
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let detail: Value = client
            .get(format!("{base}/api/sessions/{sid}"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if let Some(m) = detail["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "tool")
        {
            tool_content = m["content"].as_str().unwrap_or("").to_string();
            break;
        }
    }
    assert!(tool_content.contains("bytes omitted"), "tool result was not capped");
    assert!(
        tool_content.len() <= 33_000,
        "capped tool result was {} bytes",
        tool_content.len()
    );
}

#[tokio::test]
async fn approval_must_be_resolved_before_tool_runs() {
    let first = ChatOutcome {
        content: String::new(),
        tool_calls: vec![ToolCall {
            id: "c-approve".into(),
            name: "write_file".into(),
            arguments: json!({"path":"approved.txt","content":"approved"}).to_string(),
        }],
        finish_reason: "tool_calls".into(),
        model: "mock-1".into(),
        ..Default::default()
    };
    let (state, _p, tmp, _code) =
        test_state(vec![first, text_outcome("all done")], ApprovalMode::Ask, true).await;
    let base = spawn(state).await;
    let client = reqwest::Client::new();
    let s: Value = client
        .post(format!("{base}/api/sessions"))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();

    let ws_url = base.replace("http://", "ws://") + "/ws";
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_url).await.unwrap();
    let _ = ws.next().await; // hello
    ws.send(Message::Text(
        json!({"type":"subscribe","session_id":sid}).to_string().into(),
    ))
    .await
    .unwrap();
    loop {
        let m = ws.next().await.unwrap().unwrap();
        let v: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
        if v["type"] == "subscribed" {
            break;
        }
    }
    ws.send(Message::Text(
        json!({"type":"prompt","session_id":sid,"text":"write the file"}).to_string().into(),
    ))
    .await
    .unwrap();

    let mut approval_id = None;
    for _ in 0..40 {
        let m = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("timed out waiting for approval")
            .unwrap()
            .unwrap();
        let v: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
        if v["type"] == "approval_request" {
            approval_id = Some(v["approval_id"].as_str().unwrap().to_string());
            break;
        }
    }
    let approval_id = approval_id.expect("no approval_request event");
    // Before approval the tool must not have run.
    assert!(!tmp.path().join("ws/approved.txt").exists());

    let resp = client
        .post(format!("{base}/api/approvals/{approval_id}"))
        .json(&json!({"decision":"allow"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let mut finished = false;
    for _ in 0..80 {
        let m = tokio::time::timeout(Duration::from_secs(5), ws.next()).await;
        let Ok(Some(Ok(m))) = m else { break };
        let v: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
        if v["type"] == "turn_finished" {
            finished = true;
            break;
        }
    }
    assert!(finished, "turn did not finish after approval");
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("ws/approved.txt")).unwrap(),
        "approved"
    );
}

#[tokio::test]
async fn webhook_channel_reuses_one_session() {
    let (state, _p, _tmp, code) =
        test_state(vec![text_outcome("one"), text_outcome("two")], ApprovalMode::Auto, false)
            .await;
    let base = spawn(state).await;
    let client = reqwest::Client::new();

    let first: Value = client
        .post(format!("{base}/channels/webhook"))
        .json(&json!({"text": "hello", "chat_id": "chat-1"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first["reply"], "one");
    let sid = first["session_id"].as_str().unwrap().to_string();

    let second: Value = client
        .post(format!("{base}/channels/webhook"))
        .json(&json!({"text": "again", "chat_id": "chat-1"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(second["reply"], "two");
    assert_eq!(second["session_id"], sid.as_str());

    let token = pair(&base, &code).await;
    let sessions: Value = client
        .get(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sessions["sessions"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn bot_session_uses_profile_prompt() {
    let (state, provider, _tmp, code) =
        test_state(vec![text_outcome("bot reply")], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();

    let bots: Value = client
        .get(format!("{base}/api/bots"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(bots["bots"][0]["id"], "tester");

    let session: Value = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .json(&json!({"bot_id": "tester"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(session["title"], "Tester chat");
    let sid = session["id"].as_str().unwrap();

    client
        .post(format!("{base}/api/sessions/{sid}/prompt"))
        .bearer_auth(&token)
        .json(&json!({"text": "hello"}))
        .send()
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;

    let seen = provider.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let system = seen[0]
        .messages
        .iter()
        .find(|m| m.role == hadal_core::model::Role::System)
        .map(|m| m.content.clone())
        .unwrap_or_default();
    assert!(
        system.contains("You are the test bot"),
        "bot prompt missing from system message: {system}"
    );
}

#[tokio::test]
async fn session_title_can_be_renamed() {
    let (state, _p, _tmp, code) =
        test_state(vec![], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();
    let s: Value = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .json(&json!({"title": "Old title"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    let renamed: Value = client
        .patch(format!("{base}/api/sessions/{sid}"))
        .bearer_auth(&token)
        .json(&json!({"title": "New title"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(renamed["title"], "New title");
    let detail: Value = client
        .get(format!("{base}/api/sessions/{sid}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["session"]["title"], "New title");
    let empty = client
        .patch(format!("{base}/api/sessions/{sid}"))
        .bearer_auth(&token)
        .json(&json!({"title": "  "}))
        .send()
        .await
        .unwrap();
    assert_eq!(empty.status(), 400);
}

#[tokio::test]
async fn session_route_can_be_selected_and_changed() {
    let (state, _p, _tmp, code) = test_state(vec![text_outcome("unused")], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();
    let s: Value = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .json(&json!({"provider": "mock", "model": "mock-2"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(s["provider"], "mock", "{s}");
    assert_eq!(s["model"], "mock-2", "{s}");
    let sid = s["id"].as_str().unwrap();

    let updated: Value = client
        .patch(format!("{base}/api/sessions/{sid}"))
        .bearer_auth(&token)
        .json(&json!({"provider": "mock", "model": "mock-3"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(updated["model"], "mock-3", "{updated}");
    let got: Value = client
        .get(format!("{base}/api/sessions/{sid}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(got["session"]["provider"], "mock", "{got}");
    assert_eq!(got["session"]["model"], "mock-3", "{got}");

    let bad = client
        .patch(format!("{base}/api/sessions/{sid}"))
        .bearer_auth(&token)
        .json(&json!({"provider": "nope"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
}

#[tokio::test]
async fn screen_endpoint_requires_enablement() {
    let (state, _p, _tmp, code) = test_state(vec![], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let response = reqwest::Client::new()
        .get(format!("{base}/api/screen"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 400);
    assert!(response.text().await.unwrap().contains("screen tools are disabled"));
}

#[tokio::test]
async fn security_headers_are_present() {
    let (state, _p, _tmp, _code) = test_state(vec![], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let response = reqwest::get(format!("{base}/api/health")).await.unwrap();
    assert_eq!(response.status(), 200);
    let headers = response.headers();
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert_eq!(headers["x-frame-options"], "DENY");
    assert_eq!(headers["referrer-policy"], "no-referrer");
    let csp = headers["content-security-policy"].to_str().unwrap();
    assert!(csp.contains("default-src 'self'"), "{csp}");
    assert!(csp.contains("frame-ancestors 'none'"), "{csp}");
    assert!(csp.contains("object-src 'none'"), "{csp}");
}

#[tokio::test]
async fn fork_copies_transcript_with_new_ids_and_can_stop_at_a_message() {
    let (state, _p, _tmp, code) = test_state(
        vec![text_outcome("one"), text_outcome("two")],
        ApprovalMode::Auto,
        false,
    )
    .await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();
    let s: Value = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    for text in ["first", "second"] {
        client
            .post(format!("{base}/api/sessions/{sid}/prompt"))
            .bearer_auth(&token)
            .json(&json!({"text": text}))
            .send()
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let source: Value = client
        .get(format!("{base}/api/sessions/{sid}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let source_messages = source["messages"].as_array().unwrap();
    assert_eq!(source_messages.len(), 5, "{source}");

    let full: Value = client
        .post(format!("{base}/api/sessions/{sid}/fork"))
        .bearer_auth(&token)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(full["copied_messages"], 5, "{full}");
    assert_eq!(full["session"]["provider"], source["session"]["provider"], "{full}");
    assert_eq!(full["session"]["title"], "first (branch)", "{full}");
    let fork_id = full["session"]["id"].as_str().unwrap();
    let forked: Value = client
        .get(format!("{base}/api/sessions/{fork_id}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let fork_messages = forked["messages"].as_array().unwrap();
    assert_eq!(fork_messages.len(), 5, "{forked}");
    for (a, b) in source_messages.iter().zip(fork_messages.iter()) {
        assert_eq!(a["role"], b["role"]);
        assert_eq!(a["content"], b["content"]);
        assert_ne!(a["id"], b["id"], "forked message ids must be fresh");
    }

    let first_user = source_messages
        .iter()
        .find(|m| m["role"] == "user")
        .unwrap();
    let partial: Value = client
        .post(format!("{base}/api/sessions/{sid}/fork"))
        .bearer_auth(&token)
        .json(&json!({"message_id": first_user["id"], "title": "earlier branch"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(partial["copied_messages"], 2, "{partial}");
    assert_eq!(partial["session"]["title"], "earlier branch", "{partial}");
    let part_id = partial["session"]["id"].as_str().unwrap();
    let part: Value = client
        .get(format!("{base}/api/sessions/{part_id}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(part["messages"].as_array().unwrap().len(), 2, "{part}");
    assert_eq!(part["messages"][1]["content"], "first", "{part}");
}



#[tokio::test]
async fn long_context_history_is_summarized_and_compacted() {
    let answer = "answer ".repeat(80);
    let script = (0..8).map(|_| text_outcome(&answer)).collect();
    let (state, provider, _tmp, code) = test_state_budget(script, 1_200).await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();
    let s: Value = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    for turn in 1..=5 {
        let text = format!(
            "Turn {turn}: this deliberately long prompt adds enough text to cross the compaction threshold."
        );
        let resp = client
            .post(format!("{base}/api/sessions/{sid}/prompt"))
            .bearer_auth(&token)
            .json(&json!({"text": text}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 202);
        tokio::time::sleep(Duration::from_millis(180)).await;
    }
    let seen = provider.seen.lock().unwrap();
    assert!(
        seen.iter().any(|req| req
            .messages
            .last()
            .map(|m| m.content.contains("Summarize this conversation"))
            .unwrap_or(false)),
        "provider never received the compaction summary request"
    );
    drop(seen);

    let detail: Value = client
        .get(format!("{base}/api/sessions/{sid}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let messages = detail["messages"].as_array().unwrap();
    assert!(
        messages.iter().any(|m| m["content"]
            .as_str()
            .unwrap_or("")
            .contains("Summary of the earlier conversation")),
        "compacted summary was not persisted: {detail}"
    );
}
#[tokio::test]
async fn edit_file_loop_changes_the_workspace() {
    let edit = ChatOutcome {
        content: String::new(),
        tool_calls: vec![ToolCall {
            id: "c-edit".into(),
            name: "edit_file".into(),
            arguments: json!({
                "path": "note.txt",
                "old_text": "old text",
                "new_text": "new text"
            })
            .to_string(),
        }],
        finish_reason: "tool_calls".into(),
        model: "mock-1".into(),
        ..Default::default()
    };
    let (state, _provider, tmp, code) =
        test_state(vec![edit, text_outcome("edited")], ApprovalMode::Auto, false).await;
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("note.txt"), "old text\n").unwrap();
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();
    let s: Value = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    let resp = client
        .post(format!("{base}/api/sessions/{sid}/prompt"))
        .bearer_auth(&token)
        .json(&json!({"text":"edit a file"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 202);

    let mut ok = false;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let detail: Value = client
            .get(format!("{base}/api/sessions/{sid}"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let msgs = detail["messages"].as_array().unwrap();
        if msgs.iter().any(|m| m["content"] == "edited") {
            ok = true;
            break;
        }
    }
    assert!(ok, "edit_file loop did not finish");
    assert_eq!(std::fs::read_to_string(ws.join("note.txt")).unwrap(), "new text\n");

    let audit: Value = client
        .get(format!("{base}/api/audit?session={sid}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let entry = audit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["tool"] == "edit_file")
        .unwrap_or_else(|| panic!("missing edit_file audit entry: {audit}"));
    assert_eq!(entry["decision"], "allowed");
    assert_eq!(entry["ok"], true);
}

#[tokio::test]
async fn regenerate_rewinds_and_reruns_the_last_turn() {
    let (state, _p, _tmp, code) = test_state(
        vec![
            text_outcome("one"),
            text_outcome("two"),
            text_outcome("two-again"),
        ],
        ApprovalMode::Auto,
        false,
    )
    .await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();
    let s: Value = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    for text in ["first", "second"] {
        client
            .post(format!("{base}/api/sessions/{sid}/prompt"))
            .bearer_auth(&token)
            .json(&json!({"text": text}))
            .send()
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let before: Value = client
        .get(format!("{base}/api/sessions/{sid}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(before["messages"].as_array().unwrap().len(), 5, "{before}");

    let accepted: Value = client
        .post(format!("{base}/api/sessions/{sid}/regenerate"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(accepted["accepted"], true, "{accepted}");
    tokio::time::sleep(Duration::from_millis(350)).await;
    let after: Value = client
        .get(format!("{base}/api/sessions/{sid}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let messages = after["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 5, "{after}");
    let users: Vec<&str> = messages
        .iter()
        .filter(|m| m["role"] == "user")
        .map(|m| m["content"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(users, vec!["first", "second"], "{after}");
    assert_eq!(messages[4]["content"], "two-again", "{after}");
}

#[tokio::test]
async fn cancelling_a_session_stops_its_turn() {
    let (state, _p, _tmp, code) =
        test_state_delayed(vec![text_outcome("should not finish")], ApprovalMode::Auto, false, Duration::from_millis(250)).await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();
    let s: Value = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = s["id"].as_str().unwrap();
    let accepted: Value = client
        .post(format!("{base}/api/sessions/{sid}/prompt"))
        .bearer_auth(&token)
        .json(&json!({"text": "slow request"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let turn_id = accepted["turn_id"].as_str().unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    client
        .post(format!("{base}/api/sessions/{sid}/cancel"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    let turn: Value = client
        .get(format!("{base}/api/turns/{turn_id}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(turn["status"], "error", "{turn}");
    assert!(
        turn["error"].as_str().unwrap_or("").contains("cancelled"),
        "{turn}"
    );
}

#[tokio::test]
async fn schedules_run_a_real_turn() {
    let (state, _p, _tmp, code) =
        test_state(vec![text_outcome("scheduled reply")], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();
    let created: Value = client
        .post(format!("{base}/api/schedules"))
        .bearer_auth(&token)
        .json(&json!({
            "name": "Nightly check",
            "prompt": "summarize the workspace",
            "every_secs": 3600
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let schedule_id = created["id"].as_str().unwrap();
    let listed: Value = client
        .get(format!("{base}/api/schedules"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["schedules"].as_array().unwrap().len(), 1);

    client
        .post(format!("{base}/api/schedules/{schedule_id}/run"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;

    let sessions: Value = client
        .get(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let session = sessions["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["title"] == "Automation · Nightly check")
        .unwrap_or_else(|| panic!("missing automation session: {sessions}"));
    let sid = session["id"].as_str().unwrap();
    let transcript: Value = client
        .get(format!("{base}/api/sessions/{sid}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let text = transcript["messages"].to_string();
    assert!(text.contains("summarize the workspace"), "{text}");
    assert!(text.contains("scheduled reply"), "{text}");

    let after: Value = client
        .get(format!("{base}/api/schedules"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after["schedules"][0]["last_status"], "done");
}

#[tokio::test]
async fn attachments_are_saved_inside_the_workspace() {
    use base64::Engine;
    let (state, _p, _tmp, code) =
        test_state(vec![], ApprovalMode::Auto, false).await;
    let workspace = state.config.workspace_path();
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let encoded = base64::engine::general_purpose::STANDARD.encode(b"hello attachment");
    let uploaded: Value = reqwest::Client::new()
        .post(format!("{base}/api/attachments"))
        .bearer_auth(&token)
        .json(&json!({"name": "../evil name.txt", "data": encoded}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let path = uploaded["path"].as_str().unwrap();
    assert!(path.starts_with("uploads/"), "{uploaded}");
    assert!(path.ends_with("-evil_name.txt"), "{uploaded}");
    let full = workspace.join(path);
    assert_eq!(std::fs::read(&full).unwrap(), b"hello attachment");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&full).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[tokio::test]
async fn message_search_returns_session_and_snippet() {
    let (state, _p, _tmp, code) =
        test_state(vec![text_outcome("ok")], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();
    let s: Value = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    client
        .post(format!("{base}/api/sessions/{sid}/prompt"))
        .bearer_auth(&token)
        .json(&json!({"text": "lunar eclipse calibration notes"}))
        .send()
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    let found: Value = client
        .get(format!("{base}/api/search?q=lunar"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let hit = found["hits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["session_id"] == sid)
        .unwrap_or_else(|| panic!("missing search hit: {found}"));
    assert_eq!(hit["session_title"], "lunar eclipse calibration notes");
    assert_eq!(hit["role"], "user");
    assert!(
        hit["snippet"].as_str().unwrap().contains("lunar"),
        "{hit}"
    );
}

#[tokio::test]
async fn first_prompt_titles_a_generic_session() {
    let (state, _p, _tmp, code) =
        test_state(vec![text_outcome("ok")], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();
    let s: Value = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    client
        .post(format!("{base}/api/sessions/{sid}/prompt"))
        .bearer_auth(&token)
        .json(&json!({"text": "Review the migration plan\nand list the risks"}))
        .send()
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    let detail: Value = client
        .get(format!("{base}/api/sessions/{sid}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["session"]["title"], "Review the migration plan");
}

#[tokio::test]
async fn artifact_download_returns_file_bytes() {
    let (state, _p, _tmp, code) = test_state(vec![], ApprovalMode::Auto, false).await;
    let workspace = state.config.workspace_path();
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("report.txt"), b"artifact bytes").unwrap();
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let response = reqwest::Client::new()
        .get(format!("{base}/api/artifacts/download?path=report.txt"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(
        response
            .headers()
            .get("content-disposition")
            .unwrap()
            .to_str()
            .unwrap(),
        "attachment; filename=\"report.txt\""
    );
    assert_eq!(response.bytes().await.unwrap().as_ref(), b"artifact bytes");
}

#[tokio::test]
async fn session_export_is_markdown_with_transcript() {
    let (state, _p, _tmp, code) =
        test_state(vec![text_outcome("exported answer")], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();
    let s: Value = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .json(&json!({"title": "Export me"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    client
        .post(format!("{base}/api/sessions/{sid}/prompt"))
        .bearer_auth(&token)
        .json(&json!({"text": "export this"}))
        .send()
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let resp = client
        .get(format!("{base}/api/sessions/{sid}/export"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(
        resp.headers()["content-type"]
            .to_str()
            .unwrap()
            .contains("text/markdown"),
        "wrong content type"
    );
    let body = resp.text().await.unwrap();
    assert!(body.starts_with("# Export me"), "{body}");
    assert!(body.contains("## User"), "{body}");
    assert!(body.contains("export this"), "{body}");
    assert!(body.contains("## Assistant"), "{body}");
    assert!(body.contains("exported answer"), "{body}");
}

#[tokio::test]
async fn memory_edit_updates_row_and_search_entry() {
    let (state, _p, _tmp, code) =
        test_state(vec![text_outcome("x")], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();
    let hit: Value = client
        .post(format!("{base}/api/memory"))
        .bearer_auth(&token)
        .json(&json!({"content": "oldmemory phrase", "tags": ["test"]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = hit["id"].as_str().unwrap();
    let updated: Value = client
        .patch(format!("{base}/api/memory/{id}"))
        .bearer_auth(&token)
        .json(&json!({"content": "newmemory phrase"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(updated["updated"], true);
    let old: Value = client
        .get(format!("{base}/api/memory?q=oldmemory"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(old["memories"].as_array().unwrap().is_empty(), "{old}");
    let new: Value = client
        .get(format!("{base}/api/memory?q=newmemory"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(new["memories"][0]["content"], "newmemory phrase");
    assert_eq!(new["memories"][0]["tags"][0], "test");
}

#[tokio::test]
async fn memory_delete_removes_row_and_search_entry() {
    let (state, _p, _tmp, code) =
        test_state(vec![text_outcome("x")], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();
    let hit: Value = client
        .post(format!("{base}/api/memory"))
        .bearer_auth(&token)
        .json(&json!({"content": "zephyrmemory belongs to the test", "tags": ["test"]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = hit["id"].as_str().unwrap().to_string();
    let deleted: Value = client
        .delete(format!("{base}/api/memory/{id}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(deleted["deleted"], true);
    let found: Value = client
        .get(format!("{base}/api/memory?q=zephyrmemory"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(found["memories"].as_array().unwrap().is_empty(), "{found}");
}

#[tokio::test]
async fn runtime_stats_are_reported() {
    let (state, _p, _tmp, code) = test_state(vec![], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let stats: Value = reqwest::Client::new()
        .get(format!("{base}/api/stats"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(stats["rss_bytes"].as_u64().unwrap() > 0);
    assert!(stats["providers"].as_u64().unwrap() >= 1);
    assert!(stats["bots"].as_u64().unwrap() >= 1);
    assert_eq!(stats["sessions"], 0);
}

#[tokio::test]
async fn agui_streams_text_and_finishes() {
    let (state, _p, _tmp, _code) =
        test_state(vec![text_outcome("agui reply")], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    unsafe { std::env::set_var("HADAL_AGUI_SECRET", "agui-test-secret") };
    let resp = reqwest::Client::new()
        .post(format!("{base}/agui"))
        .header("x-hadal-agui-secret", "agui-test-secret")
        .json(&json!({
            "threadId": "thread-1",
            "runId": "run-1",
            "messages": [{"role":"user","content":"hello"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body = resp.text().await.unwrap();
    assert!(body.contains("RUN_STARTED"), "{body}");
    assert!(body.contains("TEXT_MESSAGE_CONTENT"), "{body}");
    assert!(body.contains("agui reply"), "{body}");
    assert!(body.contains("RUN_FINISHED"), "{body}");
    assert!(!body.contains("RUN_ERROR"), "{body}");
}

#[tokio::test]
async fn agui_streams_tool_events() {
    let mut first = ChatOutcome {
        finish_reason: "tool_calls".into(),
        model: "mock-1".into(),
        ..Default::default()
    };
    first.tool_calls.push(ToolCall {
        id: "call-1".into(),
        name: "list_dir".into(),
        arguments: json!({"path":"."}).to_string(),
    });
    let (state, _p, _tmp, _code) =
        test_state(vec![first, text_outcome("tool done")], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    unsafe { std::env::set_var("HADAL_AGUI_SECRET", "agui-test-secret") };
    let resp = reqwest::Client::new()
        .post(format!("{base}/agui"))
        .header("x-hadal-agui-secret", "agui-test-secret")
        .json(&json!({
            "threadId": "thread-tool",
            "runId": "run-tool",
            "messages": [{"role":"user","content":"list files"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body = resp.text().await.unwrap();
    for event in [
        "TOOL_CALL_START",
        "TOOL_CALL_ARGS",
        "TOOL_CALL_END",
        "TOOL_CALL_RESULT",
    ] {
        assert!(body.contains(event), "missing {event}: {body}");
    }
    assert!(body.contains("list_dir"), "{body}");
    assert!(body.contains("TOOL_CALL_RESULT"), "{body}");
    assert!(body.contains("RUN_FINISHED"), "{body}");
}

#[tokio::test]
async fn bot_registry_crud_is_persisted_and_usable() {
    let (state, _p, _tmp, code) =
        test_state(vec![text_outcome("x")], ApprovalMode::Auto, false).await;
    let store = state.store.clone();
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();

    let created: Value = client
        .post(format!("{base}/api/bots"))
        .bearer_auth(&token)
        .json(&json!({
            "id": "debugger",
            "name": "Debugger",
            "emoji": "🐞",
            "description": "finds bugs",
            "system_extra": "You are Debugger.",
            "provider": "",
            "model": ""
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(created["bot"]["id"], "debugger");

    let bots: Value = client
        .get(format!("{base}/api/bots"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        bots["bots"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["id"] == "debugger"),
        "{bots}"
    );

    let session: Value = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .json(&json!({"bot_id": "debugger"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(session["title"], "Debugger chat");

    let persisted = store.get_kv("bots").await.unwrap().unwrap_or_default();
    assert!(persisted.contains("debugger"), "{persisted}");

    let deleted: Value = client
        .delete(format!("{base}/api/bots/debugger"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(deleted["deleted"], true);
    let bots: Value = client
        .get(format!("{base}/api/bots"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        !bots["bots"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["id"] == "debugger"),
        "{bots}"
    );
}

#[tokio::test]
async fn bot_tool_allowlist_filters_specs_and_blocks_calls() {
    let mut first = ChatOutcome {
        finish_reason: "tool_calls".into(),
        model: "mock-1".into(),
        ..Default::default()
    };
    first.tool_calls.push(ToolCall {
        id: "blocked-1".into(),
        name: "write_file".into(),
        arguments: json!({"path":"bot.txt","content":"must not land"}).to_string(),
    });
    let (state, provider, tmp, code) =
        test_state(vec![first, text_outcome("blocked")], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();
    let session: Value = client
        .post(format!("{base}/api/bots"))
        .bearer_auth(&token)
        .json(&json!({
            "id": "reader",
            "name": "Reader",
            "allowed_tools": ["list_dir"]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(session["bot"]["allowed_tools"][0], "list_dir");
    let listed: Value = client
        .get(format!("{base}/api/bots"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        listed["bots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["id"] == "reader")
            .unwrap()["allowed_tools"][0],
        "list_dir"
    );
    let session: Value = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .json(&json!({"bot_id": "reader"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = session["id"].as_str().unwrap();
    client
        .post(format!("{base}/api/sessions/{sid}/prompt"))
        .bearer_auth(&token)
        .json(&json!({"text":"write the file"}))
        .send()
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;

    let seen = provider.seen.lock().unwrap();
    let names: Vec<&str> = seen[0].tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["list_dir"], "allowlist not applied: {names:?}");
    assert!(!tmp.path().join("ws/bot.txt").exists());
}

#[tokio::test]
async fn prompt_idempotency_returns_the_same_turn() {
    let (state, _p, _tmp, code) =
        test_state(vec![text_outcome("idem reply")], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();
    let session: Value = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .json(&json!({"title":"idem"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = session["id"].as_str().unwrap();
    let first: Value = client
        .post(format!("{base}/api/sessions/{sid}/prompt"))
        .bearer_auth(&token)
        .json(&json!({"text":"hello","idempotency_key":"key-1"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first["accepted"], true);
    let turn_id = first["turn_id"].as_str().unwrap().to_string();

    let second: Value = client
        .post(format!("{base}/api/sessions/{sid}/prompt"))
        .bearer_auth(&token)
        .json(&json!({"text":"hello again","idempotency_key":"key-1"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(second["turn_id"], turn_id.as_str());
    assert_eq!(second["accepted"], false);

    tokio::time::sleep(Duration::from_millis(250)).await;
    let turn: Value = client
        .get(format!("{base}/api/turns/{turn_id}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(turn["status"], "done");
}

#[tokio::test]
async fn slack_challenge_and_message_are_accepted() {
    let (state, _p, _tmp, code) =
        test_state(vec![text_outcome("slack reply")], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let client = reqwest::Client::new();
    let challenge: Value = client
        .post(format!("{base}/channels/slack"))
        .json(&json!({"type":"url_verification","challenge":"abc123"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(challenge["challenge"], "abc123");

    let body = json!({
        "type":"event_callback",
        "event": {"type":"message","text":"hello from slack","channel":"C123"}
    });
    let resp = client
        .post(format!("{base}/channels/slack"))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    tokio::time::sleep(Duration::from_millis(300)).await;

    let token = pair(&base, &code).await;
    let sessions: Value = client
        .get(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        sessions["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["title"] == "slack C123"),
        "{sessions}"
    );
}

#[tokio::test]
async fn discord_ping_is_signed_and_answered() {
    use ed25519_dalek::{Signer, SigningKey};
    let (state, _p, _tmp, _code) =
        test_state(vec![text_outcome("x")], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let signing = SigningKey::from_bytes(&[9u8; 32]);
    unsafe {
        std::env::set_var(
            "HADAL_DISCORD_TEST_PUBLIC",
            hex::encode(signing.verifying_key().to_bytes()),
        )
    };
    let body = r#"{"type":1}"#;
    let timestamp = "1700000000";
    let mut message = timestamp.as_bytes().to_vec();
    message.extend_from_slice(body.as_bytes());
    let signature = hex::encode(signing.sign(&message).to_bytes());
    let resp = reqwest::Client::new()
        .post(format!("{base}/channels/discord"))
        .header("x-signature-timestamp", timestamp)
        .header("x-signature-ed25519", signature)
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let value: Value = resp.json().await.unwrap();
    assert_eq!(value["type"], 1);
    unsafe { std::env::remove_var("HADAL_DISCORD_TEST_PUBLIC") };
}

#[tokio::test]
async fn whatsapp_verifies_challenge_and_accepts_a_text_message() {
    let (state, _p, _tmp, code) =
        test_state(vec![text_outcome("wa reply")], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    unsafe { std::env::set_var("HADAL_WHATSAPP_TEST_VERIFY", "wa-verify") };
    let client = reqwest::Client::new();
    let challenge: String = client
        .get(format!(
            "{base}/channels/whatsapp?hub.mode=subscribe&hub.verify_token=wa-verify&hub.challenge=abc123"
        ))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(challenge, "abc123");

    let body = json!({
        "object": "whatsapp_business_account",
        "entry": [{"changes": [{"value": {
            "metadata": {"phone_number_id": ""},
            "messages": [{"from": "15551234567", "type": "text", "text": {"body": "hello from whatsapp"}}]
        }}]}]
    });
    let resp: Value = client
        .post(format!("{base}/channels/whatsapp"))
        .json(&body)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(resp["handled"], 1);
    tokio::time::sleep(Duration::from_millis(300)).await;

    let token = pair(&base, &code).await;
    let sessions: Value = client
        .get(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        sessions["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["title"] == "whatsapp 15551234567"),
        "{sessions}"
    );
    unsafe { std::env::remove_var("HADAL_WHATSAPP_TEST_VERIFY") };
}

#[tokio::test]
async fn pairing_code_rotates_after_use() {
    let (state, _p, _tmp, code) = test_state(vec![], ApprovalMode::Auto, false).await;
    let observer = state.clone();
    let base = spawn(state).await;
    let client = reqwest::Client::new();
    let first = client
        .post(format!("{base}/api/pair"))
        .json(&json!({"code": code}))
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), 200);
    let reused = client
        .post(format!("{base}/api/pair"))
        .json(&json!({"code": code}))
        .send()
        .await
        .unwrap();
    assert_eq!(reused.status(), 400);
    let next = observer.pairing_code.read().await.clone();
    assert_ne!(next, code);
    let second = client
        .post(format!("{base}/api/pair"))
        .json(&json!({"code": next}))
        .send()
        .await
        .unwrap();
    assert_eq!(second.status(), 200);
}

#[tokio::test]
async fn pairing_attempts_are_rate_limited() {
    let (state, _p, _tmp, _code) =
        test_state(vec![], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let client = reqwest::Client::new();
    for i in 0..8 {
        let resp = client
            .post(format!("{base}/api/pair"))
            .json(&json!({"code": format!("WRONG-{i}")}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 400, "attempt {i}");
    }
    let resp = client
        .post(format!("{base}/api/pair"))
        .json(&json!({"code": "WRONG-9"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 429);
}

#[tokio::test]
async fn auth_rejects_unpaired_and_bad_code() {
    let (state, _p, _tmp, _code) = test_state(vec![text_outcome("x")], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let client = reqwest::Client::new();
    let resp = client.get(format!("{base}/api/sessions")).send().await.unwrap();
    assert_eq!(resp.status(), 401);

    let resp = client
        .post(format!("{base}/api/pair"))
        .json(&json!({"code":"WRONG"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
}

#[tokio::test]
async fn health_is_public() {
    let (state, _p, _tmp, _code) = test_state(vec![], ApprovalMode::Auto, true).await;
    let base = spawn(state).await;
    let v: Value = reqwest::get(format!("{base}/api/health"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["status"], "ok");
}

#[tokio::test]
async fn tools_and_artifacts_are_bounded() {
    let (state, _p, tmp, code) = test_state(vec![], ApprovalMode::Auto, false).await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();

    std::fs::create_dir_all(tmp.path().join("ws")).unwrap();
    std::fs::write(tmp.path().join("ws/note.txt"), "hello artifact").unwrap();
    std::fs::write(tmp.path().join("secret.txt"), "do not read").unwrap();

    let tools: Value = client
        .get(format!("{base}/api/tools"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(tools["count"].as_u64().unwrap() >= 10);
    assert!(tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "read_file"));

    let arts: Value = client
        .get(format!("{base}/api/artifacts"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(arts["files"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["path"] == "note.txt"));

    let file: Value = client
        .get(format!("{base}/api/artifacts/file"))
        .bearer_auth(&token)
        .query(&[("path", "note.txt")])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(file["content"], "hello artifact");

    let escaped = client
        .get(format!("{base}/api/artifacts/file"))
        .bearer_auth(&token)
        .query(&[("path", "../secret.txt")])
        .send()
        .await
        .unwrap();
    assert_eq!(escaped.status(), 400);
}

/// Minimal tempdir helper (no extra dev-dependency).
#[tokio::test]
async fn provider_fallback_answers_when_primary_fails() {
    let (state, provider, _tmp, code) = test_state_full(
        vec![text_outcome("fallback answer")],
        ApprovalMode::Auto,
        false,
        Duration::ZERO,
        Vec::new(),
        vec![("broken".into(), Arc::new(FailingProvider))],
        vec!["mock/mock-1".into()],
        AgentConfig::default(),
    )
    .await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();
    let s: Value = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .json(&json!({"title":"Fallback","provider":"broken","model":"mock-1"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    client
        .post(format!("{base}/api/sessions/{sid}/prompt"))
        .bearer_auth(&token)
        .json(&json!({"text":"use the fallback"}))
        .send()
        .await
        .unwrap();

    let mut answer = String::new();
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let detail: Value = client
            .get(format!("{base}/api/sessions/{sid}"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if let Some(m) = detail["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "assistant")
        {
            answer = m["content"].as_str().unwrap_or("").to_string();
            break;
        }
    }
    assert_eq!(answer, "fallback answer");
    assert_eq!(
        provider.seen.lock().unwrap().len(),
        1,
        "the mock fallback should serve the only provider call"
    );
}

struct RecordingHook {
    started: Mutex<Vec<uuid::Uuid>>,
    ended: Mutex<Vec<uuid::Uuid>>,
}

#[async_trait]
impl ToolHook for RecordingHook {
    async fn pre_tool_call(&self, _call: &HookCall) -> hadal_core::Result<HookDecision> {
        Ok(HookDecision::Allow)
    }
    async fn on_session_start(&self, session_id: uuid::Uuid) {
        self.started.lock().unwrap().push(session_id);
    }
    async fn on_session_end(&self, session_id: uuid::Uuid) {
        self.ended.lock().unwrap().push(session_id);
    }
}

#[tokio::test]
async fn session_lifecycle_hooks_fire_on_create_and_delete() {
    let hook = Arc::new(RecordingHook {
        started: Mutex::new(Vec::new()),
        ended: Mutex::new(Vec::new()),
    });
    let (state, _provider, _tmp, code) = test_state_delayed_hooks(
        vec![],
        ApprovalMode::Auto,
        false,
        Duration::ZERO,
        vec![hook.clone()],
    )
    .await;
    let base = spawn(state).await;
    let token = pair(&base, &code).await;
    let client = reqwest::Client::new();

    let s: Value = client
        .post(format!("{base}/api/sessions"))
        .bearer_auth(&token)
        .json(&json!({"title": "Lifecycle"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let session_id = uuid::Uuid::parse_str(s["id"].as_str().unwrap()).unwrap();
    assert_eq!(
        hook.started.lock().unwrap().as_slice(),
        &[session_id],
        "create should fire on_session_start once"
    );

    let resp = client
        .delete(format!("{base}/api/sessions/{session_id}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        hook.ended.lock().unwrap().as_slice(),
        &[session_id],
        "delete should fire on_session_end once"
    );
}

mod tempdir {
    use std::path::{Path, PathBuf};

    pub struct TempDir(PathBuf);
    impl TempDir {
        pub fn new(prefix: &str) -> Self {
            let p = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        pub fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
