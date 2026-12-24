//! OpenAI Responses API provider.
//!
//! Used by the direct Responses endpoint and by subscription-backed Codex
//! access (`chatgpt.com/backend-api/codex`). The wire format differs from Chat
//! Completions: `input` items, top-level function tools, and
//! `response.*` streaming events.

use std::collections::{BTreeMap, HashMap};

use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::config::{ProviderConfig, ProviderKind};
use crate::error::{HadalError, Result};
use crate::model::{ChatMessage, ChatOutcome, ChatRequest, ProviderEvent, Role, ToolCall, Usage};

use super::sse::SseDecoder;
use super::{api_key_for, http_client, is_openai_reasoning, send_with_retry, truncate};

pub struct ResponsesProvider {
    id: String,
    base_url: String,
    key: Option<String>,
    headers: BTreeMap<String, String>,
    query: BTreeMap<String, String>,
    default_model: String,
    models: Vec<String>,
    key_header: String,
    client: reqwest::Client,
}

impl ResponsesProvider {
    pub fn new(id: &str, pc: &ProviderConfig, base_url: String) -> Result<Self> {
        Ok(Self {
            id: id.to_string(),
            base_url: base_url.trim_end_matches('/').to_string(),
            key: api_key_for(id, pc),
            headers: pc.headers.clone(),
            query: pc.query.clone(),
            default_model: pc.default_model.clone(),
            models: pc.models.clone(),
            key_header: pc.api_key_header.clone(),
            client: http_client()?,
        })
    }

    fn endpoint(&self) -> String {
        if self.base_url.ends_with("/responses") {
            self.base_url.clone()
        } else {
            format!("{}/responses", self.base_url)
        }
    }

    fn build_request(&self, req: &ChatRequest) -> Result<reqwest::RequestBuilder> {
        let key = self.key.as_ref().ok_or_else(|| {
            HadalError::Config(format!("provider '{}' has no token set", self.id))
        })?;
        let (instructions, input) = to_responses_input(&req.messages)?;
        let mut body = json!({
            "model": req.model,
            "input": input,
            "stream": true,
            "store": false,
        });
        if !instructions.is_empty() {
            body["instructions"] = json!(instructions);
        }
        // ChatGPT plan usage rejects sampling and output-length fields.
        let plan = self.id == "chatgpt";
        let temperature = req
            .temperature
            .filter(|_| !plan && !is_openai_reasoning(&req.model));
        if let Some(t) = temperature {
            body["temperature"] = json!(t);
        }
        if let Some(m) = req.max_tokens.filter(|_| !plan) {
            body["max_output_tokens"] = json!(m);
        }
        if let Some(effort) = req.reasoning_effort.and_then(|e| e.openai()) {
            body["reasoning"] = json!({"effort": effort});
        }
        if !req.tools.is_empty() {
            body["tools"] = json!(
                req.tools
                    .iter()
                    .map(|t| json!({
                        "type": "function",
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }))
                    .collect::<Vec<_>>()
            );
            body["tool_choice"] = json!("auto");
        }

        let mut rb = self
            .client
            .post(self.endpoint())
            .header("content-type", "application/json")
            .query(&self.query)
            .json(&body);
        if self.key_header.is_empty() {
            rb = rb.bearer_auth(key);
        } else {
            rb = rb.header(&self.key_header, key);
        }
        // ChatGPT's Codex backend is stricter than api.openai.com; these are
        // the headers the Codex client sends. Callers can override them.
        if self.base_url.contains("chatgpt.com") {
            rb = rb
                .header("originator", "hadal")
                .header("OpenAI-Beta", "responses=experimental");
            if !self
                .headers
                .keys()
                .any(|k| k.eq_ignore_ascii_case("chatgpt-account-id"))
            {
                if let Some(account) = chatgpt_account_id(key) {
                    rb = rb.header("chatgpt-account-id", account);
                }
            }
        }
        for (k, v) in &self.headers {
            rb = rb.header(k, v);
        }
        Ok(rb)
    }
}

#[async_trait]
impl super::Provider for ResponsesProvider {
    fn id(&self) -> &str {
        &self.id
    }
    fn kind(&self) -> ProviderKind {
        ProviderKind::Responses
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
            .trim_end_matches("/responses");
        let mut rb = self
            .client
            .get(format!("{root}/models"))
            .header("content-type", "application/json")
            .query(&self.query);
        if self.key_header.is_empty() {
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
        // ChatGPT plan usage answers `{"models":[{slug, visibility}]}`.
        models.extend(
            value["models"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|r| r["visibility"] == "list")
                .filter_map(|r| r["slug"].as_str().map(str::to_string)),
        );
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
        let status = resp.status();
        let content_type = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(HadalError::Upstream {
                status: status.as_u16(),
                body: truncate(&text, 3000),
            });
        }

        let broken = |e: reqwest::Error| HadalError::Provider {
            provider: self.id.clone(),
            message: e.to_string(),
        };
        let mut stream = resp.bytes_stream();
        // A stream was asked for, but ChatGPT does not always label it as one,
        // so the body decides: a whole JSON reply starts with `{`.
        let mut start: Vec<u8> = Vec::new();
        while start.trim_ascii_start().is_empty() {
            let Some(chunk) = stream.next().await else {
                break;
            };
            start.extend_from_slice(&chunk.map_err(broken)?);
        }
        if start.trim_ascii_start().starts_with(b"{") {
            while let Some(chunk) = stream.next().await {
                start.extend_from_slice(&chunk.map_err(broken)?);
            }
            return parse_full(serde_json::from_slice(&start)?, &self.id);
        }
        let preview = truncate(&String::from_utf8_lossy(&start), 300);
        let mut start = Some(start);
        let mut recognised = false;

        let mut decoder = SseDecoder::new();
        let mut out = ChatOutcome {
            model: req.model.clone(),
            ..Default::default()
        };
        let mut tools: Vec<ToolAccum> = Vec::new();
        let mut by_item: HashMap<String, usize> = HashMap::new();

        let mut finished = false;
        loop {
            let next = match start.take() {
                Some(bytes) => Some(Ok(bytes.into())),
                None => stream.next().await,
            };
            let events = match next {
                Some(chunk) => decoder.push(&chunk.map_err(broken)?),
                None => {
                    finished = true;
                    decoder.finish().into_iter().collect()
                }
            };
            for event in events {
                let data = event.data;
                if data == "[DONE]" {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(&data) else {
                    continue;
                };
                let event = v.get("type").and_then(Value::as_str).unwrap_or("");
                recognised |= event == "error" || event.starts_with("response.");
                match event {
                    "response.output_text.delta" => {
                        if let Some(delta) = v.get("delta").and_then(Value::as_str) {
                            out.content.push_str(delta);
                            let _ = tx.send(ProviderEvent::TextDelta(delta.to_string())).await;
                        }
                    }
                    "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                        if let Some(delta) = v.get("delta").and_then(Value::as_str) {
                            out.reasoning.push_str(delta);
                            let _ = tx
                                .send(ProviderEvent::ReasoningDelta(delta.to_string()))
                                .await;
                        }
                    }
                    "response.output_item.added" => {
                        if let Some(item) = v.get("item") {
                            if item.get("type").and_then(Value::as_str) == Some("function_call") {
                                let id = item
                                    .get("id")
                                    .or_else(|| item.get("call_id"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                if !id.is_empty() && !by_item.contains_key(&id) {
                                    by_item.insert(id.clone(), tools.len());
                                    tools.push(ToolAccum {
                                        id: item
                                            .get("call_id")
                                            .and_then(Value::as_str)
                                            .unwrap_or(&id)
                                            .to_string(),
                                        name: item
                                            .get("name")
                                            .and_then(Value::as_str)
                                            .unwrap_or("")
                                            .to_string(),
                                        arguments: item
                                            .get("arguments")
                                            .and_then(Value::as_str)
                                            .unwrap_or("")
                                            .to_string(),
                                    });
                                }
                            }
                        }
                    }
                    "response.function_call_arguments.delta" => {
                        let id = v
                            .get("item_id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if let Some(idx) = by_item.get(&id).copied() {
                            if let Some(delta) = v.get("delta").and_then(Value::as_str) {
                                tools[idx].arguments.push_str(delta);
                            }
                        }
                    }
                    "response.function_call_arguments.done" => {
                        let id = v
                            .get("item_id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if let Some(idx) = by_item.get(&id).copied() {
                            if let Some(args) = v.get("arguments").and_then(Value::as_str) {
                                tools[idx].arguments = args.to_string();
                            }
                        }
                    }
                    "response.output_item.done" => {
                        if let Some(item) = v.get("item") {
                            if item.get("type").and_then(Value::as_str) == Some("function_call") {
                                let id = item
                                    .get("id")
                                    .or_else(|| item.get("call_id"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                if let Some(idx) = by_item.get(&id).copied() {
                                    if let Some(args) =
                                        item.get("arguments").and_then(Value::as_str)
                                    {
                                        tools[idx].arguments = args.to_string();
                                    }
                                    if let Some(name) = item.get("name").and_then(Value::as_str) {
                                        tools[idx].name = name.to_string();
                                    }
                                }
                            }
                        }
                    }
                    "response.completed" | "response.incomplete" => {
                        if let Some(response) = v.get("response") {
                            out.response_id = response
                                .get("id")
                                .and_then(Value::as_str)
                                .map(str::to_string);
                            out.usage = usage_from(response);
                            out.finish_reason = if response.get("status").and_then(Value::as_str)
                                == Some("incomplete")
                            {
                                "length".into()
                            } else {
                                "stop".into()
                            };
                        }
                    }
                    "response.failed" | "error" => {
                        let message = v
                            .get("response")
                            .and_then(|r| r.get("error"))
                            .and_then(|e| e.get("message"))
                            .or_else(|| v.get("message"))
                            .and_then(Value::as_str)
                            .unwrap_or("Responses API error");
                        return Err(HadalError::Provider {
                            provider: self.id.clone(),
                            message: message.to_string(),
                        });
                    }
                    _ => {}
                }
            }
            if finished {
                break;
            }
        }

        // Say what came back rather than show an empty reply.
        if !recognised {
            return Err(HadalError::Provider {
                provider: self.id.clone(),
                message: format!("unexpected reply ({content_type}): {preview}"),
            });
        }
        out.tool_calls = tools
            .into_iter()
            .filter(|t| !t.name.is_empty())
            .map(|t| ToolCall {
                id: t.id,
                name: t.name,
                arguments: if t.arguments.trim().is_empty() {
                    "{}".into()
                } else {
                    t.arguments
                },
            })
            .collect();
        if !out.tool_calls.is_empty() && out.finish_reason.is_empty() {
            out.finish_reason = "tool_calls".into();
        }
        if out.finish_reason.is_empty() {
            out.finish_reason = "stop".into();
        }
        Ok(out)
    }
}

struct ToolAccum {
    id: String,
    name: String,
    arguments: String,
}

/// Best-effort extraction of the ChatGPT account id from an unverified JWT.
/// The token has already been issued to the user; we only read a routing claim.
fn chatgpt_account_id(token: &str) -> Option<String> {
    use base64::Engine;
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    v.get("https://api.openai.com/auth")
        .and_then(|a| a.get("chatgpt_account_id"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn to_responses_input(messages: &[ChatMessage]) -> Result<(String, Vec<Value>)> {
    let mut instructions = Vec::new();
    let mut input = Vec::new();
    for m in messages {
        match m.role {
            Role::System => instructions.push(m.content.clone()),
            Role::User => {
                let mut parts: Vec<Value> = Vec::new();
                if !m.content.is_empty() {
                    parts.push(json!({"type": "input_text", "text": m.content}));
                }
                for a in &m.attachments {
                    parts.push(json!({
                        "type": "input_image",
                        "image_url": crate::attachment::data_url(a)?,
                    }));
                }
                input.push(json!({"role": "user", "content": parts}));
            }
            Role::Assistant => {
                if !m.content.is_empty() {
                    input.push(json!({
                        "role": "assistant",
                        "content": [{"type": "output_text", "text": m.content}],
                    }));
                }
                for tc in &m.tool_calls {
                    input.push(json!({
                        "type": "function_call",
                        "call_id": tc.id,
                        "name": tc.name,
                        "arguments": tc.arguments,
                    }));
                }
            }
            Role::Tool => {
                if let Some(call_id) = &m.tool_call_id {
                    input.push(json!({
                        "type": "function_call_output",
                        "call_id": call_id,
                        "output": m.content,
                    }));
                }
            }
        }
    }
    Ok((instructions.join("\n\n"), input))
}

fn usage_from(v: &Value) -> Usage {
    let details = v.get("usage").unwrap_or(v);
    Usage {
        input_tokens: details
            .get("input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        output_tokens: details
            .get("output_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        cached_tokens: details
            .get("input_tokens_details")
            .and_then(|d| d.get("cached_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
    }
}

fn parse_full(v: Value, id: &str) -> Result<ChatOutcome> {
    if let Some(error) = v.get("error") {
        return Err(HadalError::Provider {
            provider: id.to_string(),
            message: error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Responses API error")
                .to_string(),
        });
    }
    let mut out = ChatOutcome {
        response_id: v.get("id").and_then(Value::as_str).map(str::to_string),
        model: v
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        usage: usage_from(&v),
        ..Default::default()
    };
    for item in v
        .get("output")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        match item.get("type").and_then(Value::as_str) {
            Some("message") => {
                for part in item
                    .get("content")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                {
                    if let Some(text) = part.get("text").and_then(Value::as_str) {
                        out.content.push_str(text);
                    }
                }
            }
            Some("function_call") => {
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !name.is_empty() {
                    out.tool_calls.push(ToolCall {
                        id: item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        name,
                        arguments: item
                            .get("arguments")
                            .and_then(Value::as_str)
                            .unwrap_or("{}")
                            .to_string(),
                    });
                }
            }
            _ => {}
        }
    }
    out.finish_reason = if !out.tool_calls.is_empty() {
        "tool_calls".into()
    } else if v.get("status").and_then(Value::as_str) == Some("incomplete") {
        "length".into()
    } else {
        "stop".into()
    };
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ToolSpec;

    #[test]
    fn converts_history_to_responses_items() {
        let mut assistant = ChatMessage::assistant("calling");
        assistant.tool_calls.push(ToolCall {
            id: "call_1".into(),
            name: "read_file".into(),
            arguments: r#"{"path":"a.txt"}"#.into(),
        });
        let messages = vec![
            ChatMessage::system("be brief"),
            ChatMessage::user("read it"),
            assistant,
            ChatMessage::tool("call_1", "read_file", "contents"),
        ];
        let (instructions, input) = to_responses_input(&messages).unwrap();
        assert_eq!(instructions, "be brief");
        assert_eq!(input[0]["role"], "user");
        assert_eq!(input[1]["role"], "assistant");
        assert_eq!(input[2]["type"], "function_call");
        assert_eq!(input[2]["call_id"], "call_1");
        assert_eq!(input[3]["type"], "function_call_output");
        assert_eq!(input[3]["output"], "contents");
    }

    #[test]
    fn parses_full_text_and_tool_call() {
        let v = json!({
            "id": "resp_1",
            "model": "gpt-5.2-codex",
            "status": "completed",
            "output": [
                {"type":"message","content":[{"type":"output_text","text":"hello"}]},
                {"type":"function_call","call_id":"c1","name":"echo","arguments":"{\"text\":\"x\"}"}
            ],
            "usage": {"input_tokens": 12, "output_tokens": 7, "input_tokens_details": {"cached_tokens": 4}}
        });
        let out = parse_full(v, "test").unwrap();
        assert_eq!(out.content, "hello");
        assert_eq!(out.tool_calls.len(), 1);
        assert_eq!(out.tool_calls[0].id, "c1");
        assert_eq!(out.usage.input_tokens, 12);
        assert_eq!(out.usage.cached_tokens, 4);
        assert_eq!(out.finish_reason, "tool_calls");
    }

    #[test]
    fn extracts_chatgpt_account_id_from_jwt() {
        use base64::Engine;
        let payload = json!({
            "https://api.openai.com/auth": {"chatgpt_account_id": "acc_test"}
        });
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&payload).unwrap());
        let token = format!("header.{encoded}.signature");
        assert_eq!(chatgpt_account_id(&token).as_deref(), Some("acc_test"));
        assert!(chatgpt_account_id("not-a-jwt").is_none());
    }

    #[test]
    fn request_uses_top_level_function_tools() {
        let pc = ProviderConfig {
            kind: ProviderKind::Responses,
            base_url: "https://api.openai.com/v1".into(),
            api_key_env: "TEST_KEY".into(),
            api_key: Some("k".into()),
            ..Default::default()
        };
        let p = ResponsesProvider::new("t", &pc, pc.base_url.clone()).unwrap();
        let req = ChatRequest {
            model: "gpt-4.1".into(),
            messages: vec![ChatMessage::user("hi")],
            tools: vec![ToolSpec {
                name: "echo".into(),
                description: "echo".into(),
                parameters: json!({"type":"object","properties":{}}),
            }],
            temperature: None,
            max_tokens: Some(32),
            cache_hint: false,
            reasoning_effort: None,
            local_agent: None,
        };
        // build_request only builds; it must not fail before the HTTP call.
        assert!(p.build_request(&req).is_ok());
        assert!(p.endpoint().ends_with("/responses"));
    }

    #[test]
    fn chatgpt_plan_requests_omit_the_fields_it_rejects() {
        let pc = ProviderConfig {
            api_key: Some("token".into()),
            ..Default::default()
        };
        let body = |id: &str| {
            let provider = ResponsesProvider::new(id, &pc, "http://localhost/v1".into()).unwrap();
            let request = provider
                .build_request(&ChatRequest {
                    model: "some-model".into(),
                    messages: vec![ChatMessage::system("rules"), ChatMessage::user("hi")],
                    tools: Vec::new(),
                    temperature: Some(0.5),
                    max_tokens: Some(64),
                    cache_hint: false,
                    reasoning_effort: None,
                    local_agent: None,
                })
                .unwrap()
                .build()
                .unwrap();
            serde_json::from_slice::<Value>(request.body().unwrap().as_bytes().unwrap()).unwrap()
        };
        let plan = body("chatgpt");
        assert!(plan.get("temperature").is_none() && plan.get("max_output_tokens").is_none());
        assert_eq!(plan["store"], false);
        assert_eq!(plan["instructions"], "rules");
        assert_eq!(body("openai")["max_output_tokens"], 64);
    }
}
