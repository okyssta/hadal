use std::collections::{HashMap, HashSet};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures_util::FutureExt;
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

use crate::cache::ResponseCache;
use crate::config::{AgentConfig, ApprovalMode, Config};
use crate::error::{HadalError, Result};
use crate::events::AgentEvent;
use crate::hooks::{HookCall, HookDecision, ToolHook};
use crate::memory::memory_context;
use crate::model::{
    ChatMessage, ChatOutcome, ChatRequest, LocalAgent, ProviderEvent, Role, ToolCall, Usage,
};
use crate::provider::ProviderRegistry;
use crate::store::{ConversationStore, Session, ToolAudit};
use crate::tools::{Tool, ToolCtx, ToolOutput, ToolRegistry};

mod delegate;

/// Upper bound for one tool result in the model-facing transcript.
const MAX_TOOL_RESULT_BYTES: usize = 32_000;
/// Messages that automatic compaction keeps word for word.
const COMPACT_KEEP: usize = 10;

enum Compaction {
    /// Too little to summarise so far to be worth a model call.
    NotYet,
    Failed,
    Done(Vec<ChatMessage>),
}
const INTERRUPTED: &str = "tool call was interrupted before it returned a result";
const CANCELLED: &str = "cancelled by the user before it finished";

#[derive(Debug, Clone)]
pub struct ApprovalRequest {
    pub session_id: Uuid,
    pub turn_id: Uuid,
    pub approval_id: String,
    pub call_id: String,
    pub name: String,
    pub arguments: serde_json::Value,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalDecision {
    Allow,
    Deny,
}

#[async_trait]
pub trait Approver: Send + Sync {
    async fn approve(&self, req: ApprovalRequest) -> Result<ApprovalDecision>;
}

/// Used by the CLI and tests: every call is allowed.
pub struct AutoApprover;

#[async_trait]
impl Approver for AutoApprover {
    async fn approve(&self, _req: ApprovalRequest) -> Result<ApprovalDecision> {
        Ok(ApprovalDecision::Allow)
    }
}

/// Smart approval: auto-allow low-risk tools, ask a human only for
/// high-risk ones (shell, writes outside the workspace, network calls).
pub struct SmartApprover {
    inner: Arc<dyn Approver>,
}

impl SmartApprover {
    pub fn new(inner: Arc<dyn Approver>) -> Self {
        Self { inner }
    }
}

pub fn smart_is_high_risk(name: &str, arguments: &serde_json::Value) -> bool {
    let n = name.to_lowercase();
    let high_names = [
        "shell",
        "bash",
        "exec",
        "command",
        "run_command",
        "terminal",
        "process",
        "write_file",
        "patch",
        "edit_file",
        "apply_patch",
        "delete",
        "remove_file",
        "move_file",
        "web_fetch",
        "http_request",
        "browser",
        "deploy",
        "publish",
    ];
    if high_names.iter().any(|h| n.contains(h)) {
        return true;
    }
    // Anything but GET or HEAD can change something on the other end.
    if n == "http_fetch" {
        let method = arguments["method"].as_str().unwrap_or("GET");
        if !method.eq_ignore_ascii_case("GET") && !method.eq_ignore_ascii_case("HEAD") {
            return true;
        }
    }
    // Writes outside the workspace are high risk.
    let args_text = arguments.to_string().to_lowercase();
    if args_text.contains("/etc/")
        || args_text.contains("~/.ssh")
        || args_text.contains("/root/")
        || args_text.contains("..\\")
        || args_text.contains("../")
    {
        return true;
    }
    false
}

#[async_trait]
impl Approver for SmartApprover {
    async fn approve(&self, req: ApprovalRequest) -> Result<ApprovalDecision> {
        if smart_is_high_risk(&req.name, &req.arguments) {
            self.inner.approve(req).await
        } else {
            Ok(ApprovalDecision::Allow)
        }
    }
}

/// Refuses every mutating call (used for read-only demos).
pub struct DenyApprover;

#[async_trait]
impl Approver for DenyApprover {
    async fn approve(&self, _req: ApprovalRequest) -> Result<ApprovalDecision> {
        Ok(ApprovalDecision::Deny)
    }
}

pub struct Agent {
    pub providers: Arc<ProviderRegistry>,
    pub store: Arc<dyn ConversationStore>,
    pub tools: Arc<ToolRegistry>,
    pub config: AgentConfig,
    pub ctx: ToolCtx,
    pub approver: Arc<dyn Approver>,
    pub cache: Arc<ResponseCache>,
    pub default_route: (String, String),
    pub hooks: Vec<Arc<dyn ToolHook>>,
    locks: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>,
    cancels: Mutex<HashMap<Uuid, Arc<CancelFlag>>>,
    /// The step limit and the shell's default timeout in seconds. Both can be
    /// changed while the agent runs; the next turn uses them.
    max_steps: AtomicU32,
    command_timeout: AtomicU64,
}

#[derive(Default)]
struct CancelFlag {
    set: std::sync::atomic::AtomicBool,
    notify: tokio::sync::Notify,
}

impl CancelFlag {
    fn is_set(&self) -> bool {
        self.set.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn cancel(&self) {
        self.set.store(true, std::sync::atomic::Ordering::SeqCst);
        self.notify.notify_waiters();
    }
    fn reset(&self) {
        self.set.store(false, std::sync::atomic::Ordering::SeqCst);
    }
    /// Resolves once `cancel` has been called, even if that happened first.
    async fn cancelled(&self) {
        let notified = self.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if !self.is_set() {
            notified.await;
        }
    }
}

impl Agent {
    pub fn new(
        providers: Arc<ProviderRegistry>,
        store: Arc<dyn ConversationStore>,
        tools: Arc<ToolRegistry>,
        config: AgentConfig,
        ctx: ToolCtx,
        approver: Arc<dyn Approver>,
        default_route: (String, String),
    ) -> Self {
        let cache = Arc::new(ResponseCache::new(
            config.cache_entries,
            Duration::from_secs(config.cache_ttl_secs),
        ));
        Self {
            max_steps: AtomicU32::new(config.max_steps),
            command_timeout: AtomicU64::new(ctx.command_timeout.as_secs()),
            providers,
            store,
            tools,
            config,
            ctx,
            approver,
            cache,
            default_route,
            hooks: Vec::new(),
            locks: Mutex::new(HashMap::new()),
            cancels: Mutex::new(HashMap::new()),
        }
    }

    /// Change the step limit and the shell's default timeout.
    pub fn set_limits(&self, max_steps: u32, command_timeout_secs: u64) {
        self.max_steps.store(max_steps, Ordering::Relaxed);
        self.command_timeout
            .store(command_timeout_secs, Ordering::Relaxed);
    }

    /// Ask the running turn for this session to stop. Cooperative: checked
    /// between provider deltas, tool calls and steps, not inside a running tool.
    pub fn cancel_session(&self, session_id: Uuid) -> bool {
        let flag = {
            let mut map = match self.cancels.lock() {
                Ok(m) => m,
                Err(e) => e.into_inner(),
            };
            map.entry(session_id).or_default().clone()
        };
        flag.cancel();
        true
    }

    /// Install plugin hooks. They see every tool call, not just the tools of
    /// the plugin that registered them.
    pub fn with_hooks(mut self, hooks: Vec<Arc<dyn ToolHook>>) -> Self {
        self.hooks = hooks;
        self
    }

    fn turn_ctx(&self, session: &Session) -> ToolCtx {
        let mut ctx = self.ctx.clone();
        ctx.command_timeout = Duration::from_secs(self.command_timeout.load(Ordering::Relaxed));
        if !session.directory.trim().is_empty() {
            let dir = crate::config::expand_tilde(session.directory.trim());
            if dir.is_dir() {
                ctx.workspace = dir;
            }
        }
        ctx
    }

    /// Persist a per-session working directory. Empty clears it.
    pub async fn set_session_directory(&self, session_id: Uuid, directory: &str) -> Result<()> {
        self.store
            .set_session_directory(session_id, directory)
            .await
    }

    /// (Re)build one provider from the on-disk config first (custom endpoints
    /// live there, not in the built-in catalog), then the catalog. A freshly
    /// stored credential (`/connect`) becomes usable on the next turn.
    pub fn reload_provider(&self, id: &str) -> Result<()> {
        let cfg = crate::config::Paths::discover()
            .ok()
            .and_then(|paths| Config::load(&paths).ok())
            .unwrap_or_else(|| self.providers.config());
        self.providers.install_from_config(&cfg, id)
    }

    /// Force-compact now (used by `/compact`), regardless of threshold.
    pub async fn compact_now(&self, session_id: Uuid) -> Result<String> {
        let session = self
            .store
            .get_session(session_id)
            .await?
            .ok_or_else(|| HadalError::SessionNotFound(session_id.to_string()))?;
        let provider = self.providers.get(&session.provider).ok_or_else(|| {
            HadalError::Config(format!("provider '{}' is not configured", session.provider))
        })?;
        let history = self.store.list_messages(session_id).await?;
        if history.len() < 4 {
            return Ok("nothing to compact yet".to_string());
        }
        let split = split_for_compaction(&history, 6);
        if split.transcript.is_empty() {
            return Ok("nothing to compact yet".to_string());
        }
        let transcript = &split.transcript;
        let prompt = ChatMessage::user(format!(
            "Summarize this conversation for another agent that will continue it. Keep decisions, facts, file paths, commands, unresolved tasks and user preferences. Be compact.\n\n{transcript}"
        ));
        let req = ChatRequest {
            model: session.model.clone(),
            messages: vec![prompt],
            tools: vec![],
            temperature: Some(0.1),
            max_tokens: Some(4096),
            cache_hint: false,
            reasoning_effort: None,
            local_agent: None,
        };
        let (tx, mut rx) = mpsc::channel(64);
        let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
        let outcome = provider.stream_chat(req, tx).await?;
        let _ = drain.await;
        let summary = outcome.content;
        if summary.trim().is_empty() {
            return Ok("compaction produced an empty summary; history kept".to_string());
        }
        let mut kept = Vec::new();
        kept.extend(split.prompt);
        kept.extend(split.keep);
        self.store.compact(session_id, &summary, &kept).await?;
        Ok(format!(
            "compacted {} messages into a summary ({} chars kept)",
            split.summarised,
            summary.len()
        ))
    }

    pub async fn create_session(&self, title: &str) -> Result<crate::store::Session> {
        let mut session = self
            .store
            .create_session(title, &self.default_route.0, &self.default_route.1)
            .await?;
        if self.config.effort != crate::model::Effort::Auto {
            self.store
                .set_session_effort(session.id, self.config.effort)
                .await?;
            session.effort = self.config.effort;
        }
        self.fire_session_start(session.id).await;
        Ok(session)
    }

    /// Create a session with an explicit route and bot-specific instructions.
    pub async fn create_session_for(
        &self,
        title: &str,
        provider: &str,
        model: &str,
        system_extra: &str,
        allowed_tools: &[String],
    ) -> Result<crate::store::Session> {
        let mut session = self.store.create_session(title, provider, model).await?;
        if self.config.effort != crate::model::Effort::Auto {
            self.store
                .set_session_effort(session.id, self.config.effort)
                .await?;
            session.effort = self.config.effort;
        }
        if !system_extra.trim().is_empty() {
            self.store
                .set_session_system(session.id, system_extra)
                .await?;
        }
        if !allowed_tools.is_empty() {
            self.store
                .set_allowed_tools(session.id, allowed_tools)
                .await?;
            session.allowed_tools = allowed_tools.to_vec();
        }
        self.fire_session_start(session.id).await;
        Ok(session)
    }

    async fn fire_session_start(&self, session_id: Uuid) {
        for hook in &self.hooks {
            hook.on_session_start(session_id).await;
        }
    }

    /// Delete a session after telling plugins it is ending. Lifecycle hooks are
    /// best-effort; the row is removed even if a plugin is unavailable.
    pub async fn delete_session(&self, session_id: Uuid) -> Result<()> {
        for hook in &self.hooks {
            hook.on_session_end(session_id).await;
        }
        self.store.delete_session(session_id).await
    }

    /// Run one user turn to completion, streaming events to `events`.
    pub async fn run_turn(
        &self,
        session_id: Uuid,
        text: String,
        events: broadcast::Sender<AgentEvent>,
    ) -> Result<Uuid> {
        self.run_turn_inner(
            session_id,
            text,
            Vec::new(),
            events,
            self.approver.clone(),
            true,
        )
        .await
    }

    /// Run a turn without consulting the exact-match response cache. Used by
    /// regenerate so the same prompt can produce a new provider response.
    pub async fn run_turn_fresh(
        &self,
        session_id: Uuid,
        text: String,
        events: broadcast::Sender<AgentEvent>,
    ) -> Result<Uuid> {
        self.run_turn_inner(
            session_id,
            text,
            Vec::new(),
            events,
            self.approver.clone(),
            false,
        )
        .await
    }

    /// Run a user turn that carries image attachments. The vision capability is
    /// checked before any provider request; a model without it refuses loudly
    /// instead of silently dropping the images.
    pub async fn run_turn_attached(
        &self,
        session_id: Uuid,
        text: String,
        attachments: Vec<crate::model::Attachment>,
        events: broadcast::Sender<AgentEvent>,
    ) -> Result<Uuid> {
        self.run_turn_inner(
            session_id,
            text,
            attachments,
            events,
            self.approver.clone(),
            true,
        )
        .await
    }

    /// Run a turn with an explicit approval policy. Used by trusted protocol
    /// adapters (AG-UI) whose own client cannot answer Hadal approval cards.
    pub async fn run_turn_with_approver(
        &self,
        session_id: Uuid,
        text: String,
        events: broadcast::Sender<AgentEvent>,
        approver: Arc<dyn Approver>,
    ) -> Result<Uuid> {
        self.run_turn_inner(session_id, text, Vec::new(), events, approver, true)
            .await
    }

    async fn run_turn_inner(
        &self,
        session_id: Uuid,
        text: String,
        attachments: Vec<crate::model::Attachment>,
        events: broadcast::Sender<AgentEvent>,
        approver: Arc<dyn Approver>,
        use_cache: bool,
    ) -> Result<Uuid> {
        let lock = {
            let mut map = self
                .locks
                .lock()
                .map_err(|_| HadalError::Other("agent lock poisoned".into()))?;
            map.entry(session_id)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        let _guard = lock.lock().await;
        let cancel = {
            let mut map = match self.cancels.lock() {
                Ok(m) => m,
                Err(e) => e.into_inner(),
            };
            map.entry(session_id).or_default().clone()
        };
        cancel.reset();

        let started = Instant::now();
        let turn_id = Uuid::new_v4();
        let mut session = self
            .store
            .get_session(session_id)
            .await?
            .ok_or_else(|| HadalError::SessionNotFound(session_id.to_string()))?;
        let mut provider = match self.providers.get(&session.provider) {
            Some(p) => p,
            None => {
                // Emit an error event as well as returning: callers such as the
                // one-shot CLI wait on the event bus, so a silent early return
                // would leave them hanging.
                let message = format!("provider '{}' is not configured", session.provider);
                let _ = events.send(AgentEvent::Error {
                    turn_id,
                    message: message.clone(),
                });
                return Err(HadalError::Config(message));
            }
        };
        let mut model_meta = self.providers.model_meta(&session.provider, &session.model);
        if attachments.len() > crate::attachment::MAX_IMAGES_PER_MESSAGE {
            return Err(HadalError::Config(format!(
                "{} images per message max",
                crate::attachment::MAX_IMAGES_PER_MESSAGE
            )));
        }
        if !attachments.is_empty() && model_meta.supports_vision != Some(true) {
            return Err(HadalError::Config(format!(
                "model {}/{} cannot receive images. Turn Vision on in /models → Model editor, or switch to a vision model",
                session.provider, session.model
            )));
        }
        let turn_ctx = self.turn_ctx(&session);

        let _ = events.send(AgentEvent::TurnStarted {
            turn_id,
            session_id,
        });
        // A backend with its own tools is approved once, for the whole turn.
        let local_agent = if provider.runs_own_tools() {
            let allow_edits = self
                .allow_own_tools(session_id, turn_id, &turn_ctx, &events, &cancel, &approver)
                .await?;
            Some(LocalAgent {
                workspace: turn_ctx.workspace.clone(),
                allow_edits,
            })
        } else {
            None
        };

        let mut history = repair_tool_history(self.store.list_messages(session_id).await?);
        let mut attempts = route_attempts(
            &session.provider,
            &session.model,
            &self.config.fallback_models,
        );
        let delegation = self.providers.delegation();
        // Offered on top of the registry; a plugin tool of the same name wins.
        let mut built_in = delegate::specs(&delegation, &session.allowed_tools);
        built_in.retain(|t| self.tools.get(&t.name).is_none());
        let offered = |name: &str| built_in.iter().any(|t| t.name == name);
        let first_turn = !history.iter().any(|m| m.role == Role::User);

        if first_turn {
            let title = derive_title(&text);
            if session.title.trim().is_empty() || session.title == "New chat" {
                self.store.update_title(session_id, &title).await?;
                session.title = title.clone();
                let _ = events.send(AgentEvent::Title { session_id, title });
            }
            let mem = if self.config.memory_enabled {
                memory_context(self.ctx.memory.clone(), &text).await
            } else {
                String::new()
            };
            let skills = if self.config.skills_enabled {
                self.ctx
                    .skills
                    .as_ref()
                    .map(|s| s.index())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let system = ChatMessage::system(self.system_prompt(
                &turn_ctx,
                &mem,
                &skills,
                &session.system_extra,
            ));
            self.store.append_message(session_id, &system).await?;
            history.push(system);
        }

        let mut user_msg = ChatMessage::user(&text);
        user_msg.attachments = attachments;
        let request_id = user_msg.id;
        self.store.append_message(session_id, &user_msg).await?;
        history.push(user_msg);

        // Tokens of the first `n` messages, as the provider last counted them.
        let mut counted: Option<(u64, usize)> = None;
        // Shortest history to compact, raised after a failure.
        let mut compact_from = 0;

        let mut total_usage = Usage::default();
        let max_steps = self.max_steps.load(Ordering::Relaxed);
        let mut steps = 0u32;
        let mut final_message_id = Uuid::new_v4();
        #[allow(unused_assignments)]
        let mut finish_reason: Option<String> = None;

        loop {
            if cancel.is_set() {
                let _ = events.send(AgentEvent::Error {
                    turn_id,
                    message: "turn cancelled".into(),
                });
                return Err(HadalError::Other("turn cancelled".into()));
            }
            if steps >= max_steps {
                finish_reason = Some("max_steps".into());
                break;
            }
            steps += 1;

            // Before every step: tool results can fill the context within one
            // reply.
            let used = match counted {
                Some((tokens, n)) => tokens + estimate_tokens(&history[n..]),
                None => 0,
            }
            .max(estimate_tokens(&history));
            if history.len() >= compact_from
                && self.needs_compaction(&provider, &session.model, &history, used)
            {
                let compacted = tokio::select! {
                    done = self.compress(
                        &provider, &session.model, session_id, &history, request_id,
                    ) => done?,
                    _ = cancel.cancelled() => {
                        let message = "turn cancelled".to_string();
                        let _ = events.send(AgentEvent::Error {
                            turn_id,
                            message: message.clone(),
                        });
                        return Err(HadalError::Other(message));
                    }
                };
                match compacted {
                    Compaction::NotYet => {}
                    Compaction::Failed => compact_from = history.len() + COMPACT_KEEP,
                    Compaction::Done(shorter) => {
                        history = shorter;
                        counted = None;
                    }
                }
            }

            let mut tool_specs = if session.allowed_tools.is_empty() {
                self.tools.specs()
            } else {
                self.tools
                    .specs()
                    .into_iter()
                    .filter(|t| session.allowed_tools.iter().any(|a| a == &t.name))
                    .collect()
            };
            tool_specs.extend(built_in.iter().cloned());
            let req = ChatRequest {
                model: session.model.clone(),
                messages: history.clone(),
                tools: tool_specs,
                temperature: self.config.temperature,
                max_tokens: model_meta
                    .max_output_tokens
                    .or(self.config.max_output_tokens),
                cache_hint: true,
                reasoning_effort: if model_meta.supports_effort == Some(true) {
                    Some(session.effort)
                } else {
                    None
                },
                local_agent: local_agent.clone(),
            };
            // Replaying a cached reply would skip the work it did.
            let use_cache = use_cache && local_agent.is_none();

            let cache_key = ResponseCache::key(&session.provider, &req);
            let called = Instant::now();
            let mut outcome = if let Some(mut hit) = if use_cache {
                self.cache.get(&cache_key)
            } else {
                None
            } {
                if !hit.content.is_empty() {
                    let _ = events.send(AgentEvent::Delta {
                        turn_id,
                        text: hit.content.clone(),
                    });
                }
                // Nothing was sent to the provider, so nothing was used.
                hit.usage = Usage::default();
                hit
            } else {
                let (outcome, used_fallback) = self
                    .stream_with_fallback(&req, &attempts, &events, &cancel, turn_id)
                    .await
                    .map_err(|e| {
                        let _ = events.send(AgentEvent::Error {
                            turn_id,
                            message: e.to_string(),
                        });
                        e
                    })?;
                // Replaying a cached tool call would repeat its side effects.
                if use_cache && !used_fallback && outcome.tool_calls.is_empty() {
                    self.cache.put(cache_key, outcome.clone());
                }
                outcome
            };

            total_usage.merge(&outcome.usage);
            let _ = events.send(AgentEvent::Usage {
                turn_id,
                usage: outcome.usage.clone(),
                duration_ms: called.elapsed().as_millis() as u64,
            });

            let renamed = assign_call_ids(&mut outcome.tool_calls, &history);
            let mut assistant = ChatMessage::assistant(outcome.content.clone());
            assistant.tool_calls = outcome.tool_calls.clone();
            assistant.reasoning =
                Some(outcome.reasoning.clone()).filter(|reasoning| !reasoning.is_empty());
            // A replay names the original ids, so it is useless once one changed.
            assistant.replay = outcome.replay.take().filter(|_| !renamed);
            // Providers reject a history that replays malformed arguments.
            for call in &mut assistant.tool_calls {
                if call.parsed_args().is_err() {
                    call.arguments = "{}".into();
                }
            }
            final_message_id = assistant.id;
            self.store.append_message(session_id, &assistant).await?;
            history.push(assistant);
            if outcome.usage.input_tokens > 0 {
                let tokens = outcome.usage.input_tokens + outcome.usage.output_tokens;
                counted = Some((tokens, history.len()));
            }

            if outcome.tool_calls.is_empty() {
                finish_reason = Some(if outcome.finish_reason.is_empty() {
                    "stop".into()
                } else {
                    outcome.finish_reason.clone()
                });
                break;
            }

            let truncated = matches!(outcome.finish_reason.as_str(), "length" | "max_tokens");
            let scope = delegate::Scope {
                session_id,
                turn_id,
                ctx: &turn_ctx,
                events: &events,
                approver: &approver,
                cancel: &cancel,
            };
            let calls = &outcome.tool_calls;
            let mut index = 0;
            while index < calls.len() {
                let call = &calls[index];
                index += 1;
                // Every call still needs a result after a stop.
                if cancel.is_set() {
                    let out = ToolOutput::err(CANCELLED);
                    self.finish_tool(session_id, call, out, 0, &events, turn_id, &mut history)
                        .await?;
                    continue;
                }
                let announce = |call: &ToolCall, arguments: serde_json::Value| {
                    let _ = events.send(AgentEvent::ToolCall {
                        turn_id,
                        call_id: call.id.clone(),
                        name: call.name.clone(),
                        arguments,
                    });
                };
                if call.name == delegate::DELEGATE && offered(delegate::DELEGATE) {
                    // Consecutive delegations run side by side.
                    let end = calls[index..]
                        .iter()
                        .position(|c| c.name != delegate::DELEGATE)
                        .map_or(calls.len(), |n| index + n);
                    let batch = &calls[index - 1..end];
                    index = end;
                    for c in batch {
                        announce(c, c.parsed_args().unwrap_or_default());
                    }
                    let results = self
                        .delegate_all(
                            batch,
                            &delegation,
                            (&session.provider, &session.model),
                            &session.allowed_tools,
                            &scope,
                        )
                        .await;
                    for (c, (out, usage, ms)) in batch.iter().zip(results) {
                        total_usage.merge(&usage);
                        self.audit_tool(session_id, turn_id, c, "allowed", &out, ms)
                            .await;
                        self.finish_tool(session_id, c, out, ms, &events, turn_id, &mut history)
                            .await?;
                    }
                    continue;
                }
                let args = match call.parsed_args() {
                    Ok(v) => v,
                    Err(e) => {
                        let hint = if truncated {
                            "\nThe reply hit the output token limit, which cut the arguments off. Send a smaller call."
                        } else {
                            ""
                        };
                        let out = ToolOutput::err(format!("{e}{hint}"));
                        self.audit_tool(session_id, turn_id, call, "invalid", &out, 0)
                            .await;
                        self.finish_tool(session_id, call, out, 0, &events, turn_id, &mut history)
                            .await?;
                        continue;
                    }
                };
                announce(call, args.clone());

                if call.name == delegate::SWITCH_MODEL && offered(delegate::SWITCH_MODEL) {
                    // For the rest of this reply; the session keeps its model.
                    let out = match delegate::route(&delegation, &args) {
                        Ok(Some((name, route))) => match self.providers.get(&route.provider) {
                            Some(next) if !next.runs_own_tools() => {
                                provider = next;
                                session.provider = route.provider.clone();
                                session.model = route.model.clone();
                                model_meta =
                                    self.providers.model_meta(&session.provider, &session.model);
                                attempts = route_attempts(
                                    &session.provider,
                                    &session.model,
                                    &self.config.fallback_models,
                                );
                                ToolOutput::ok(format!(
                                    "now on {name} ({}/{})",
                                    session.provider, session.model
                                ))
                            }
                            Some(_) => ToolOutput::err(format!(
                                "route '{name}' works with its own tools; use delegate for it"
                            )),
                            None => ToolOutput::err(format!(
                                "provider '{}' is not connected",
                                route.provider
                            )),
                        },
                        Ok(None) => ToolOutput::err("switch_model needs a route"),
                        Err(e) => ToolOutput::err(e),
                    };
                    self.audit_tool(session_id, turn_id, call, "allowed", &out, 0)
                        .await;
                    self.finish_tool(session_id, call, out, 0, &events, turn_id, &mut history)
                        .await?;
                    continue;
                }

                let tool_allowed = session.allowed_tools.is_empty()
                    || session.allowed_tools.iter().any(|a| a == &call.name);
                let Some(tool) = self.tools.get(&call.name).filter(|_| tool_allowed) else {
                    let out = ToolOutput::err(format!("unknown tool '{}'", call.name));
                    self.audit_tool(session_id, turn_id, call, "unknown", &out, 0)
                        .await;
                    self.finish_tool(session_id, call, out, 0, &events, turn_id, &mut history)
                        .await?;
                    continue;
                };

                let (out, ms) = self.run_call(&tool, call, args, &scope).await?;
                self.finish_tool(session_id, call, out, ms, &events, turn_id, &mut history)
                    .await?;
            }
        }

        if let Err(e) = self.store.add_usage(session_id, &total_usage).await {
            tracing::warn!("record usage: {e}");
        }
        let _ = events.send(AgentEvent::TurnFinished {
            turn_id,
            message_id: final_message_id,
            finish_reason: finish_reason.unwrap_or_else(|| "stop".into()),
            usage: total_usage,
            duration_ms: started.elapsed().as_millis() as u64,
            steps,
        });
        self.maybe_learn(&provider, &session.model, session_id, &history);
        Ok(final_message_id)
    }

    /// Plugin hooks, approval, the tool itself and the audit trail for one
    /// call, shared by the chat and its subagents. Returns the output and how
    /// long the tool ran.
    async fn run_call(
        &self,
        tool: &Arc<dyn Tool>,
        call: &ToolCall,
        mut args: serde_json::Value,
        scope: &delegate::Scope<'_>,
    ) -> Result<(ToolOutput, u64)> {
        let delegate::Scope {
            session_id,
            turn_id,
            ctx,
            events,
            approver,
            cancel,
        } = *scope;
        for hook in &self.hooks {
            let hc = HookCall {
                tool_name: call.name.clone(),
                arguments: args.clone(),
                session_id,
                turn_id,
                call_id: call.id.clone(),
            };
            let blocked = match hook.pre_tool_call(&hc).await {
                Ok(HookDecision::Allow) => continue,
                Ok(HookDecision::Rewrite(next)) => {
                    args = next;
                    continue;
                }
                Ok(HookDecision::Block(reason)) => format!("blocked by plugin hook: {reason}"),
                Err(e) => format!("plugin hook failed: {e}"),
            };
            let out = ToolOutput::err(blocked);
            self.audit_tool(session_id, turn_id, call, "blocked", &out, 0)
                .await;
            return Ok((out, 0));
        }

        let gated = tool.needs_approval(ctx, &args);
        if gated && self.config.approval_mode == ApprovalMode::Deny {
            let out = ToolOutput::err("refused: this session is read-only");
            self.audit_tool(session_id, turn_id, call, "denied", &out, 0)
                .await;
            return Ok((out, 0));
        }
        if gated && self.config.approval_mode == ApprovalMode::Ask {
            let approval_id = Uuid::new_v4().to_string();
            let reason = format!(
                "tool '{}' can change state or read beyond the workspace",
                call.name
            );
            let _ = events.send(AgentEvent::ApprovalRequest {
                turn_id,
                approval_id: approval_id.clone(),
                call_id: call.id.clone(),
                name: call.name.clone(),
                arguments: args.clone(),
                reason: reason.clone(),
            });
            let request = ApprovalRequest {
                session_id,
                turn_id,
                approval_id,
                call_id: call.id.clone(),
                name: call.name.clone(),
                arguments: args.clone(),
                reason,
            };
            let decision = tokio::select! {
                decision = approver.approve(request) => decision?,
                _ = cancel.cancelled() => ApprovalDecision::Deny,
            };
            if decision == ApprovalDecision::Deny {
                let out = ToolOutput::err(if cancel.is_set() {
                    CANCELLED
                } else {
                    "user denied this tool call"
                });
                self.audit_tool(session_id, turn_id, call, "denied", &out, 0)
                    .await;
                return Ok((out, 0));
            }
        }

        let t0 = Instant::now();
        let run = AssertUnwindSafe(tool.execute(ctx, args.clone())).catch_unwind();
        // Stopping drops the tool's future, which ends its work.
        let mut out = tokio::select! {
            result = run => match result {
                Ok(Ok(out)) => out,
                Ok(Err(e)) => ToolOutput::err(e.to_string()),
                Err(_) => ToolOutput::err(format!("tool '{}' crashed", call.name)),
            },
            _ = cancel.cancelled() => ToolOutput::err(CANCELLED),
        };
        let ms = t0.elapsed().as_millis() as u64;
        self.audit_tool(session_id, turn_id, call, "allowed", &out, ms)
            .await;
        let hc = HookCall {
            tool_name: call.name.clone(),
            arguments: args,
            session_id,
            turn_id,
            call_id: call.id.clone(),
        };
        for hook in &self.hooks {
            if let Some(content) = hook.post_tool_call(&hc, &out).await {
                out.content = content;
            }
        }
        Ok((out, ms))
    }

    /// May a backend with its own tools edit the workspace during this turn?
    /// Without that it runs in its plan mode, which only reads.
    async fn allow_own_tools(
        &self,
        session_id: Uuid,
        turn_id: Uuid,
        ctx: &ToolCtx,
        events: &broadcast::Sender<AgentEvent>,
        cancel: &Arc<CancelFlag>,
        approver: &Arc<dyn Approver>,
    ) -> Result<bool> {
        match self.config.approval_mode {
            ApprovalMode::Deny => Ok(false),
            ApprovalMode::Auto => Ok(true),
            ApprovalMode::Ask => {
                let approval_id = Uuid::new_v4().to_string();
                let call_id = format!("claude-code-{turn_id}");
                let name = "claude_code".to_string();
                let arguments = serde_json::json!({"edit_files_in": ctx.workspace});
                let reason =
                    "let Claude Code edit files for this turn (deny: it only plans)".to_string();
                let _ = events.send(AgentEvent::ApprovalRequest {
                    turn_id,
                    approval_id: approval_id.clone(),
                    call_id: call_id.clone(),
                    name: name.clone(),
                    arguments: arguments.clone(),
                    reason: reason.clone(),
                });
                let request = ApprovalRequest {
                    session_id,
                    turn_id,
                    approval_id,
                    call_id,
                    name,
                    arguments,
                    reason,
                };
                let decision = tokio::select! {
                    decision = approver.approve(request) => decision?,
                    _ = cancel.cancelled() => ApprovalDecision::Deny,
                };
                Ok(decision != ApprovalDecision::Deny)
            }
        }
    }

    /// Distill durable facts in the background. This never blocks the turn and a
    /// failed extraction is only logged; the memory write happens in its own task.
    fn maybe_learn(
        &self,
        provider: &Arc<dyn crate::provider::Provider>,
        model: &str,
        session_id: Uuid,
        history: &[ChatMessage],
    ) {
        if !self.config.autolearn {
            return;
        }
        let every = self.config.learn_every_turns;
        if every == 0 {
            return;
        }
        let turns = history.iter().filter(|m| m.role == Role::User).count() as u32;
        if turns == 0 || turns % every != 0 {
            return;
        }
        let Some(memory) = self.ctx.memory.clone() else {
            return;
        };
        let recent: Vec<&ChatMessage> = history
            .iter()
            .filter(|m| m.role != Role::System)
            .rev()
            .take(12)
            .collect();
        let mut transcript = String::new();
        for m in recent.into_iter().rev() {
            if m.content.trim().is_empty() {
                continue;
            }
            transcript.push_str(&format!("{}: {}\n", m.role.as_str(), m.content.trim()));
        }
        if transcript.len() < 80 {
            return;
        }
        let provider = provider.clone();
        let model = model.to_string();
        tokio::spawn(async move {
            if let Err(e) = extract_facts(provider, model, transcript, memory, session_id).await {
                tracing::warn!("autolearn failed: {e}");
            }
        });
    }

    async fn audit_tool(
        &self,
        session_id: Uuid,
        turn_id: Uuid,
        call: &ToolCall,
        decision: &str,
        out: &ToolOutput,
        duration_ms: u64,
    ) {
        let entry = ToolAudit {
            id: Uuid::new_v4().to_string(),
            session_id,
            turn_id,
            call_id: call.id.clone(),
            tool: call.name.clone(),
            decision: decision.to_string(),
            ok: !out.is_error,
            duration_ms,
            arguments: redact_arguments(
                &serde_json::from_str(&call.arguments).unwrap_or(serde_json::Value::Null),
            ),
            created_at: chrono::Utc::now(),
        };
        if let Err(e) = self.store.record_tool_audit(&entry).await {
            tracing::warn!("record tool audit: {e}");
        }
    }

    /// Try the session route first, then configured fallbacks. A fallback is
    /// only attempted if the previous provider failed before emitting any text
    /// or reasoning; otherwise the partial stream is kept and the error returned.
    async fn stream_with_fallback(
        &self,
        template: &ChatRequest,
        attempts: &[(String, String)],
        events: &broadcast::Sender<AgentEvent>,
        cancel: &Arc<CancelFlag>,
        turn_id: Uuid,
    ) -> Result<(ChatOutcome, bool)> {
        let mut last: Option<HadalError> = None;
        for (index, (provider_id, model)) in attempts.iter().enumerate() {
            let Some(provider) = self.providers.get(provider_id) else {
                continue;
            };
            let mut req = template.clone();
            req.model = model.clone();
            let (ptx, mut prx) = mpsc::channel::<ProviderEvent>(512);
            let saw_output = Arc::new(AtomicBool::new(false));
            let forward_flag = saw_output.clone();
            let forward_events = events.clone();
            let forward = tokio::spawn(async move {
                while let Some(e) = prx.recv().await {
                    match e {
                        ProviderEvent::TextDelta(text) => {
                            forward_flag.store(true, Ordering::Relaxed);
                            let _ = forward_events.send(AgentEvent::Delta { turn_id, text });
                        }
                        ProviderEvent::ReasoningDelta(text) => {
                            forward_flag.store(true, Ordering::Relaxed);
                            let _ = forward_events.send(AgentEvent::Reasoning { turn_id, text });
                        }
                    }
                }
            });
            let result = tokio::select! {
                result = provider.stream_chat(req, ptx) => result,
                _ = cancel.cancelled() => {
                    let _ = forward.await;
                    return Err(HadalError::Other("turn cancelled".into()));
                }
            };
            let _ = forward.await;
            match result {
                Ok(outcome) => return Ok((outcome, index > 0)),
                Err(e) => {
                    if saw_output.load(Ordering::Relaxed) {
                        return Err(e);
                    }
                    tracing::warn!(
                        provider = %provider_id,
                        model = %model,
                        "provider failed before any output: {e}"
                    );
                    last = Some(e);
                }
            }
        }
        Err(last.unwrap_or_else(|| HadalError::Provider {
            provider: attempts
                .first()
                .map(|(p, _)| p.clone())
                .unwrap_or_else(|| "unknown".into()),
            message: "no provider attempt succeeded".into(),
        }))
    }

    async fn finish_tool(
        &self,
        session_id: Uuid,
        call: &crate::model::ToolCall,
        out: ToolOutput,
        ms: u64,
        events: &broadcast::Sender<AgentEvent>,
        turn_id: Uuid,
        history: &mut Vec<ChatMessage>,
    ) -> Result<()> {
        let out = out.capped(MAX_TOOL_RESULT_BYTES);
        let msg = ChatMessage::tool(&call.id, &call.name, out.content.clone());
        self.store.append_message(session_id, &msg).await?;
        history.push(msg);
        let _ = events.send(AgentEvent::ToolResult {
            turn_id,
            call_id: call.id.clone(),
            name: call.name.clone(),
            output: out.content,
            is_error: out.is_error,
            duration_ms: ms,
        });
        Ok(())
    }

    fn system_prompt(&self, ctx: &ToolCtx, memory: &str, skills: &str, extra: &str) -> String {
        format!(
            "You are Hadal, a local-first autonomous agent running on the operator's machine or server.\n\
You act through tools. Never claim a tool succeeded unless its result says so; never invent file contents, command output or API responses.\n\
Work until the task is actually done, then report what changed, what you verified, and what is left.\n\
Prefer reading before writing. Ask before irreversible or destructive actions. Keep responses direct; no filler.\n\
\nWorkspace: {}\nSystem: {}\nDate: {}\n\nTool guidance:\n\
- read_file / list_dir / search_files before editing. search_files is faster than grep or find in the shell, and needs no approval.\n\
- shell runs sh -c in the workspace; long output is truncated.\n\
- memory_write only for durable facts, preferences and lessons.\n\
- skill_view loads a procedure; follow it when it matches.
{}{}{}{}{}",
            ctx.workspace.display(),
            std::env::consts::OS,
            chrono::Utc::now().format("%Y-%m-%d %H:%M UTC"),
            self.config.system_extra,
            crate::instructions::prompt(&ctx.workspace),
            memory,
            skills,
            if extra.trim().is_empty() {
                String::new()
            } else {
                format!("\n\nBot profile:\n{extra}")
            }
        )
    }

    fn window(&self, provider: &Arc<dyn crate::provider::Provider>, model: &str) -> u64 {
        let meta = self.providers.model_meta(provider.id(), model);
        meta.context_window.unwrap_or(self.config.context_window)
    }

    /// Whether a prompt of `used` tokens crosses the configured fraction of
    /// the context window.
    fn needs_compaction(
        &self,
        provider: &Arc<dyn crate::provider::Provider>,
        model: &str,
        history: &[ChatMessage],
        used: u64,
    ) -> bool {
        let threshold = (self.window(provider, model) as f32 * self.config.compress_at) as u64;
        if used < threshold {
            return false;
        }
        let system_tokens = history
            .iter()
            .find(|m| m.role == Role::System)
            .map(|m| estimate_tokens(std::slice::from_ref(m)))
            .unwrap_or(0);
        if threshold <= system_tokens {
            // Compaction cannot get below the fixed system prompt. Summarizing
            // again would overwrite the summary on every turn without freeing
            // space, so leave the history alone and let the provider report the
            // context overflow.
            tracing::warn!(
                threshold,
                system_tokens,
                "compression threshold is below the system prompt; skipping"
            );
            return false;
        }
        true
    }

    /// Replace all but the latest messages with a summary. This is the one
    /// place the prefix is allowed to change. The message being answered,
    /// `request_id`, is kept word for word however long ago it was sent.
    async fn compress(
        &self,
        provider: &Arc<dyn crate::provider::Provider>,
        model: &str,
        session_id: Uuid,
        history: &[ChatMessage],
        request_id: Uuid,
    ) -> Result<Compaction> {
        let CompactionSplit {
            prompt: system,
            transcript,
            summarised,
            mut keep,
        } = split_for_compaction(history, COMPACT_KEEP);
        if !keep.iter().any(|m| m.id == request_id) {
            keep.splice(0..0, history.iter().find(|m| m.id == request_id).cloned());
        }
        // What goes away. An earlier summary only makes room for the next one.
        let kept: HashSet<Uuid> = keep.iter().map(|m| m.id).collect();
        let freed: u64 = history
            .iter()
            .filter(|m| m.role != Role::System && !kept.contains(&m.id))
            .map(|m| estimate_tokens(std::slice::from_ref(m)))
            .sum();
        if freed < self.window(provider, model) / 20 {
            return Ok(Compaction::NotYet);
        }
        tracing::info!(summarised, freed, "compressing session history");
        let prompt = ChatMessage::user(format!(
            "Summarize this conversation for another agent that will continue it. Keep decisions, facts, file paths, commands, unresolved tasks and user preferences. Be compact.\n\n{transcript}"
        ));
        let req = ChatRequest {
            model: model.to_string(),
            messages: vec![prompt],
            tools: vec![],
            temperature: Some(0.1),
            max_tokens: Some(4096),
            cache_hint: false,
            reasoning_effort: None,
            local_agent: None,
        };
        let (tx, mut rx) = mpsc::channel(64);
        let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
        let summary = match provider.stream_chat(req, tx).await {
            Ok(o) => o.content,
            Err(e) => {
                tracing::warn!("compression failed: {e}");
                let _ = drain.await;
                return Ok(Compaction::Failed);
            }
        };
        let _ = drain.await;
        if summary.trim().is_empty() {
            return Ok(Compaction::Failed);
        }
        self.store.set_summary(session_id, &summary).await?;
        let mut kept = Vec::new();
        if let Some(s) = system.clone() {
            kept.push(s);
        }
        kept.extend(keep.iter().cloned());
        self.store.compact(session_id, &summary, &kept).await?;
        let mut rebuilt = Vec::new();
        if let Some(s) = system {
            rebuilt.push(s);
        }
        rebuilt.push(ChatMessage::system(format!(
            "Summary of the earlier conversation (compacted to keep the prompt cache efficient):\n{summary}"
        )));
        rebuilt.extend(keep);
        Ok(Compaction::Done(rebuilt))
    }
}

/// Providers reject a history where a tool call and its result are not paired,
/// or where two calls share an id. A crash, a quit or an old session can leave
/// either behind, which would break every later request of that session.
fn repair_tool_history(history: Vec<ChatMessage>) -> Vec<ChatMessage> {
    fn close(open: &mut Vec<(String, ToolCall)>, out: &mut Vec<ChatMessage>) {
        for (_, call) in open.drain(..) {
            out.push(ChatMessage::tool(call.id, call.name, INTERRUPTED));
        }
    }
    let mut out = Vec::with_capacity(history.len());
    // Calls still waiting for a result, keyed by the id the result will carry.
    let mut open: Vec<(String, ToolCall)> = Vec::new();
    let mut seen = HashSet::new();
    for mut m in history {
        if m.role == Role::Tool {
            let found = open
                .iter()
                .position(|(id, _)| Some(id.as_str()) == m.tool_call_id.as_deref());
            // A result with no call is dropped.
            if let Some(i) = found {
                m.tool_call_id = Some(open.remove(i).1.id);
                out.push(m);
            }
            continue;
        }
        close(&mut open, &mut out);
        for call in &mut m.tool_calls {
            let original = call.id.clone();
            if call.id.is_empty() || !seen.insert(call.id.clone()) {
                call.id = new_call_id();
            }
            open.push((original, call.clone()));
        }
        out.push(m);
    }
    close(&mut open, &mut out);
    out
}

fn new_call_id() -> String {
    format!("call_{}", Uuid::new_v4().simple())
}

/// Some providers number calls per reply (`call_0`), or send no id. Results are
/// matched by id, so each one must be unique within the session.
fn assign_call_ids(calls: &mut [ToolCall], history: &[ChatMessage]) -> bool {
    let mut seen: HashSet<String> = history
        .iter()
        .flat_map(|m| m.tool_calls.iter().map(|c| c.id.clone()))
        .collect();
    let mut renamed = false;
    for call in calls {
        if call.id.is_empty() || !seen.insert(call.id.clone()) {
            call.id = new_call_id();
            renamed = true;
        }
    }
    renamed
}

struct CompactionSplit {
    /// The system prompt, which is kept as it is.
    prompt: Option<ChatMessage>,
    transcript: String,
    summarised: usize,
    keep: Vec<ChatMessage>,
}

/// Split history into what gets summarised and what stays word for word: about
/// the last `keep_last` messages, never starting on a tool result.
fn split_for_compaction(history: &[ChatMessage], keep_last: usize) -> CompactionSplit {
    // Only the first system message is the prompt. Later ones are earlier
    // summaries, which have to survive into the next one.
    let prompt = history.iter().find(|m| m.role == Role::System).cloned();
    let is_prompt = |m: &ChatMessage| prompt.as_ref().is_some_and(|p| p.id == m.id);
    let mut keep_from = history.len().saturating_sub(keep_last);
    while keep_from > 0 && history[keep_from].role == Role::Tool {
        keep_from -= 1;
    }
    let (old, keep) = history.split_at(keep_from);
    let mut transcript = String::new();
    let mut summarised = 0;
    for m in old.iter().filter(|m| !is_prompt(m)) {
        summarised += 1;
        transcript.push_str(&format!("{}: {}\n", m.role.as_str(), m.content));
        for t in &m.tool_calls {
            transcript.push_str(&format!("  tool_call {} {}\n", t.name, t.arguments));
        }
    }
    let keep = keep.iter().filter(|m| !is_prompt(m)).cloned().collect();
    CompactionSplit {
        prompt,
        transcript,
        summarised,
        keep,
    }
}

async fn extract_facts(
    provider: Arc<dyn crate::provider::Provider>,
    model: String,
    transcript: String,
    memory: Arc<dyn crate::memory::MemoryAccess>,
    session_id: Uuid,
) -> Result<()> {
    let prompt = format!(
        "Extract durable facts from this conversation. Keep user preferences, stable project facts, decisions and lessons. Skip transient task state, greetings and anything already obvious.\n\
         Output 0 to 3 lines, each beginning with \"FACT:\" and nothing else. If there is nothing durable, output NONE.\n\n{transcript}"
    );
    let req = ChatRequest {
        model,
        messages: vec![ChatMessage::user(prompt)],
        tools: vec![],
        temperature: Some(0.0),
        max_tokens: Some(2048),
        cache_hint: false,
        reasoning_effort: None,
        local_agent: None,
    };
    let (tx, mut rx) = mpsc::channel(64);
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let outcome = provider.stream_chat(req, tx).await?;
    let _ = drain.await;
    let facts = parse_facts(&outcome.content);
    if facts.is_empty() {
        return Ok(());
    }
    for fact in facts {
        memory
            .write(
                &fact,
                &[
                    "auto".to_string(),
                    "learned".to_string(),
                    format!("session:{session_id}"),
                ],
            )
            .await?;
    }
    Ok(())
}

/// Resolve "provider:model" or "provider/model". Bare model ids are invalid
/// here because a fallback must name the provider that serves it.
fn split_route(spec: &str) -> Option<(String, String)> {
    let spec = spec.trim();
    let sep = spec.find([':', '/'])?;
    let (provider, rest) = spec.split_at(sep);
    let model = &rest[1..];
    if provider.trim().is_empty() || model.trim().is_empty() {
        return None;
    }
    Some((provider.trim().to_string(), model.trim().to_string()))
}

fn route_attempts(provider: &str, model: &str, fallbacks: &[String]) -> Vec<(String, String)> {
    let mut out = vec![(provider.to_string(), model.to_string())];
    for spec in fallbacks {
        let Some(route) = split_route(spec) else {
            continue;
        };
        if !out.contains(&route) {
            out.push(route);
        }
    }
    out
}

fn parse_facts(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let rest = line
            .strip_prefix("FACT:")
            .or_else(|| line.strip_prefix("fact:"))
            .unwrap_or("");
        let fact = rest.trim();
        if fact.is_empty() || fact.eq_ignore_ascii_case("none") {
            continue;
        }
        let fact: String = fact.chars().take(500).collect();
        if !out.iter().any(|x| x == &fact) {
            out.push(fact);
        }
        if out.len() == 3 {
            break;
        }
    }
    out
}

fn derive_title(text: &str) -> String {
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("New chat");
    let cleaned = line.trim().trim_start_matches(['#', '>', '-', '*', ' ']);
    let mut title: String = cleaned.chars().take(64).collect();
    if title.trim().is_empty() {
        title = "New chat".into();
    }
    title
}

pub fn estimate_tokens(history: &[ChatMessage]) -> u64 {
    let mut chars = 0usize;
    let mut images = 0u64;
    for m in history {
        chars += m.content.len();
        for t in &m.tool_calls {
            chars += t.name.len() + t.arguments.len();
        }
        for a in &m.attachments {
            images += crate::attachment::estimate_tokens(a);
        }
        chars += 16;
    }
    (chars / 4) as u64 + images
}

fn redact_arguments(args: &serde_json::Value) -> String {
    fn scrub(value: &serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::Object(map) => {
                let mut out = serde_json::Map::new();
                for (key, value) in map {
                    let lower = key.to_ascii_lowercase();
                    let secret = [
                        "token",
                        "secret",
                        "password",
                        "api_key",
                        "apikey",
                        "authorization",
                        "cookie",
                        "credential",
                    ]
                    .iter()
                    .any(|needle| lower.contains(needle));
                    out.insert(
                        key.clone(),
                        if secret {
                            serde_json::Value::String("[REDACTED]".into())
                        } else {
                            scrub(value)
                        },
                    );
                }
                serde_json::Value::Object(out)
            }
            serde_json::Value::Array(items) => {
                serde_json::Value::Array(items.iter().map(scrub).collect())
            }
            other => other.clone(),
        }
    }
    let text = serde_json::to_string(&scrub(args)).unwrap_or_else(|_| "{}".into());
    text.chars().take(2000).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_are_short() {
        let t = derive_title("  # Fix the gateway\nand then do more");
        assert_eq!(t, "Fix the gateway");
        assert!(derive_title("x").len() <= 64);
    }

    #[test]
    fn smart_mode_asks_before_http_sends_data() {
        for method in ["POST", "put", "PATCH", "DELETE"] {
            let args = serde_json::json!({"url": "https://x.test", "method": method});
            assert!(smart_is_high_risk("http_fetch", &args), "{method}");
        }
        for args in [
            serde_json::json!({"url": "https://x.test"}),
            serde_json::json!({"url": "https://x.test", "method": "head"}),
        ] {
            assert!(!smart_is_high_risk("http_fetch", &args), "{args}");
        }
    }

    #[test]
    fn estimates_tokens() {
        let h = vec![ChatMessage::user("a".repeat(400))];
        assert!(estimate_tokens(&h) >= 100);
        let mut with_image = ChatMessage::user("x");
        with_image.attachments = vec![crate::model::Attachment {
            path: "unused.png".into(),
            filename: "unused.png".into(),
            mime_type: "image/png".into(),
            width: 1024,
            height: 768,
            bytes: 1000,
        }];
        assert!(
            estimate_tokens(&[with_image]) >= 1048,
            "image context vanished from the budget"
        );
    }

    #[test]
    fn redacts_secret_arguments() {
        let args = serde_json::json!({
            "command": "curl",
            "token": "abc",
            "nested": {"api_key": "def", "path": "/tmp/x"},
            "list": [{"password": "ghi", "ok": 1}]
        });
        let redacted = redact_arguments(&args);
        assert!(!redacted.contains("abc"), "{redacted}");
        assert!(!redacted.contains("def"), "{redacted}");
        assert!(!redacted.contains("ghi"), "{redacted}");
        assert!(redacted.contains("[REDACTED]"));
        assert!(redacted.contains("/tmp/x"));
    }

    #[test]
    fn fallback_routes_parse_and_dedupe() {
        let routes = route_attempts(
            "primary",
            "m1",
            &[
                "backup:m2".into(),
                "third/m3".into(),
                "backup:m2".into(),
                "broken".into(),
                ":missing".into(),
                "nopemodel:".into(),
            ],
        );
        assert_eq!(
            routes,
            vec![
                ("primary".into(), "m1".into()),
                ("backup".into(), "m2".into()),
                ("third".into(), "m3".into()),
            ]
        );
        assert_eq!(
            split_route("openai:gpt-4.1"),
            Some(("openai".into(), "gpt-4.1".into()))
        );
        assert!(split_route("gpt-4.1").is_none());
    }

    #[test]
    fn facts_are_bounded_and_deduped() {
        let facts = parse_facts(
            "Here you go:\nFACT: Prefers Rust\nfact: Prefers Rust\nFACT: Uses SQLite\nFACT: Runs on ARM\nFACT: fourth is dropped\nFACT:",
        );
        assert_eq!(facts.len(), 3);
        assert_eq!(facts[0], "Prefers Rust");
        assert_eq!(facts[2], "Runs on ARM");
        assert!(parse_facts("NONE").is_empty());
        assert!(parse_facts("just prose").is_empty());
    }
}
