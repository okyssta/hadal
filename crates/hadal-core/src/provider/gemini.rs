use std::collections::HashSet;

use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::config::{ProviderConfig, ProviderKind};
use crate::error::{HadalError, Result};
use crate::model::{
    ChatMessage, ChatOutcome, ChatRequest, ProviderEvent, Replay, Role, ToolCall, Usage,
};

use super::sse::SseDecoder;
use super::{api_key_for, http_client, send_with_retry, truncate};

pub struct GeminiProvider {
    id: String,
    base_url: String,
    key: Option<String>,
    default_model: String,
    models: Vec<String>,
    client: reqwest::Client,
}

impl GeminiProvider {
    pub fn new(id: &str, pc: &ProviderConfig, base_url: String) -> Result<Self> {
        let base = if base_url.trim().is_empty() {
            "https://generativelanguage.googleapis.com/v1beta".to_string()
        } else {
            base_url
        };
        Ok(Self {
            id: id.to_string(),
            base_url: base.trim_end_matches('/').to_string(),
            key: api_key_for(id, pc),
            default_model: if pc.default_model.is_empty() {
                "gemini-2.5-flash".into()
            } else {
                pc.default_model.clone()
            },
            models: pc.models.clone(),
            client: http_client()?,
        })
    }

    fn build_request(&self, req: &ChatRequest) -> Result<reqwest::RequestBuilder> {
        let key = self.key.as_ref().ok_or_else(|| {
            HadalError::Config(format!("provider '{}' has no API key set", self.id))
        })?;
        let model = req.model.strip_prefix("models/").unwrap_or(&req.model);
        let url = format!(
            "{}/models/{}:streamGenerateContent?alt=sse",
            self.base_url, model
        );
        let (system, contents) = to_gemini_contents(&req.messages)?;
        let mut body = json!({"contents": contents});
        if !system.is_empty() {
            body["systemInstruction"] = json!({"parts": [{"text": system}]});
        }
        if !req.tools.is_empty() {
            body["tools"] = json!([{
                "functionDeclarations": req.tools.iter().map(|t| json!({
                    "name": t.name,
                    "description": t.description,
                    "parametersJsonSchema": t.parameters,
                })).collect::<Vec<_>>()
            }]);
        }
        let mut generation = json!({});
        if let Some(t) = req.temperature {
            generation["temperature"] = json!(t);
        }
        if let Some(m) = req.max_tokens {
            generation["maxOutputTokens"] = json!(m);
        }
        if let Some(effort) = req.reasoning_effort {
            if effort == crate::model::Effort::Off {
                generation["thinkingConfig"] = json!({"thinkingBudget": 0});
            } else if let Some(budget) = effort.budget() {
                generation["thinkingConfig"] = json!({"thinkingBudget": budget});
            }
        }
        if !generation.as_object().map(|o| o.is_empty()).unwrap_or(true) {
            body["generationConfig"] = generation;
        }
        Ok(self
            .client
            .post(url)
            .header("x-goog-api-key", key)
            .header("content-type", "application/json")
            .json(&body))
    }
}

#[async_trait]
impl super::Provider for GeminiProvider {
    fn id(&self) -> &str {
        &self.id
    }
    fn kind(&self) -> ProviderKind {
        ProviderKind::Gemini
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
        let resp = self
            .client
            .get(format!("{}/models?pageSize=1000", self.base_url))
            .header("x-goog-api-key", key)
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
        let mut models: Vec<String> = value["models"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|r| r["name"].as_str())
                    .map(|n| n.strip_prefix("models/").unwrap_or(n).to_string())
                    .collect()
            })
            .unwrap_or_default();
        models.sort();
        models.dedup();
        models.truncate(2000);
        if models.is_empty() {
            return Err(HadalError::Provider {
                provider: self.id.clone(),
                message: "models endpoint returned no names".into(),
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
        // The reply's parts as sent, to replay thought signatures.
        let mut replay: Vec<Value> = Vec::new();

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
                if let Some(err) = v.get("error") {
                    return Err(HadalError::Provider {
                        provider: self.id.clone(),
                        message: err.to_string(),
                    });
                }
                if let Some(u) = v.get("usageMetadata") {
                    out.usage = Usage {
                        input_tokens: u
                            .get("promptTokenCount")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                        output_tokens: u
                            .get("candidatesTokenCount")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                        cached_tokens: u
                            .get("cachedContentTokenCount")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                    };
                }
                let Some(cand) = v
                    .get("candidates")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                else {
                    continue;
                };
                if let Some(reason) = cand.get("finishReason").and_then(Value::as_str) {
                    out.finish_reason = reason.to_lowercase();
                }
                if let Some(parts) = cand.pointer("/content/parts").and_then(Value::as_array) {
                    for p in parts {
                        keep_part(&mut replay, p);
                        if let Some(text) = p.get("text").and_then(Value::as_str) {
                            if p.get("thought").and_then(Value::as_bool) == Some(true) {
                                out.reasoning.push_str(text);
                                let event = ProviderEvent::ReasoningDelta(text.to_string());
                                let _ = tx.send(event).await;
                            } else {
                                out.content.push_str(text);
                                let _ = tx.send(ProviderEvent::TextDelta(text.to_string())).await;
                            }
                        }
                        if let Some(fc) = p.get("functionCall") {
                            let name = fc
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
                            // Gemini often sends no id; one unique across steps
                            // keeps the reply replayable.
                            let id = fc
                                .get("id")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                                .unwrap_or_else(|| {
                                    format!("gemini_{}", uuid::Uuid::new_v4().simple())
                                });
                            out.tool_calls.push(ToolCall {
                                id,
                                name,
                                arguments: args.to_string(),
                            });
                        }
                    }
                }
            }
            if finished {
                break;
            }
        }
        let broken = matches!(
            out.finish_reason.as_str(),
            "malformed_function_call" | "unexpected_tool_call"
        );
        if broken && out.tool_calls.is_empty() && out.content.is_empty() {
            return Err(HadalError::Provider {
                provider: self.id.clone(),
                message: format!("the model produced no usable reply ({})", out.finish_reason),
            });
        }
        let signed = replay.iter().any(|p| p.get("thoughtSignature").is_some());
        if signed && !out.tool_calls.is_empty() {
            out.replay = Some(Replay::Gemini(replay));
        }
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

fn to_gemini_contents(history: &[ChatMessage]) -> Result<(String, Vec<Value>)> {
    let mut system = String::new();
    let mut contents: Vec<Value> = Vec::new();
    // Ids Gemini itself assigned, which its results have to echo.
    let mut own_ids: HashSet<&str> = HashSet::new();
    for m in history {
        match m.role {
            Role::System => {
                if !system.is_empty() {
                    system.push_str("\n\n");
                }
                system.push_str(&m.content);
            }
            Role::User | Role::Tool => {
                let parts = if m.role == Role::Tool {
                    let mut response = json!({
                        "name": m.name.clone().unwrap_or_else(|| "tool".into()),
                        "response": {"result": m.content}
                    });
                    let id = m.tool_call_id.as_deref();
                    if let Some(id) = id.filter(|id| own_ids.contains(id)) {
                        response["id"] = json!(id);
                    }
                    json!([{ "functionResponse": response }])
                } else {
                    let mut parts: Vec<Value> = Vec::new();
                    if !m.content.is_empty() {
                        parts.push(json!({"text": m.content}));
                    }
                    for a in &m.attachments {
                        parts.push(json!({
                            "inline_data": {
                                "mime_type": a.mime_type,
                                "data": crate::attachment::base64_standard(a)?,
                            }
                        }));
                    }
                    json!(parts)
                };
                push_parts(&mut contents, "user", parts);
            }
            Role::Assistant => {
                if let Some(Replay::Gemini(parts)) = &m.replay {
                    own_ids.extend(
                        parts
                            .iter()
                            .filter_map(|p| p.pointer("/functionCall/id"))
                            .filter_map(Value::as_str),
                    );
                    push_parts(&mut contents, "model", json!(parts));
                    continue;
                }
                let mut parts: Vec<Value> = Vec::new();
                if !m.content.is_empty() {
                    parts.push(json!({"text": m.content}));
                }
                for t in &m.tool_calls {
                    let args: Value = serde_json::from_str(&t.arguments).unwrap_or(json!({}));
                    parts.push(json!({"functionCall": {"name": t.name, "args": args}}));
                }
                push_parts(&mut contents, "model", json!(parts));
            }
        }
    }
    // Compaction can leave the kept history starting on a function call,
    // which has to follow a user turn.
    if contents.first().is_some_and(|c| c["role"] == "model") {
        contents.insert(
            0,
            json!({"role": "user", "parts": [{"text": "(continuing)"}]}),
        );
    }
    Ok((system, contents))
}

/// Keep a streamed part for replay. Plain text arrives in many pieces, which
/// are joined; signed parts stay exactly as received.
fn keep_part(parts: &mut Vec<Value>, part: &Value) {
    let plain = |p: &Value| {
        p.as_object()
            .is_some_and(|o| o.len() == 1 && o.contains_key("text"))
    };
    if plain(part) {
        if part["text"] == "" {
            return;
        }
        if let Some(last) = parts.last_mut().filter(|last| plain(last)) {
            let joined = format!(
                "{}{}",
                last["text"].as_str().unwrap_or_default(),
                part["text"].as_str().unwrap_or_default()
            );
            last["text"] = json!(joined);
            return;
        }
    }
    parts.push(part.clone());
}

fn push_parts(contents: &mut Vec<Value>, role: &str, parts: Value) {
    let parts_arr = parts.as_array().cloned().unwrap_or_default();
    if let Some(last) = contents.last_mut() {
        if last.get("role").and_then(Value::as_str) == Some(role) {
            if let Some(arr) = last.get_mut("parts").and_then(Value::as_array_mut) {
                arr.extend(parts_arr);
                return;
            }
        }
    }
    contents.push(json!({"role": role, "parts": parts_arr}));
}

#[cfg(test)]
mod effort_tests {
    use super::*;
    use crate::config::ProviderConfig;
    use crate::model::Effort;

    fn request(effort: Effort) -> ChatRequest {
        ChatRequest {
            model: "gemini-2.5-flash".into(),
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
    fn reasoning_effort_maps_to_thinking_config() {
        let pc = ProviderConfig {
            api_key: Some("k".into()),
            base_url: "https://generativelanguage.googleapis.com/v1beta".into(),
            ..Default::default()
        };
        let p = GeminiProvider::new("google", &pc, pc.base_url.clone()).unwrap();
        let req = p
            .build_request(&request(Effort::Medium))
            .unwrap()
            .build()
            .unwrap();
        let body = req.body().and_then(|b| b.as_bytes()).unwrap();
        let json: serde_json::Value = serde_json::from_slice(body).unwrap();
        assert_eq!(
            json["generationConfig"]["thinkingConfig"]["thinkingBudget"],
            4096
        );
    }
}
