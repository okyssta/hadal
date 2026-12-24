//! Live model discovery.
//!
//! The provider's own `/models` endpoint says which ids this account can use;
//! models.dev adds context sizes, capabilities and release dates. Results are
//! cached in `~/.hadal/models.json`, so the picker opens instantly and nothing
//! touches the network at startup.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const MODELS_DEV_URL: &str = "https://models.dev/api.json";
const MAX_MODELS: usize = 2000;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LiveModel {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<bool>,
    /// `YYYY-MM-DD`, empty when unknown.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub released: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProviderModels {
    /// Unix seconds.
    pub fetched_at: u64,
    pub models: Vec<LiveModel>,
}

pub type Cache = BTreeMap<String, ProviderModels>;

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn cache_path() -> PathBuf {
    crate::config::hadal_home().join("models.json")
}

pub fn load_cache() -> Cache {
    std::fs::read(cache_path())
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn save_cache(cache: &Cache) {
    let Ok(bytes) = serde_json::to_vec(cache) else {
        return;
    };
    if let Err(error) = crate::config::write_atomic(&cache_path(), &bytes) {
        tracing::warn!(%error, "could not save the model list cache");
    }
}

// Only the fields used here; serde skips the rest of the multi-megabyte file
// without allocating for it.
#[derive(Debug, Default, Deserialize)]
pub struct DevProvider {
    #[serde(default)]
    pub models: HashMap<String, DevModel>,
}

#[derive(Debug, Default, Deserialize)]
pub struct DevModel {
    tool_call: Option<bool>,
    reasoning: Option<bool>,
    release_date: Option<String>,
    status: Option<String>,
    limit: Option<DevLimit>,
    modalities: Option<DevModalities>,
}

#[derive(Debug, Default, Deserialize)]
struct DevLimit {
    context: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
struct DevModalities {
    #[serde(default)]
    input: Vec<String>,
    #[serde(default)]
    output: Vec<String>,
}

impl DevModel {
    /// Embedding, speech and image models cannot drive a coding agent.
    fn can_chat_with_tools(&self) -> bool {
        self.tool_call != Some(false)
            && self
                .modalities
                .as_ref()
                .is_none_or(|m| m.output.is_empty() || m.output.iter().any(|o| o == "text"))
    }

    fn to_live(&self, id: &str) -> LiveModel {
        LiveModel {
            id: id.to_string(),
            context: self
                .limit
                .as_ref()
                .and_then(|l| l.context)
                .filter(|c| *c > 0),
            tools: self.tool_call,
            vision: self
                .modalities
                .as_ref()
                .map(|m| m.input.iter().any(|i| i == "image")),
            effort: self.reasoning,
            released: self.release_date.clone().unwrap_or_default(),
        }
    }
}

/// Fetch the models.dev catalog. `HADAL_MODELS_DEV_URL` points it somewhere
/// else; `off` disables it.
pub async fn fetch_models_dev() -> Option<HashMap<String, DevProvider>> {
    let url = std::env::var("HADAL_MODELS_DEV_URL").unwrap_or_else(|_| MODELS_DEV_URL.into());
    if url.eq_ignore_ascii_case("off") {
        return None;
    }
    let response = super::http_client()
        .ok()?
        .get(url)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let bytes = response.bytes().await.ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Provider ids that models.dev spells differently.
pub fn dev_id(provider: &str) -> &str {
    match provider {
        "together" => "togetherai",
        "fireworks" => "fireworks-ai",
        "github" => "github-models",
        "kimi" => "moonshotai",
        "kimi-coding" => "kimi-for-coding",
        "qwen" | "qwen-oauth" => "alibaba",
        "novita" => "novita-ai",
        "openai-responses" | "openai-codex" | "chatgpt" => "openai",
        "claude-oauth" | "claude-code" => "anthropic",
        "opencode-zen" => "opencode",
        "commandcode-anthropic" => "commandcode",
        "kilocode" => "kilo",
        "ai-gateway" => "vercel",
        "gmi" => "gmicloud",
        other => other,
    }
}

fn looks_non_chat(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    [
        "embedding",
        "embed-",
        "whisper",
        "tts",
        "dall-e",
        "moderation",
        "rerank",
        "transcribe",
        "realtime",
        "imagen",
        "veo-",
        "sora",
        "gpt-image",
    ]
    .iter()
    .any(|needle| id.contains(needle))
}

/// Combine what the provider listed with what models.dev knows. Without a
/// listing (no such endpoint, or it failed) models.dev stands in.
pub fn merge(listed: Option<Vec<String>>, dev: Option<&DevProvider>) -> Vec<LiveModel> {
    let mut out: Vec<LiveModel> = Vec::new();
    match listed {
        Some(ids) => {
            let mut seen = BTreeSet::new();
            for id in ids {
                if id.is_empty() || !seen.insert(id.clone()) {
                    continue;
                }
                match dev.and_then(|d| d.models.get(&id)) {
                    Some(model) if !model.can_chat_with_tools() => {}
                    Some(model) => out.push(model.to_live(&id)),
                    None if looks_non_chat(&id) => {}
                    None => out.push(LiveModel {
                        id,
                        ..Default::default()
                    }),
                }
            }
        }
        None => {
            for (id, model) in dev.into_iter().flat_map(|d| &d.models) {
                if model.can_chat_with_tools() && model.status.as_deref() != Some("deprecated") {
                    out.push(model.to_live(id));
                }
            }
        }
    }
    // Newest first; undated ids follow in name order.
    out.sort_by(|a, b| b.released.cmp(&a.released).then_with(|| a.id.cmp(&b.id)));
    out.truncate(MAX_MODELS);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev() -> DevProvider {
        serde_json::from_str(
            r#"{"id":"x","models":{
              "old":{"tool_call":true,"release_date":"2025-01-01","limit":{"context":1000}},
              "new":{"tool_call":true,"release_date":"2026-06-01","reasoning":true,
                     "modalities":{"input":["text","image"],"output":["text"]}},
              "embed":{"tool_call":false,"release_date":"2026-07-01"},
              "gone":{"tool_call":true,"release_date":"2024-01-01","status":"deprecated"}}}"#,
        )
        .unwrap()
    }

    #[test]
    fn listed_models_are_enriched_filtered_and_newest_first() {
        let listed = ["old", "new", "embed", "brand-new", "whisper-9", "new"]
            .map(String::from)
            .to_vec();
        let models = merge(Some(listed), Some(&dev()));
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["new", "old", "brand-new"]);
        assert_eq!(models[0].vision, Some(true));
        assert_eq!(models[0].effort, Some(true));
        assert_eq!(models[1].context, Some(1000));
    }

    #[test]
    fn models_dev_stands_in_when_the_provider_cannot_list() {
        let ids: Vec<String> = merge(None, Some(&dev()))
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(ids, ["new", "old"]);
        assert!(merge(None, None).is_empty());
    }
}
