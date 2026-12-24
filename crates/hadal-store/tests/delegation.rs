//! `delegate` runs subagents side by side under the same approvals, and
//! `switch_model` moves the rest of one reply to another route.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use hadal_core::agent::{Agent, ApprovalDecision, ApprovalRequest, Approver};
use hadal_core::config::{AgentConfig, Config, ProviderKind, Route};
use hadal_core::model::{ChatOutcome, ChatRequest, ProviderEvent, Role, ToolCall};
use hadal_core::provider::{Provider, ProviderRegistry};
use hadal_core::store::ConversationStore;
use hadal_core::tools::{ToolCtx, default_registry};
use hadal_store::SqliteStore;
use tokio::sync::{broadcast, mpsc};

fn call(id: &str, name: &str, args: serde_json::Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        arguments: args.to_string(),
    }
}

fn has_tool(req: &ChatRequest, name: &str) -> bool {
    req.tools.iter().any(|t| t.name == name)
}

/// The chat's own model: delegates, or switches, as the user message says.
struct Lead;

#[async_trait]
impl Provider for Lead {
    fn id(&self) -> &str {
        "lead"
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
        let mut out = ChatOutcome::default();
        let last = req.messages.last().unwrap();
        match (last.role, last.content.as_str()) {
            (Role::User, "split") => {
                assert!(has_tool(&req, "delegate") && has_tool(&req, "switch_model"));
                for (id, task) in [("a", "look"), ("b", "leak")] {
                    out.tool_calls.push(call(
                        id,
                        "delegate",
                        serde_json::json!({"task": task, "route": "fast"}),
                    ));
                }
            }
            (Role::User, "switch") => out.tool_calls.push(call(
                "s",
                "switch_model",
                serde_json::json!({"route": "fast"}),
            )),
            _ => out.content = "lead done".into(),
        }
        Ok(out)
    }
}

#[derive(Default)]
struct Worker {
    running: AtomicUsize,
    most: AtomicUsize,
}

#[async_trait]
impl Provider for Worker {
    fn id(&self) -> &str {
        "worker"
    }
    fn kind(&self) -> ProviderKind {
        ProviderKind::Openai
    }
    fn models(&self) -> Vec<String> {
        vec!["w".into()]
    }
    fn default_model(&self) -> String {
        "w".into()
    }
    async fn stream_chat(
        &self,
        req: ChatRequest,
        _tx: mpsc::Sender<ProviderEvent>,
    ) -> hadal_core::Result<ChatOutcome> {
        let mut out = ChatOutcome::default();
        let last = req.messages.last().unwrap();
        // After switch_model the parent's history arrives here.
        if last.role == Role::Tool && last.name.as_deref() == Some("switch_model") {
            out.content = format!("worker took over with {}", req.model);
            return Ok(out);
        }
        // A subagent sees only its task and cannot delegate again.
        assert!(!has_tool(&req, "delegate") && !has_tool(&req, "switch_model"));
        let task = &req.messages[1].content;
        if last.role == Role::User {
            assert_eq!(req.messages.len(), 2);
            let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
            self.most.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(100)).await;
            self.running.fetch_sub(1, Ordering::SeqCst);
            out.tool_calls.push(if task == "leak" {
                call("t", "shell", serde_json::json!({"command": "printenv"}))
            } else {
                call("t", "list_dir", serde_json::json!({"path": "."}))
            });
        } else {
            out.content = format!("{task} saw: {}", last.content);
        }
        Ok(out)
    }
}

#[derive(Default)]
struct CountingDenier(AtomicUsize);

#[async_trait]
impl Approver for CountingDenier {
    async fn approve(&self, _req: ApprovalRequest) -> hadal_core::Result<ApprovalDecision> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(ApprovalDecision::Deny)
    }
}

#[tokio::test]
async fn subagents_run_in_parallel_under_the_same_approvals_and_models_switch() {
    let workspace = std::env::temp_dir().join(format!("hadal-delegate-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&workspace).unwrap();
    let worker = Arc::new(Worker::default());
    let mut providers: std::collections::BTreeMap<String, Arc<dyn Provider>> = Default::default();
    providers.insert("lead".into(), Arc::new(Lead));
    providers.insert("worker".into(), worker.clone());
    let registry = Arc::new(ProviderRegistry::from_providers(providers));
    let mut config = Config::default();
    config.delegation.routes.insert(
        "fast".into(),
        Route {
            provider: "worker".into(),
            model: "w".into(),
            description: "cheap".into(),
        },
    );
    registry.set_config(config);

    let store = Arc::new(SqliteStore::open_memory().unwrap());
    let approver = Arc::new(CountingDenier::default());
    let ctx = ToolCtx::new(
        workspace.clone(),
        Vec::new(),
        64_000,
        Duration::from_secs(5),
        Vec::new(),
    );
    let agent = Agent::new(
        registry,
        store.clone(),
        Arc::new(default_registry()),
        AgentConfig::default(),
        ctx,
        approver.clone(),
        ("lead".into(), "m".into()),
    );
    let (events, _rx) = broadcast::channel(256);

    let session = agent.create_session("t").await.unwrap();
    agent
        .run_turn(session.id, "split".into(), events.clone())
        .await
        .unwrap();
    let results: Vec<String> = store
        .list_messages(session.id)
        .await
        .unwrap()
        .into_iter()
        .filter(|m| m.role == Role::Tool)
        .map(|m| m.content)
        .collect();
    assert_eq!(results.len(), 2);
    assert!(results[0].starts_with("[fast · worker/w · 2 step(s)]\nlook saw:"));
    assert!(results[1].contains("leak saw: user denied this tool call"));
    assert_eq!(approver.0.load(Ordering::SeqCst), 1);
    assert_eq!(worker.most.load(Ordering::SeqCst), 2);

    let session = agent.create_session("t").await.unwrap();
    agent
        .run_turn(session.id, "switch".into(), events)
        .await
        .unwrap();
    let messages = store.list_messages(session.id).await.unwrap();
    assert_eq!(messages.last().unwrap().content, "worker took over with w");
    // The switch lasts for that reply only.
    let saved = store.get_session(session.id).await.unwrap().unwrap();
    assert_eq!(
        (saved.provider.as_str(), saved.model.as_str()),
        ("lead", "m")
    );
    std::fs::remove_dir_all(workspace).ok();
}
