//! Built-in delegation.
//!
//! `delegate` runs a subagent: a fresh history, the same tools and approvals,
//! one report back. Several in one reply run in parallel. `switch_model` moves
//! the rest of the reply to another model. Both only ever see route names and
//! their descriptions; which model a route means is the user's setting.

use futures_util::future::join_all;
use serde_json::{Value, json};

use super::*;
use crate::config::{DelegationConfig, Route};
use crate::model::ToolSpec;

pub(super) const DELEGATE: &str = "delegate";
pub(super) const SWITCH_MODEL: &str = "switch_model";

/// The specs to add to the main agent's tools.
pub(super) fn specs(cfg: &DelegationConfig, allowed: &[String]) -> Vec<ToolSpec> {
    let permitted = |name: &str| allowed.is_empty() || allowed.iter().any(|a| a == name);
    let names: Vec<&str> = cfg.routes.keys().map(String::as_str).collect();
    let routes: String = cfg
        .routes
        .iter()
        .map(|(name, r)| format!("\n- {name}: {}", r.description))
        .collect();
    let mut out = Vec::new();
    if cfg.enabled && permitted(DELEGATE) {
        let mut properties = json!({"task": {
            "type": "string",
            "description": "Everything the subagent needs: goal, files, constraints, what to report back",
        }});
        let mut description = String::from(
            "Hand a self-contained task to a subagent. It has the same tools but sees none of \
this conversation, and returns a report. Several delegate calls in one reply run in parallel, so \
do not give them the same files to edit. Use it for wide searches, independent pieces of work or \
a second opinion; do small things yourself.",
        );
        if !names.is_empty() {
            properties["route"] = json!({"type": "string", "enum": names});
            description.push_str(&format!(" Routes (which model runs it):{routes}"));
        }
        out.push(ToolSpec {
            name: DELEGATE.into(),
            description,
            parameters: json!({"type": "object", "properties": properties, "required": ["task"]}),
        });
    }
    if !names.is_empty() && permitted(SWITCH_MODEL) {
        out.push(ToolSpec {
            name: SWITCH_MODEL.into(),
            description: format!(
                "Run the rest of this reply on another model, when the work calls for it. Routes:{routes}"
            ),
            parameters: json!({
                "type": "object",
                "properties": {"route": {"type": "string", "enum": names}},
                "required": ["route"],
            }),
        });
    }
    out
}

/// What one turn's tool calls share.
pub(super) struct Scope<'a> {
    pub session_id: Uuid,
    pub turn_id: Uuid,
    pub ctx: &'a ToolCtx,
    pub events: &'a broadcast::Sender<AgentEvent>,
    pub approver: &'a Arc<dyn Approver>,
    pub cancel: &'a Arc<CancelFlag>,
}

/// The route named by a call, or `None` for the chat's own model.
pub(super) fn route<'c>(
    cfg: &'c DelegationConfig,
    args: &Value,
) -> std::result::Result<Option<(&'c str, &'c Route)>, String> {
    let asked = args["route"].as_str().unwrap_or_default();
    let name = if asked.is_empty() {
        cfg.default_route.as_str()
    } else {
        asked
    };
    if name.is_empty() {
        return Ok(None);
    }
    cfg.routes
        .get_key_value(name)
        .map(|(k, v)| Some((k.as_str(), v)))
        .ok_or_else(|| {
            let known: Vec<&str> = cfg.routes.keys().map(String::as_str).collect();
            format!("unknown route '{name}'; configured: {}", known.join(", "))
        })
}

impl Agent {
    /// Run consecutive `delegate` calls together, at most `max_parallel` at a
    /// time. Results come back in call order.
    pub(super) async fn delegate_all(
        &self,
        calls: &[ToolCall],
        cfg: &DelegationConfig,
        parent: (&str, &str),
        allowed: &[String],
        scope: &Scope<'_>,
    ) -> Vec<(ToolOutput, Usage, u64)> {
        let mut results = Vec::with_capacity(calls.len());
        for group in calls.chunks(cfg.max_parallel.max(1)) {
            let mut running = Vec::with_capacity(group.len());
            for call in group {
                running.push(self.subagent(call, cfg, parent, allowed, scope));
            }
            results.extend(join_all(running).await);
        }
        results
    }

    async fn subagent(
        &self,
        call: &ToolCall,
        cfg: &DelegationConfig,
        parent: (&str, &str),
        allowed: &[String],
        scope: &Scope<'_>,
    ) -> (ToolOutput, Usage, u64) {
        let started = Instant::now();
        let mut usage = Usage::default();
        let out = match self
            .run_subagent(call, cfg, parent, allowed, scope, &mut usage)
            .await
        {
            Ok(report) => ToolOutput::ok(report),
            Err(e) => ToolOutput::err(e),
        };
        (out, usage, started.elapsed().as_millis() as u64)
    }

    async fn run_subagent(
        &self,
        call: &ToolCall,
        cfg: &DelegationConfig,
        parent: (&str, &str),
        allowed: &[String],
        scope: &Scope<'_>,
        usage: &mut Usage,
    ) -> std::result::Result<String, String> {
        let args = call.parsed_args().map_err(|e| e.to_string())?;
        let task = args["task"].as_str().unwrap_or_default().trim();
        if task.is_empty() {
            return Err("delegate needs a task".into());
        }
        let route = route(cfg, &args)?;
        let label = route.map_or("subagent", |(name, _)| name);
        let (provider_id, model) = route.map_or(parent, |(_, r)| (&r.provider, &r.model));
        let provider = self
            .providers
            .get(provider_id)
            .ok_or_else(|| format!("provider '{provider_id}' is not connected"))?;
        let meta = self.providers.model_meta(provider_id, model);
        let local_agent = if provider.runs_own_tools() {
            let allow_edits = self
                .allow_own_tools(
                    scope.session_id,
                    scope.turn_id,
                    scope.ctx,
                    scope.events,
                    scope.cancel,
                    scope.approver,
                )
                .await
                .map_err(|e| e.to_string())?;
            Some(LocalAgent {
                workspace: scope.ctx.workspace.clone(),
                allow_edits,
            })
        } else {
            None
        };
        // Same tools as the parent, without the two that delegate again.
        let tools: Vec<ToolSpec> = self
            .tools
            .specs()
            .into_iter()
            .filter(|t| allowed.is_empty() || allowed.iter().any(|a| a == &t.name))
            .collect();
        let mut system = self.system_prompt(scope.ctx, "", "", "");
        system.push_str(
            "\n\nYou are a subagent. Do the task, then reply with a short report of what you \
found or changed. Nobody can answer questions.",
        );
        let mut history = vec![ChatMessage::system(system), ChatMessage::user(task)];
        let note = |text: String| {
            let _ = scope.events.send(AgentEvent::Reasoning {
                turn_id: scope.turn_id,
                text,
            });
        };
        note(format!("↳ {label} started · {provider_id}/{model}\n"));

        for step in 1..=cfg.max_steps.max(1) {
            let req = ChatRequest {
                model: model.to_string(),
                messages: history.clone(),
                tools: tools.clone(),
                temperature: self.config.temperature,
                max_tokens: meta.max_output_tokens.or(self.config.max_output_tokens),
                cache_hint: true,
                reasoning_effort: None,
                local_agent: local_agent.clone(),
            };
            let (tx, mut rx) = mpsc::channel(64);
            let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
            let outcome = tokio::select! {
                outcome = provider.stream_chat(req, tx) => outcome,
                _ = scope.cancel.cancelled() => return Err(CANCELLED.into()),
            };
            let _ = drain.await;
            let mut outcome = outcome.map_err(|e| e.to_string())?;
            usage.merge(&outcome.usage);

            let renamed = assign_call_ids(&mut outcome.tool_calls, &history);
            let mut assistant = ChatMessage::assistant(outcome.content.clone());
            assistant.tool_calls = outcome.tool_calls.clone();
            assistant.reasoning = Some(outcome.reasoning).filter(|r| !r.is_empty());
            assistant.replay = outcome.replay.take().filter(|_| !renamed);
            for c in &mut assistant.tool_calls {
                if c.parsed_args().is_err() {
                    c.arguments = "{}".into();
                }
            }
            history.push(assistant);
            if outcome.tool_calls.is_empty() {
                note(format!("↳ {label} finished\n"));
                return Ok(format!(
                    "[{label} · {provider_id}/{model} · {step} step(s)]\n{}",
                    outcome.content
                ));
            }
            for c in &outcome.tool_calls {
                let tool = self
                    .tools
                    .get(&c.name)
                    .filter(|_| tools.iter().any(|t| t.name == c.name));
                let out = match (tool, c.parsed_args()) {
                    _ if scope.cancel.is_set() => return Err(CANCELLED.into()),
                    (None, _) => ToolOutput::err(format!("unknown tool '{}'", c.name)),
                    (_, Err(e)) => ToolOutput::err(e.to_string()),
                    (Some(tool), Ok(args)) => {
                        note(format!("↳ {label} · {}\n", c.name));
                        self.run_call(&tool, c, args, scope)
                            .await
                            .map_err(|e| e.to_string())?
                            .0
                    }
                };
                let out = out.capped(MAX_TOOL_RESULT_BYTES);
                history.push(ChatMessage::tool(&c.id, &c.name, out.content));
            }
        }
        let last = history
            .iter()
            .rev()
            .find(|m| m.role == Role::Assistant && !m.content.is_empty())
            .map_or("", |m| m.content.as_str());
        Err(format!(
            "subagent stopped after {} steps without finishing. Last words: {last}",
            cfg.max_steps
        ))
    }
}
