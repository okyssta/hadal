//! Tool calls and their results stay paired, and Stop ends a running tool.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use hadal_core::agent::{Agent, DenyApprover};
use hadal_core::config::{AgentConfig, ProviderKind};
use hadal_core::events::{AgentEvent, cut_short};
use hadal_core::model::{
    ChatMessage, ChatOutcome, ChatRequest, ProviderEvent, Role, ToolCall, ToolSpec,
};
use hadal_core::provider::{Provider, ProviderRegistry};
use hadal_core::store::ConversationStore;
use hadal_core::tools::{Tool, ToolCtx, ToolOutput, ToolRegistry};
use hadal_store::SqliteStore;
use tokio::sync::{Notify, broadcast, mpsc};
use uuid::Uuid;

/// Answers from a script and records what it was sent.
#[derive(Default)]
struct Script {
    replies: Mutex<VecDeque<ChatOutcome>>,
    requests: Mutex<Vec<ChatRequest>>,
}

#[async_trait]
impl Provider for Script {
    fn id(&self) -> &str {
        "fake"
    }
    fn kind(&self) -> ProviderKind {
        ProviderKind::Openai
    }
    fn models(&self) -> Vec<String> {
        vec!["m".into()]
    }
    fn default_model(&self) -> String {
        "m".into()
    }
    async fn stream_chat(
        &self,
        req: ChatRequest,
        _tx: mpsc::Sender<ProviderEvent>,
    ) -> hadal_core::Result<ChatOutcome> {
        self.requests.lock().unwrap().push(req);
        Ok(self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| reply("done", &[])))
    }
}

fn reply(content: &str, calls: &[(&str, &str, &str)]) -> ChatOutcome {
    ChatOutcome {
        content: content.into(),
        tool_calls: calls
            .iter()
            .map(|(id, name, arguments)| call(id, name, arguments))
            .collect(),
        ..Default::default()
    }
}

fn call(id: &str, name: &str, arguments: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        arguments: arguments.into(),
    }
}

/// `echo` returns at once, `slow` never finishes, `crash` panics.
struct Probe(&'static str, Arc<Notify>);

#[async_trait]
impl Tool for Probe {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.0.into(),
            description: "test tool".into(),
            parameters: serde_json::json!({"type": "object", "properties": {}}),
        }
    }
    async fn execute(
        &self,
        _ctx: &ToolCtx,
        _args: serde_json::Value,
    ) -> hadal_core::Result<ToolOutput> {
        match self.0 {
            "slow" => {
                self.1.notify_one();
                std::future::pending().await
            }
            "crash" => panic!("boom"),
            _ => Ok(ToolOutput::ok("ok")),
        }
    }
}

struct Rig {
    agent: Arc<Agent>,
    store: Arc<SqliteStore>,
    script: Arc<Script>,
    slow_started: Arc<Notify>,
}

impl Rig {
    fn new(replies: Vec<ChatOutcome>) -> Self {
        Self::with(replies, AgentConfig::default())
    }

    fn with(replies: Vec<ChatOutcome>, config: AgentConfig) -> Self {
        let script = Arc::new(Script {
            replies: Mutex::new(replies.into()),
            ..Default::default()
        });
        let mut providers: std::collections::BTreeMap<String, Arc<dyn Provider>> =
            Default::default();
        providers.insert("fake".into(), script.clone());
        let store = Arc::new(SqliteStore::open_memory().unwrap());
        let slow_started = Arc::new(Notify::new());
        let mut tools = ToolRegistry::new();
        for name in ["echo", "slow", "crash"] {
            tools = tools.register(Arc::new(Probe(name, slow_started.clone())));
        }
        let ctx = ToolCtx::new(
            std::env::temp_dir(),
            Vec::new(),
            64_000,
            Duration::from_secs(5),
            Vec::new(),
        );
        let agent = Agent::new(
            Arc::new(ProviderRegistry::from_providers(providers)),
            store.clone(),
            Arc::new(tools),
            config,
            ctx,
            Arc::new(DenyApprover),
            ("fake".into(), "m".into()),
        );
        Self {
            agent: Arc::new(agent),
            store,
            script,
            slow_started,
        }
    }

    async fn turn(&self, session: Uuid, text: &str) -> hadal_core::Result<Uuid> {
        let (events, _rx) = broadcast::channel(64);
        self.agent.run_turn(session, text.into(), events).await
    }

    async fn session(&self) -> Uuid {
        self.agent.create_session("t").await.unwrap().id
    }

    async fn history(&self, session: Uuid) -> Vec<ChatMessage> {
        self.store.list_messages(session).await.unwrap()
    }
}

/// Every call is followed by its own result, which is what providers require.
fn assert_paired(history: &[ChatMessage]) {
    let mut open: Vec<&str> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for m in history {
        if m.role == Role::Tool {
            let id = m.tool_call_id.as_deref().unwrap();
            let at = open.iter().position(|o| *o == id);
            assert!(at.is_some(), "result without a call: {id}");
            open.remove(at.unwrap());
            continue;
        }
        assert!(open.is_empty(), "calls without results: {open:?}");
        for c in &m.tool_calls {
            assert!(seen.insert(c.id.clone()), "id used twice: {}", c.id);
            open.push(&c.id);
        }
    }
    assert!(open.is_empty(), "calls without results: {open:?}");
}

fn results(history: &[ChatMessage]) -> Vec<&str> {
    history
        .iter()
        .filter(|m| m.role == Role::Tool)
        .map(|m| m.content.as_str())
        .collect()
}

#[tokio::test]
async fn a_call_left_without_a_result_is_repaired_before_sending() {
    let rig = Rig::new(Vec::new());
    let session = rig.session().await;
    let mut assistant = ChatMessage::assistant("");
    assistant.tool_calls = vec![call("call_0", "echo", "{}")];
    for m in [ChatMessage::user("go"), assistant] {
        rig.store.append_message(session, &m).await.unwrap();
    }
    rig.turn(session, "and now?").await.unwrap();

    let sent = rig.script.requests.lock().unwrap()[0].messages.clone();
    assert_paired(&sent);
    assert!(results(&sent)[0].contains("interrupted"));
}

#[tokio::test]
async fn repeated_call_ids_are_made_unique() {
    let rig = Rig::new(vec![
        reply("", &[("call_0", "echo", "{}"), ("call_0", "echo", "{}")]),
        reply("", &[("call_0", "echo", "{}")]),
    ]);
    let session = rig.session().await;
    rig.turn(session, "repeat ids").await.unwrap();

    let history = rig.history(session).await;
    assert_eq!(results(&history), ["ok", "ok", "ok"]);
    assert_paired(&history);
}

#[tokio::test]
async fn stop_ends_the_running_tool_and_skips_the_rest() {
    let rig = Rig::new(vec![reply("", &[("a", "slow", "{}"), ("b", "echo", "{}")])]);
    let session = rig.session().await;
    let agent = rig.agent.clone();
    let turn = tokio::spawn(async move {
        let (events, _rx) = broadcast::channel(64);
        agent.run_turn(session, "hang".into(), events).await
    });
    rig.slow_started.notified().await;
    rig.agent.cancel_session(session);

    let outcome = tokio::time::timeout(Duration::from_secs(5), turn)
        .await
        .expect("stop did not end the turn")
        .unwrap();
    assert!(outcome.is_err());
    let history = rig.history(session).await;
    assert_paired(&history);
    let out = results(&history);
    assert_eq!(out.len(), 2);
    assert!(out.iter().all(|r| r.contains("cancelled")), "{out:?}");
}

#[tokio::test]
async fn a_crashing_tool_becomes_an_error_result() {
    let rig = Rig::new(vec![reply("", &[("a", "crash", "{}")])]);
    let session = rig.session().await;
    rig.turn(session, "crash").await.unwrap();

    let history = rig.history(session).await;
    assert_eq!(results(&history), ["tool 'crash' crashed"]);
}

#[tokio::test]
async fn malformed_arguments_are_reported_but_never_replayed() {
    let mut cut = reply("", &[("a", "echo", "{\"text\":\"ha")]);
    cut.finish_reason = "length".into();
    let rig = Rig::new(vec![cut]);
    let session = rig.session().await;
    rig.turn(session, "cut off").await.unwrap();

    let sent = rig.script.requests.lock().unwrap()[1].messages.clone();
    assert_paired(&sent);
    let replayed = sent.iter().flat_map(|m| &m.tool_calls).next().unwrap();
    assert_eq!(replayed.arguments, "{}");
    assert!(results(&sent)[0].contains("output token limit"));
}

#[tokio::test]
async fn compaction_keeps_pairs_together_and_earlier_summaries() {
    let rig = Rig::new(vec![reply("new summary", &[])]);
    let session = rig.session().await;
    let mut seeded = vec![
        ChatMessage::system("prompt"),
        ChatMessage::system("EARLIER SUMMARY"),
        ChatMessage::user("start"),
    ];
    // Six messages from the end lands between a call and its results.
    let mut assistant = ChatMessage::assistant("");
    assistant.tool_calls = (0..6).map(|i| call(&i.to_string(), "echo", "{}")).collect();
    seeded.push(assistant);
    seeded.extend((0..6).map(|i| ChatMessage::tool(i.to_string(), "echo", "ok")));
    seeded.push(ChatMessage::assistant("finished"));
    for m in &seeded {
        rig.store.append_message(session, m).await.unwrap();
    }
    rig.agent.compact_now(session).await.unwrap();

    let asked = rig.script.requests.lock().unwrap()[0].messages[0]
        .content
        .clone();
    assert!(asked.contains("EARLIER SUMMARY"), "{asked}");
    let history = rig.history(session).await;
    assert_paired(&history);
    assert_eq!(history[0].content, "prompt");
}

/// A turn of `steps` tool calls of about 35 tokens, each reported at `tokens`
/// prompt tokens.
fn long_turn(steps: usize, tokens: u64) -> Vec<ChatOutcome> {
    let arguments = format!("{{\"text\":\"{}\"}}", "x".repeat(100));
    (0..steps)
        .map(|i| {
            let mut r = reply("", &[(&format!("c{i}"), "echo", &arguments)]);
            r.usage.input_tokens = tokens;
            r
        })
        .collect()
}

#[tokio::test]
async fn a_long_reply_is_compacted_between_its_steps() {
    // 90% full by the provider's count; the messages themselves are tiny.
    let mut replies = long_turn(8, 900);
    replies.insert(7, reply("SUMMARY", &[]));
    let config = AgentConfig {
        context_window: 1000,
        ..Default::default()
    };
    let rig = Rig::with(replies, config);
    let session = rig.session().await;
    rig.turn(session, "THE TASK").await.unwrap();

    let requests = rig.script.requests.lock().unwrap();
    let summaries: Vec<usize> = (0..requests.len())
        .filter(|i| requests[*i].tools.is_empty())
        .collect();
    // Once two old steps are worth it (5% of the window), and not again for the
    // one step that follows.
    assert_eq!(summaries.len(), 1, "{summaries:?}");
    let after = &requests[summaries[0] + 1].messages;
    assert_paired(after);
    assert!(after[1].content.contains("SUMMARY"));
    assert_eq!(after[2].content, "THE TASK");
    assert_eq!(after[2].role, Role::User);
    let tasks = after.iter().filter(|m| m.content == "THE TASK").count();
    assert_eq!(tasks, 1);
    drop(requests);

    let history = rig.history(session).await;
    assert_paired(&history);
    assert_eq!(history.last().unwrap().content, "done");
}

#[tokio::test]
async fn a_reply_that_fits_is_not_compacted() {
    let rig = Rig::with(
        long_turn(7, 700),
        AgentConfig {
            context_window: 1000,
            ..Default::default()
        },
    );
    let session = rig.session().await;
    rig.turn(session, "task").await.unwrap();
    let requests = rig.script.requests.lock().unwrap();
    assert!(requests.iter().all(|r| !r.tools.is_empty()));
}

#[tokio::test]
async fn a_turn_says_when_the_step_limit_ended_it() {
    let rig = Rig::with(long_turn(7, 10), AgentConfig::default());
    let session = rig.session().await;
    rig.agent.set_limits(3, 60);
    let (tx, mut rx) = broadcast::channel(256);
    rig.agent
        .run_turn(session, "task".into(), tx)
        .await
        .unwrap();
    let mut end = None;
    while let Ok(ev) = rx.try_recv() {
        if let AgentEvent::TurnFinished {
            finish_reason,
            steps,
            ..
        } = ev
        {
            end = Some((finish_reason, steps));
        }
    }
    let (reason, steps) = end.expect("the turn finished");
    assert_eq!((reason.as_str(), steps), ("max_steps", 3));
    assert!(cut_short(&reason, steps).unwrap().contains("3 steps"));
    assert!(cut_short("LENGTH", 1).is_some());
    assert_eq!(cut_short("stop", 1), None);
}

#[tokio::test]
async fn reasoning_text_survives_a_reload() {
    let rig = Rig::new(Vec::new());
    let session = rig.session().await;
    let mut assistant = ChatMessage::assistant("answer");
    assistant.reasoning = Some("because".into());
    rig.store.append_message(session, &assistant).await.unwrap();
    let stored = rig.history(session).await;
    assert_eq!(stored[0].reasoning.as_deref(), Some("because"));
}
