//! The agent loop must ask before a shell command reads beyond the workspace.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use hadal_core::agent::{Agent, ApprovalDecision, ApprovalRequest, Approver};
use hadal_core::config::{AgentConfig, ProviderKind};
use hadal_core::model::{ChatOutcome, ChatRequest, ProviderEvent, Role, ToolCall};
use hadal_core::provider::{Provider, ProviderRegistry};
use hadal_core::store::ConversationStore;
use hadal_core::tools::{ToolCtx, default_registry};
use hadal_store::SqliteStore;
use tokio::sync::{broadcast, mpsc};

/// Calls `shell` with the user's message as the command, then stops.
struct ShellCaller;

#[async_trait]
impl Provider for ShellCaller {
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
        let mut out = ChatOutcome::default();
        match req.messages.last() {
            Some(m) if m.role == Role::User => out.tool_calls.push(ToolCall {
                id: "call-1".into(),
                name: "shell".into(),
                arguments: serde_json::json!({ "command": m.content }).to_string(),
            }),
            _ => out.content = "done".into(),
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
async fn shell_reads_beyond_the_workspace_wait_for_approval() {
    let workspace = std::env::temp_dir().join(format!("hadal-approve-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&workspace).unwrap();
    let mut providers: std::collections::BTreeMap<String, Arc<dyn Provider>> = Default::default();
    providers.insert("fake".into(), Arc::new(ShellCaller));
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
        Arc::new(ProviderRegistry::from_providers(providers)),
        store.clone(),
        Arc::new(default_registry()),
        AgentConfig::default(),
        ctx,
        approver.clone(),
        ("fake".into(), "m".into()),
    );

    let asked = Mutex::new(Vec::new());
    for command in ["pwd", "cat ~/.hadal/auth.json", "printenv", "cat ../x"] {
        let session = agent.create_session("t").await.unwrap();
        let before = approver.0.load(Ordering::SeqCst);
        let (events, _rx) = broadcast::channel(64);
        agent
            .run_turn(session.id, command.into(), events)
            .await
            .unwrap();
        if approver.0.load(Ordering::SeqCst) > before {
            let messages = store.list_messages(session.id).await.unwrap();
            let result = messages.iter().find(|m| m.role == Role::Tool).unwrap();
            assert_eq!(result.content, "user denied this tool call");
            asked.lock().unwrap().push(command);
        }
    }
    assert_eq!(
        *asked.lock().unwrap(),
        ["cat ~/.hadal/auth.json", "printenv", "cat ../x"]
    );
    std::fs::remove_dir_all(workspace).ok();
}
