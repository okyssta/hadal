use std::collections::BTreeMap;

use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::config::{AuthMode, ProviderConfig, ProviderKind};
use crate::error::{HadalError, Result};
use crate::model::{ChatMessage, ChatOutcome, ChatRequest, ProviderEvent, Role, ToolCall, Usage};

use super::sse::SseDecoder;
use super::{api_key_for, http_client, is_openai_reasoning, send_with_retry, truncate};

pub struct OpenAiProvider {
    id: String,
    base_url: String,
    key: Option<String>,
    headers: BTreeMap<String, String>,
    query: BTreeMap<String, String>,
    default_model: String,
    models: Vec<String>,
    include_usage: bool,
    key_header: String,
    /// Local endpoints with `auth_mode = "none"` must not receive any
    /// Authorization header, even a placeholder.
    keyless: bool,
    client: reqwest::Client,
}

impl OpenAiProvider {
    pub fn new(id: &str, pc: &ProviderConfig, base_url: String) -> Result<Self> {
        Ok(Self {
            id: id.to_string(),
            base_url: base_url.trim_end_matches('/').to_string(),
            key: api_key_for(id, pc),
            headers: pc.headers.clone(),
            query: pc.query.clone(),
            default_model: pc.default_model.clone(),
            models: pc.models.clone(),
            include_usage: pc.include_usage,
            key_header: pc.api_key_header.clone(),
            keyless: pc.auth_mode == AuthMode::None,
            client: http_client()?,
        })
    }

    fn endpoint(&self) -> String {
        if self.base_url.ends_with("/chat/completions") {
            self.base_url.clone()
        } else {
            format!("{}/chat/completions", self.base_url)
        }
    }

    fn build_request(&self, req: &ChatRequest, stream: bool) -> Result<reqwest::RequestBuilder> {
        let key = if self.keyless {
            None
        } else {
            Some(self.key.as_ref().ok_or_else(|| {
                HadalError::Config(format!("provider '{}' has no API key set", self.id))
            })?)
        };
        // DeepSeek and Kimi reject a tool request whose earlier replies lost
        // their reasoning. Other APIs reject the unknown field.
        let route = format!("{} {}", self.base_url, req.model).to_ascii_lowercase();
        let wants_reasoning = !req.tools.is_empty()
            && ["deepseek", "moonshot", "kimi"]
                .iter()
                .any(|name| route.contains(name));
        let mut messages = Vec::with_capacity(req.messages.len());
        for m in &req.messages {
            let mut message = oai_message(m)?;
            if wants_reasoning && m.role == Role::Assistant {
                message["reasoning_content"] = json!(m.reasoning.as_deref().unwrap_or_default());
            }
            messages.push(message);
        }
        let mut body = json!({
            "model": req.model,
            "messages": messages,
            "stream": stream,
        });
        let reasoning_model = is_openai_reasoning(&req.model);
        if let Some(t) = req.temperature.filter(|_| !reasoning_model) {
            body["temperature"] = json!(t);
        }
        if let Some(m) = req.max_tokens {
            let openai = ["api.openai.com", "openai.azure.com"]
                .iter()
                .any(|host| self.base_url.contains(host));
            let field = if openai && reasoning_model {
                "max_completion_tokens"
            } else {
                "max_tokens"
            };
            body[field] = json!(m);
        }
        if let Some(effort) = req.reasoning_effort.and_then(|e| e.openai()) {
            body["reasoning_effort"] = json!(effort);
        }
        if !req.tools.is_empty() {
            body["tools"] = json!(
                req.tools
                    .iter()
                    .map(|t| json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.parameters,
                        }
                    }))
                    .collect::<Vec<_>>()
            );
            body["tool_choice"] = json!("auto");
        }
        if stream && self.include_usage {
            body["stream_options"] = json!({"include_usage": true});
        }
        let mut rb = self
            .client
            .post(self.endpoint())
            .header("content-type", "application/json")
            .query(&self.query)
            .json(&body);
        if let Some(key) = key {
            if self.key_header.is_empty() {
                rb = rb.bearer_auth(key);
            } else {
                rb = rb.header(&self.key_header, key);
            }
        }
        for (k, v) in &self.headers {
            rb = rb.header(k, v);
        }
        Ok(rb)
    }
}

#[async_trait]
impl super::Provider for OpenAiProvider {
    fn id(&self) -> &str {
        &self.id
    }
    fn kind(&self) -> ProviderKind {
        ProviderKind::Openai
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
        let root = self
            .base_url
            .trim_end_matches('/')
            .trim_end_matches("/chat/completions");
        // OpenRouter pages at 500 unless asked for more.
        let page = if root.contains("openrouter.ai") {
            "?limit=1000"
        } else {
            ""
        };
        let mut rb = self
            .client
            .get(format!("{root}/models{page}"))
            .header("content-type", "application/json")
            .timeout(std::time::Duration::from_secs(10))
            .query(&self.query);
        if !self.keyless {
            let key = self.key.as_ref().ok_or_else(|| {
                HadalError::Config(format!("provider '{}' has no API key set", self.id))
            })?;
            if self.key_header.is_empty() {
                rb = rb.bearer_auth(key);
            } else {
                rb = rb.header(&self.key_header, key);
            }
        }
        for (k, v) in &self.headers {
            rb = rb.header(k, v);
        }
        // Ten-second total deadline, one attempt. A slow local endpoint must
        // not sit on the draw loop; the wizard offers manual IDs on failure.
        let resp = tokio::time::timeout(std::time::Duration::from_secs(10), rb.send())
            .await
            .map_err(|_| HadalError::Provider {
                provider: self.id.clone(),
                message: "timed out after 10s".into(),
            })?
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
        let mut seen = std::collections::BTreeSet::new();
        let mut models: Vec<String> = Vec::new();
        let rows = value["data"].as_array().cloned().unwrap_or_default();
        for row in &rows {
            let Some(id) = row["id"].as_str() else {
                continue;
            };
            let id = id.trim();
            if id.is_empty() || id.chars().any(|c| c.is_control()) {
                continue;
            }
            if seen.insert(id.to_string()) {
                models.push(id.to_string());
            }
        }
        if models.is_empty() {
            return Err(HadalError::Provider {
                provider: self.id.clone(),
                message: "models endpoint returned no ids".into(),
            });
        }
        models.sort();
        Ok(models)
    }

    async fn stream_chat(
        &self,
        req: ChatRequest,
        tx: mpsc::Sender<ProviderEvent>,
    ) -> Result<ChatOutcome> {
        let resp = send_with_retry(|| self.build_request(&req, true), &self.id).await?;
        let status = resp.status();
        let content_type = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        if !content_type.contains("text/event-stream") {
            // Some OpenAI-compatible servers ignore stream=true and return one JSON body.
            let text = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                return Err(HadalError::Upstream {
                    status: status.as_u16(),
                    body: truncate(&text, 3000),
                });
            }
            let v: Value = serde_json::from_str(&text)?;
            return parse_full_response(v, tx).await;
        }

        let mut decoder = SseDecoder::new();
        let mut stream = resp.bytes_stream();
        let mut out = ChatOutcome::default();
        let mut tools: Vec<ToolAccum> = Vec::new();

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
                if ev.data.trim() == "[DONE]" {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(&ev.data) else {
                    tracing::debug!(provider = %self.id, "unparseable SSE data");
                    continue;
                };
                if let Some(err) = v.get("error") {
                    return Err(HadalError::Provider {
                        provider: self.id.clone(),
                        message: err.to_string(),
                    });
                }
                if let Some(id) = v.get("id").and_then(Value::as_str) {
                    out.response_id = Some(id.to_string());
                }
                if let Some(model) = v.get("model").and_then(Value::as_str) {
                    out.model = model.to_string();
                }
                if let Some(usage) = v.get("usage").filter(|u| !u.is_null()) {
                    out.usage = parse_usage(usage);
                }
                let Some(choice) = v
                    .get("choices")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                else {
                    continue;
                };
                if let Some(delta) = choice.get("delta") {
                    if let Some(text) = delta.get("content").and_then(Value::as_str) {
                        if !text.is_empty() {
                            out.content.push_str(text);
                            let _ = tx.send(ProviderEvent::TextDelta(text.to_string())).await;
                        }
                    }
                    for key in ["reasoning_content", "reasoning"] {
                        if let Some(text) = delta.get(key).and_then(Value::as_str) {
                            if !text.is_empty() {
                                out.reasoning.push_str(text);
                                let _ = tx
                                    .send(ProviderEvent::ReasoningDelta(text.to_string()))
                                    .await;
                            }
                        }
                    }
                    if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                        for c in calls {
                            let idx = match c.get("index").and_then(Value::as_u64) {
                                Some(index) => index as usize,
                                // Some servers send no index; a new id is a new call.
                                None => match c.get("id").and_then(Value::as_str) {
                                    Some(id) if !id.is_empty() => {
                                        tools.iter().position(|t| t.id == id).unwrap_or(tools.len())
                                    }
                                    _ => tools.len().saturating_sub(1),
                                },
                            };
                            while tools.len() <= idx {
                                tools.push(ToolAccum::default());
                            }
                            let t = &mut tools[idx];
                            if let Some(id) = c.get("id").and_then(Value::as_str) {
                                if !id.is_empty() {
                                    t.id = id.to_string();
                                }
                            }
                            if let Some(f) = c.get("function") {
                                if let Some(name) = f.get("name").and_then(Value::as_str) {
                                    if !name.is_empty() {
                                        t.name = name.to_string();
                                    }
                                }
                                if let Some(args) = f.get("arguments").and_then(Value::as_str) {
                                    t.arguments.push_str(args);
                                }
                            }
                        }
                    }
                }
                if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                    out.finish_reason = reason.to_string();
                }
            }
            if finished {
                break;
            }
        }
        out.tool_calls = tools
            .into_iter()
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
                "stop".into()
            } else {
                "tool_calls".into()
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

fn oai_message(m: &ChatMessage) -> Result<Value> {
    if m.role == Role::User && !m.attachments.is_empty() {
        let mut parts: Vec<Value> = Vec::new();
        if !m.content.is_empty() {
            parts.push(json!({"type": "text", "text": m.content}));
        }
        for a in &m.attachments {
            parts.push(json!({
                "type": "image_url",
                "image_url": {"url": crate::attachment::data_url(a)?},
            }));
        }
        return Ok(json!({"role": "user", "content": parts}));
    }
    Ok(match m.role {
        Role::Tool => json!({
            "role": "tool",
            "tool_call_id": m.tool_call_id,
            "content": m.content,
        }),
        Role::Assistant if !m.tool_calls.is_empty() => json!({
            "role": "assistant",
            "content": if m.content.is_empty() { Value::Null } else { json!(m.content) },
            "tool_calls": m.tool_calls.iter().map(|t| json!({
                "id": t.id,
                "type": "function",
                "function": {"name": t.name, "arguments": t.arguments}
            })).collect::<Vec<_>>(),
        }),
        _ => json!({"role": m.role.as_str(), "content": m.content}),
    })
}

fn parse_usage(u: &Value) -> Usage {
    Usage {
        input_tokens: u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0),
        output_tokens: u
            .get("completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        cached_tokens: u
            .pointer("/prompt_tokens_details/cached_tokens")
            .and_then(Value::as_u64)
            .or_else(|| u.get("prompt_cache_hit_tokens").and_then(Value::as_u64))
            .unwrap_or(0),
    }
}

async fn parse_full_response(v: Value, tx: mpsc::Sender<ProviderEvent>) -> Result<ChatOutcome> {
    let mut out = ChatOutcome::default();
    out.response_id = v.get("id").and_then(Value::as_str).map(str::to_string);
    out.model = v
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if let Some(usage) = v.get("usage") {
        out.usage = parse_usage(usage);
    }
    let msg = v
        .pointer("/choices/0/message")
        .cloned()
        .unwrap_or(Value::Null);
    out.reasoning = ["reasoning_content", "reasoning"]
        .iter()
        .find_map(|key| msg.get(*key).and_then(Value::as_str))
        .unwrap_or_default()
        .to_string();
    out.content = msg
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if let Some(calls) = msg.get("tool_calls").and_then(Value::as_array) {
        for (i, c) in calls.iter().enumerate() {
            let f = c.get("function").cloned().unwrap_or(Value::Null);
            out.tool_calls.push(ToolCall {
                id: c
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("call_{i}")),
                name: f
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                arguments: f
                    .get("arguments")
                    .and_then(Value::as_str)
                    .unwrap_or("{}")
                    .to_string(),
            });
        }
    }
    out.finish_reason = v
        .pointer("/choices/0/finish_reason")
        .and_then(Value::as_str)
        .unwrap_or("stop")
        .to_string();
    if !out.content.is_empty() {
        let _ = tx.send(ProviderEvent::TextDelta(out.content.clone())).await;
    }
    Ok(out)
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AuthMode, ProviderConfig};
    use crate::model::Effort;

    fn cfg(auth_mode: AuthMode) -> ProviderConfig {
        ProviderConfig {
            base_url: "http://127.0.0.1:9911/v1".into(),
            auth_mode,
            default_model: "mock-1".into(),
            ..Default::default()
        }
    }

    fn request(effort: Option<Effort>) -> ChatRequest {
        ChatRequest {
            model: "mock-1".into(),
            messages: vec![ChatMessage::user("hi")],
            tools: vec![],
            temperature: None,
            max_tokens: None,
            cache_hint: false,
            reasoning_effort: effort,
            local_agent: None,
        }
    }

    #[test]
    fn keyless_provider_sends_no_authorization() {
        let p = OpenAiProvider::new(
            "desk",
            &cfg(AuthMode::None),
            "http://127.0.0.1:9911/v1".into(),
        )
        .unwrap();
        let rb = p.build_request(&request(None), false).unwrap();
        let req = rb.build().unwrap();
        assert!(req.headers().get("authorization").is_none());
    }

    #[test]
    fn stored_provider_requires_a_key() {
        let p = OpenAiProvider::new(
            "desk",
            &cfg(AuthMode::Stored),
            "http://127.0.0.1:9911/v1".into(),
        )
        .unwrap();
        assert!(p.build_request(&request(None), false).is_err());
    }

    #[test]
    fn reasoning_effort_reaches_the_chat_body() {
        let mut pc = cfg(AuthMode::None);
        pc.auth_mode = AuthMode::None;
        let p = OpenAiProvider::new("desk", &pc, pc.base_url.clone()).unwrap();
        let req = p
            .build_request(&request(Some(Effort::High)), false)
            .unwrap()
            .build()
            .unwrap();
        let body = req.body().and_then(|b| b.as_bytes()).unwrap();
        let json: serde_json::Value = serde_json::from_slice(body).unwrap();
        assert_eq!(json["reasoning_effort"], "high");
    }

    #[test]
    fn auto_effort_sends_no_field() {
        let p = OpenAiProvider::new(
            "desk",
            &cfg(AuthMode::None),
            "http://127.0.0.1:9911/v1".into(),
        )
        .unwrap();
        let req = p
            .build_request(&request(Some(Effort::Auto)), false)
            .unwrap()
            .build()
            .unwrap();
        let body = req.body().and_then(|b| b.as_bytes()).unwrap();
        let json: serde_json::Value = serde_json::from_slice(body).unwrap();
        assert!(json.get("reasoning_effort").is_none());
    }
}
#[cfg(test)]
mod off_effort_tests {
    use super::*;
    use crate::config::{AuthMode, ProviderConfig};
    use crate::model::Effort;

    #[test]
    fn off_effort_sends_an_explicit_disable() {
        let pc = ProviderConfig {
            base_url: "http://127.0.0.1:9911/v1".into(),
            auth_mode: AuthMode::None,
            ..Default::default()
        };
        let p = OpenAiProvider::new("desk", &pc, pc.base_url.clone()).unwrap();
        let req = ChatRequest {
            model: "mock-1".into(),
            messages: vec![ChatMessage::user("hi")],
            tools: vec![],
            temperature: None,
            max_tokens: None,
            cache_hint: false,
            reasoning_effort: Some(Effort::Off),
            local_agent: None,
        };
        let request = p.build_request(&req, false).unwrap().build().unwrap();
        let body = request.body().and_then(|b| b.as_bytes()).unwrap();
        let json: serde_json::Value = serde_json::from_slice(body).unwrap();
        assert_eq!(json["reasoning_effort"], "none");
    }
}
