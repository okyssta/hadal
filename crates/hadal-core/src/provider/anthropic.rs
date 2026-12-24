use std::collections::BTreeMap;

use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::config::{ProviderConfig, ProviderKind};
use crate::error::{HadalError, Result};
use crate::model::{
    ChatMessage, ChatOutcome, ChatRequest, Effort, ProviderEvent, Replay, Role, ToolCall,
};

use super::sse::SseDecoder;
use super::{api_key_for, http_client, send_with_retry, truncate};

pub struct AnthropicProvider {
    id: String,
    base_url: String,
    key: Option<String>,
    key_header: String,
    headers: BTreeMap<String, String>,
    default_model: String,
    models: Vec<String>,
    client: reqwest::Client,
}

impl AnthropicProvider {
    pub fn new(id: &str, pc: &ProviderConfig, base_url: String) -> Result<Self> {
        let base = if base_url.trim().is_empty() {
            "https://api.anthropic.com".to_string()
        } else {
            base_url
        };
        Ok(Self {
            id: id.to_string(),
            base_url: base.trim_end_matches('/').to_string(),
            key: api_key_for(id, pc),
            key_header: pc.api_key_header.clone(),
            headers: pc.headers.clone(),
            default_model: if pc.default_model.is_empty() {
                "claude-sonnet-4-5".into()
            } else {
                pc.default_model.clone()
            },
            models: pc.models.clone(),
            client: http_client()?,
        })
    }

    fn endpoint(&self) -> String {
        if self.base_url.ends_with("/messages") {
            self.base_url.clone()
        } else if self.base_url.ends_with("/v1") {
            format!("{}/messages", self.base_url)
        } else {
            format!("{}/v1/messages", self.base_url)
        }
    }

    fn build_request(&self, req: &ChatRequest) -> Result<reqwest::RequestBuilder> {
        let key = self.key.as_ref().ok_or_else(|| {
            HadalError::Config(format!("provider '{}' has no API key set", self.id))
        })?;
        let (system, mut messages) = to_anthropic_messages(&req.messages)?;
        // Cache the conversation so far; each tool step only adds to it.
        if req.cache_hint {
            mark_cache_point(&mut messages);
        }
        let style = Thinking::of(&req.model);
        let adaptive = matches!(style, Thinking::Adaptive { .. });
        let mut max_tokens = req
            .max_tokens
            .unwrap_or(if adaptive { 32_000 } else { 8192 });
        let mut body = json!({
            "model": req.model,
            "stream": true,
            "messages": messages,
        });
        if !system.is_empty() {
            let mut block = json!({"type": "text", "text": system});
            if req.cache_hint {
                block["cache_control"] = json!({"type": "ephemeral"});
            }
            body["system"] = json!([block]);
        }
        let mut thinking_on = false;
        match (req.reasoning_effort, style) {
            (None | Some(Effort::Auto), _) => {}
            (Some(Effort::Off), Thinking::Adaptive { can_disable: true })
            | (Some(Effort::Off), Thinking::Budget) => {
                body["thinking"] = json!({"type": "disabled"});
            }
            // Thinking cannot be switched off on these, so keep it short.
            (Some(Effort::Off), Thinking::Adaptive { can_disable: false }) => {
                body["output_config"] = json!({"effort": "low"});
            }
            (Some(effort), Thinking::Adaptive { .. }) => {
                thinking_on = true;
                body["thinking"] = json!({"type": "adaptive", "display": "summarized"});
                body["output_config"] = json!({"effort": effort.key()});
            }
            (Some(effort), Thinking::Budget) => {
                if let Some(budget) = effort.budget() {
                    thinking_on = true;
                    // The budget is part of `max_tokens` and must be below it.
                    if budget >= max_tokens {
                        max_tokens = budget + 8192;
                    }
                    body["thinking"] = json!({"type": "enabled", "budget_tokens": budget});
                }
            }
        }
        body["max_tokens"] = json!(max_tokens);
        // Newer models, and any model while thinking, reject a set temperature.
        if let Some(t) = req.temperature.filter(|_| !adaptive && !thinking_on) {
            body["temperature"] = json!(t);
        }
        if !req.tools.is_empty() {
            let mut tools: Vec<Value> = req
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "input_schema": t.parameters,
                    })
                })
                .collect();
            if req.cache_hint {
                if let Some(last) = tools.last_mut() {
                    last["cache_control"] = json!({"type": "ephemeral"});
                }
            }
            body["tools"] = json!(tools);
        }
        let mut rb = self
            .client
            .post(self.endpoint())
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json");
        if self.key_header.is_empty() || self.key_header.eq_ignore_ascii_case("x-api-key") {
            rb = rb.header("x-api-key", key);
        } else if self.key_header.eq_ignore_ascii_case("authorization") {
            rb = rb.bearer_auth(key);
        } else {
            rb = rb.header(&self.key_header, key);
        }
        for (k, v) in &self.headers {
            rb = rb.header(k, v);
        }
        Ok(rb.json(&body))
    }
}

#[async_trait]
impl super::Provider for AnthropicProvider {
    fn id(&self) -> &str {
        &self.id
    }
    fn kind(&self) -> ProviderKind {
        ProviderKind::Anthropic
    }
    fn models(&self) -> Vec<String> {
        if self.models.is_empty() {
            vec![self.default_model.clone()]
        } else {
            self.models.clone()
        }
    }
    fn default_model(&self) -> String {
        self.default_model.clone()
    }

    async fn list_models(&self) -> Result<Vec<String>> {
        let key = self.key.as_ref().ok_or_else(|| {
            HadalError::Config(format!("provider '{}' has no API key set", self.id))
        })?;
        let root = self
            .base_url
            .trim_end_matches('/')
            .trim_end_matches("/v1/messages")
            .trim_end_matches("/messages");
        let root = if root.ends_with("/v1") {
            root.to_string()
        } else {
            format!("{root}/v1")
        };
        let mut rb = self
            .client
            .get(format!("{root}/models?limit=1000"))
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json");
        if self.key_header.is_empty() || self.key_header.eq_ignore_ascii_case("x-api-key") {
            rb = rb.header("x-api-key", key);
        } else if self.key_header.eq_ignore_ascii_case("authorization") {
            rb = rb.bearer_auth(key);
        } else {
            rb = rb.header(&self.key_header, key);
        }
        for (k, v) in &self.headers {
            rb = rb.header(k, v);
        }
        let resp = rb
            .timeout(std::time::Duration::from_secs(15))
            .send()
            .await
            .map_err(|e| HadalError::Provider {
                provider: self.id.clone(),
                message: e.to_string(),
            })?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(HadalError::Upstream {
                status: status.as_u16(),
                body: truncate(&body, 2000),
            });
        }
        let value: Value = serde_json::from_str(&body).map_err(|e| HadalError::Provider {
            provider: self.id.clone(),
            message: format!("models response: {e}"),
        })?;
        let mut models: Vec<String> = value["data"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|r| r["id"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        models.sort();
        models.dedup();
        models.truncate(2000);
        if models.is_empty() {
            return Err(HadalError::Provider {
                provider: self.id.clone(),
                message: "models endpoint returned no ids".into(),
            });
        }
        Ok(models)
    }

    async fn stream_chat(
        &self,
        req: ChatRequest,
        tx: mpsc::Sender<ProviderEvent>,
    ) -> Result<ChatOutcome> {
        let resp = send_with_retry(|| self.build_request(&req), &self.id).await?;
        let mut decoder = SseDecoder::new();
        let mut stream = resp.bytes_stream();
        let mut out = ChatOutcome::default();
        let mut tools: BTreeMap<usize, ToolAccum> = BTreeMap::new();
        // The reply's content blocks as sent, to replay signed thinking.
        let mut blocks: BTreeMap<usize, Value> = BTreeMap::new();

        let mut finished = false;
        loop {
            let events = match stream.next().await {
                Some(chunk) => {
                    let chunk = chunk.map_err(|e| HadalError::Provider {
                        provider: self.id.clone(),
                        message: e.to_string(),
                    })?;
                    decoder.push(&chunk)
                }
                None => {
                    finished = true;
                    decoder.finish().into_iter().collect()
                }
            };
            for ev in events {
                let Ok(v) = serde_json::from_str::<Value>(&ev.data) else {
                    continue;
                };
                let etype = v
                    .get("type")
                    .and_then(Value::as_str)
                    .or(ev.event.as_deref())
                    .unwrap_or("");
                match etype {
                    "error" => {
                        return Err(HadalError::Provider {
                            provider: self.id.clone(),
                            message: v.get("error").map(|e| e.to_string()).unwrap_or_default(),
                        });
                    }
                    "message_start" => {
                        if let Some(m) = v.get("message") {
                            out.response_id =
                                m.get("id").and_then(Value::as_str).map(str::to_string);
                            out.model = m
                                .get("model")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            if let Some(u) = m.get("usage") {
                                // The whole prompt, cached part included, as the
                                // other providers count it.
                                out.usage.input_tokens = [
                                    "input_tokens",
                                    "cache_creation_input_tokens",
                                    "cache_read_input_tokens",
                                ]
                                .iter()
                                .filter_map(|key| u.get(*key).and_then(Value::as_u64))
                                .sum();
                                out.usage.cached_tokens = u
                                    .get("cache_read_input_tokens")
                                    .and_then(Value::as_u64)
                                    .unwrap_or(0);
                            }
                        }
                    }
                    "content_block_start" => {
                        let idx = v.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                        if let Some(block) = v.get("content_block") {
                            blocks.insert(idx, block.clone());
                            if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                                let t = tools.entry(idx).or_default();
                                t.id = block
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                t.name = block
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                            }
                        }
                    }
                    "content_block_delta" => {
                        let idx = v.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                        if let Some(delta) = v.get("delta") {
                            if let Some(block) = blocks.get_mut(&idx) {
                                for key in ["text", "thinking", "signature"] {
                                    if let Some(part) = delta.get(key).and_then(Value::as_str) {
                                        append_str(block, key, part);
                                    }
                                }
                            }
                            match delta.get("type").and_then(Value::as_str).unwrap_or("") {
                                "text_delta" => {
                                    if let Some(text) = delta.get("text").and_then(Value::as_str) {
                                        out.content.push_str(text);
                                        let _ = tx
                                            .send(ProviderEvent::TextDelta(text.to_string()))
                                            .await;
                                    }
                                }
                                "thinking_delta" => {
                                    if let Some(text) =
                                        delta.get("thinking").and_then(Value::as_str)
                                    {
                                        out.reasoning.push_str(text);
                                        let _ = tx
                                            .send(ProviderEvent::ReasoningDelta(text.to_string()))
                                            .await;
                                    }
                                }
                                "input_json_delta" => {
                                    if let Some(part) =
                                        delta.get("partial_json").and_then(Value::as_str)
                                    {
                                        tools.entry(idx).or_default().arguments.push_str(part);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    "message_delta" => {
                        if let Some(d) = v.get("delta") {
                            if let Some(r) = d.get("stop_reason").and_then(Value::as_str) {
                                out.finish_reason = r.to_string();
                            }
                        }
                        if let Some(u) = v.get("usage") {
                            out.usage.output_tokens =
                                u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                        }
                    }
                    "message_stop" => {}
                    _ => {}
                }
            }
            if finished {
                break;
            }
        }
        let thought = blocks.values().any(|b| {
            matches!(
                b.get("type").and_then(Value::as_str),
                Some("thinking" | "redacted_thinking")
            )
        });
        if thought && !tools.is_empty() {
            for (idx, t) in &tools {
                if let Some(block) = blocks.get_mut(idx) {
                    block["input"] =
                        serde_json::from_str(&t.arguments).unwrap_or_else(|_| json!({}));
                }
            }
            out.replay = Some(Replay::Anthropic(
                blocks
                    .into_values()
                    .filter(|b| b.get("text").and_then(Value::as_str) != Some(""))
                    .collect(),
            ));
        }
        out.tool_calls = tools
            .into_values()
            .filter(|t| !t.name.is_empty())
            .enumerate()
            .map(|(i, t)| ToolCall {
                id: if t.id.is_empty() {
                    format!("call_{i}")
                } else {
                    t.id
                },
                name: t.name,
                arguments: if t.arguments.is_empty() {
                    "{}".into()
                } else {
                    t.arguments
                },
            })
            .collect();
        if out.model.is_empty() {
            out.model = req.model.clone();
        }
        if out.finish_reason.is_empty() {
            out.finish_reason = if out.tool_calls.is_empty() {
                "end_turn".into()
            } else {
                "tool_use".into()
            };
        }
        Ok(out)
    }
}

#[derive(Default)]
struct ToolAccum {
    id: String,
    name: String,
    arguments: String,
}

/// Convert canonical history into Anthropic's system + alternating messages.
/// Consecutive tool results are merged into a single user turn.
fn to_anthropic_messages(history: &[ChatMessage]) -> Result<(String, Vec<Value>)> {
    let mut system = String::new();
    let mut messages: Vec<Value> = Vec::new();
    for m in history {
        match m.role {
            Role::System => {
                if !system.is_empty() {
                    system.push_str("\n\n");
                }
                system.push_str(&m.content);
            }
            Role::Tool => {
                let block = json!({
                    "type": "tool_result",
                    "tool_use_id": m.tool_call_id.clone().unwrap_or_default(),
                    "content": m.content,
                });
                if let Some(last) = messages.last_mut() {
                    if last.get("role").and_then(Value::as_str) == Some("user")
                        && last.get("_tool_results").and_then(Value::as_bool) == Some(true)
                    {
                        last["content"].as_array_mut().unwrap().push(block);
                        continue;
                    }
                }
                messages.push(json!({"role": "user", "content": [block], "_tool_results": true}));
            }
            Role::User if !m.attachments.is_empty() => {
                let mut blocks: Vec<Value> = Vec::new();
                if !m.content.is_empty() {
                    blocks.push(json!({"type": "text", "text": m.content}));
                }
                for a in &m.attachments {
                    blocks.push(json!({
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": a.mime_type,
                            "data": crate::attachment::base64_standard(a)?,
                        },
                    }));
                }
                let merged = if let Some(last) = messages.last_mut() {
                    if last.get("role").and_then(Value::as_str) == Some("user")
                        && last.get("_tool_results").and_then(Value::as_bool) != Some(true)
                    {
                        match last.get_mut("content") {
                            Some(Value::Array(arr)) => {
                                arr.extend(blocks.clone());
                                true
                            }
                            Some(Value::String(text)) => {
                                let mut arr = Vec::new();
                                if !text.is_empty() {
                                    arr.push(json!({"type": "text", "text": text}));
                                }
                                arr.extend(blocks.clone());
                                last["content"] = Value::Array(arr);
                                true
                            }
                            _ => false,
                        }
                    } else {
                        false
                    }
                } else {
                    false
                };
                if !merged {
                    messages.push(json!({"role": "user", "content": blocks}));
                }
            }
            Role::User => {
                if let Some(last) = messages.last_mut() {
                    if last.get("role").and_then(Value::as_str) == Some("user")
                        && last.get("_tool_results").and_then(Value::as_bool) != Some(true)
                    {
                        if let Some(arr) = last.get_mut("content").and_then(Value::as_array_mut) {
                            arr.push(json!({"type": "text", "text": m.content}));
                            continue;
                        }
                    }
                }
                messages.push(json!({"role": "user", "content": m.content}));
            }
            Role::Assistant => {
                if let Some(Replay::Anthropic(blocks)) = &m.replay {
                    messages.push(json!({"role": "assistant", "content": blocks}));
                    continue;
                }
                let mut blocks: Vec<Value> = Vec::new();
                if !m.content.is_empty() {
                    blocks.push(json!({"type": "text", "text": m.content}));
                }
                for t in &m.tool_calls {
                    let input: Value =
                        serde_json::from_str(&t.arguments).unwrap_or_else(|_| json!({}));
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": t.id,
                        "name": t.name,
                        "input": input,
                    }));
                }
                if blocks.is_empty() {
                    continue;
                }
                messages.push(json!({"role": "assistant", "content": blocks}));
            }
        }
    }
    for m in &mut messages {
        if let Some(obj) = m.as_object_mut() {
            obj.remove("_tool_results");
        }
    }
    // Compaction can leave the kept history starting on an assistant reply.
    if messages.first().is_some_and(|m| m["role"] == "assistant") {
        messages.insert(0, json!({"role": "user", "content": "(continuing)"}));
    }
    Ok((system, messages))
}

fn append_str(block: &mut Value, key: &str, part: &str) {
    match block.get_mut(key) {
        Some(Value::String(text)) => text.push_str(part),
        _ => block[key] = json!(part),
    }
}

/// Put a cache breakpoint on the last block of the last message.
fn mark_cache_point(messages: &mut [Value]) {
    let Some(content) = messages.last_mut().map(|m| &mut m["content"]) else {
        return;
    };
    if let Some(text) = content.as_str().filter(|t| !t.is_empty()) {
        *content = json!([{"type": "text", "text": text}]);
    }
    if let Some(block) = content.as_array_mut().and_then(|blocks| blocks.last_mut()) {
        block["cache_control"] = json!({"type": "ephemeral"});
    }
}

/// How a model takes reasoning settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Thinking {
    /// Claude 4.6 and later: adaptive thinking, steered by `output_config.effort`.
    Adaptive { can_disable: bool },
    /// Older Claude, and other models behind a compatible endpoint: a budget.
    Budget,
}

impl Thinking {
    fn of(model: &str) -> Self {
        let id = model.to_ascii_lowercase().replace('.', "-");
        const BUDGET: &[&str] = &[
            "claude-3",
            "claude-opus-4-0",
            "claude-opus-4-1",
            "claude-opus-4-2025",
            "claude-opus-4-5",
            "claude-sonnet-4-0",
            "claude-sonnet-4-2025",
            "claude-sonnet-4-5",
            "claude-haiku-4-5",
        ];
        if !id.contains("claude-")
            || BUDGET.iter().any(|m| id.contains(m))
            || id.ends_with("claude-opus-4")
            || id.ends_with("claude-sonnet-4")
        {
            return Self::Budget;
        }
        // Only the models known to allow it; newer ones reject `disabled`.
        let can_disable = ["claude-opus-4-", "claude-sonnet-4-", "claude-haiku-5-5"]
            .iter()
            .any(|m| id.contains(m))
            || id.ends_with("claude-opus-5")
            || id.ends_with("claude-sonnet-5");
        Self::Adaptive { can_disable }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_tool_results_into_one_user_turn() {
        let mut a = ChatMessage::assistant("");
        a.tool_calls = vec![ToolCall {
            id: "t1".into(),
            name: "shell".into(),
            arguments: "{}".into(),
        }];
        let h = vec![
            ChatMessage::system("sys"),
            ChatMessage::user("hi"),
            a,
            ChatMessage::tool("t1", "shell", "ok"),
        ];
        let (sys, msgs) = to_anthropic_messages(&h).unwrap();
        assert_eq!(sys, "sys");
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[2]["content"][0]["type"], "tool_result");
    }

    fn request() -> ChatRequest {
        ChatRequest {
            model: "claude-sonnet-4-5".into(),
            messages: vec![ChatMessage::user("hi")],
            tools: vec![],
            temperature: None,
            max_tokens: Some(16),
            cache_hint: false,
            reasoning_effort: None,
            local_agent: None,
        }
    }

    #[test]
    fn oauth_token_uses_authorization_header() {
        let mut pc = ProviderConfig::default();
        pc.api_key = Some("oauth-token".into());
        pc.api_key_header = "authorization".into();
        pc.default_model = "claude-sonnet-4-5".into();
        let p = AnthropicProvider::new("claude-oauth", &pc, "https://api.anthropic.com".into())
            .unwrap();
        let built = p.build_request(&request()).unwrap().build().unwrap();
        assert_eq!(
            built.headers().get("authorization").unwrap(),
            "Bearer oauth-token"
        );
        assert!(built.headers().get("x-api-key").is_none());
    }

    #[test]
    fn api_key_uses_x_api_key_header() {
        let mut pc = ProviderConfig::default();
        pc.api_key = Some("sk-ant".into());
        pc.default_model = "claude-sonnet-4-5".into();
        let p =
            AnthropicProvider::new("anthropic", &pc, "https://api.anthropic.com".into()).unwrap();
        let built = p.build_request(&request()).unwrap().build().unwrap();
        assert_eq!(built.headers().get("x-api-key").unwrap(), "sk-ant");
        assert!(built.headers().get("authorization").is_none());
    }
}

#[cfg(test)]
mod effort_tests {
    use super::*;
    use crate::config::ProviderConfig;
    use crate::model::Effort;

    fn request(effort: Effort) -> ChatRequest {
        ChatRequest {
            model: "claude-sonnet-4-5".into(),
            messages: vec![ChatMessage::user("hi")],
            tools: vec![],
            temperature: None,
            max_tokens: Some(32),
            cache_hint: false,
            reasoning_effort: Some(effort),
            local_agent: None,
        }
    }

    #[test]
    fn reasoning_effort_maps_to_a_thinking_budget() {
        let pc = ProviderConfig {
            api_key: Some("k".into()),
            base_url: "https://api.anthropic.com".into(),
            ..Default::default()
        };
        let p = AnthropicProvider::new("anthropic", &pc, pc.base_url.clone()).unwrap();
        let req = p
            .build_request(&request(Effort::High))
            .unwrap()
            .build()
            .unwrap();
        let body = req.body().and_then(|b| b.as_bytes()).unwrap();
        let json: serde_json::Value = serde_json::from_slice(body).unwrap();
        assert_eq!(json["thinking"]["type"], "enabled");
        assert_eq!(json["thinking"]["budget_tokens"], 8192);
    }

    #[test]
    fn auto_effort_omits_thinking() {
        let pc = ProviderConfig {
            api_key: Some("k".into()),
            base_url: "https://api.anthropic.com".into(),
            ..Default::default()
        };
        let p = AnthropicProvider::new("anthropic", &pc, pc.base_url.clone()).unwrap();
        let req = p
            .build_request(&request(Effort::Auto))
            .unwrap()
            .build()
            .unwrap();
        let body = req.body().and_then(|b| b.as_bytes()).unwrap();
        let json: serde_json::Value = serde_json::from_slice(body).unwrap();
        assert!(json.get("thinking").is_none());
    }
}
#[cfg(test)]
mod off_effort_tests {
    use super::*;
    use crate::config::ProviderConfig;
    use crate::model::Effort;

    #[test]
    fn off_effort_disables_thinking() {
        let pc = ProviderConfig {
            api_key: Some("k".into()),
            base_url: "https://api.anthropic.com".into(),
            ..Default::default()
        };
        let p = AnthropicProvider::new("anthropic", &pc, pc.base_url.clone()).unwrap();
        let req = ChatRequest {
            model: "claude-sonnet-4-5".into(),
            messages: vec![ChatMessage::user("hi")],
            tools: vec![],
            temperature: None,
            max_tokens: Some(32),
            cache_hint: false,
            reasoning_effort: Some(Effort::Off),
            local_agent: None,
        };
        let request = p.build_request(&req).unwrap().build().unwrap();
        let body = request.body().and_then(|b| b.as_bytes()).unwrap();
        let json: serde_json::Value = serde_json::from_slice(body).unwrap();
        assert_eq!(json["thinking"]["type"], "disabled");
    }
}
