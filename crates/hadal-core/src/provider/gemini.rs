use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::config::{ProviderConfig, ProviderKind};
use crate::error::{HadalError, Result};
use crate::model::{ChatMessage, ChatOutcome, ChatRequest, ProviderEvent, Role, ToolCall, Usage};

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
                    "parameters": t.parameters,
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
            .get(format!("{}/models", self.base_url))
            .query(&[("key", key)])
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
        models.truncate(200);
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
        let mut tool_index = 0usize;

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
                        if let Some(text) = p.get("text").and_then(Value::as_str) {
                            out.content.push_str(text);
                            let _ = tx.send(ProviderEvent::TextDelta(text.to_string())).await;
                        }
                        if let Some(fc) = p.get("functionCall") {
                            let name = fc
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
                            out.tool_calls.push(ToolCall {
                                id: format!("call_{tool_index}"),
                                name,
                                arguments: args.to_string(),
                            });
                            tool_index += 1;
                        }
                    }
                }
            }
            if finished {
                break;
            }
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
                    json!([{
                        "functionResponse": {
                            "name": m.name.clone().unwrap_or_else(|| "tool".into()),
                            "response": {"result": m.content}
                        }
                    }])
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
    Ok((system, contents))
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
