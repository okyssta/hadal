use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::mpsc;

use crate::config::{Config, ProviderConfig, ProviderKind};
use crate::error::{HadalError, Result};
use crate::model::{ChatOutcome, ChatRequest, ModelInfo, ProviderEvent};

pub mod anthropic;
pub mod catalog;
pub mod catalog_data;
pub mod gemini;
pub mod openai;
pub mod refresh;
pub mod responses;
pub mod sse;

#[async_trait]
pub trait Provider: Send + Sync {
    fn id(&self) -> &str;
    fn kind(&self) -> ProviderKind;
    fn models(&self) -> Vec<String>;
    fn default_model(&self) -> String;
    /// Discover models from the provider's own models endpoint. The default
    /// falls back to the static config list for providers without discovery.
    async fn list_models(&self) -> Result<Vec<String>> {
        Ok(self.models())
    }
    /// Stream a completion. Text deltas arrive on `tx`; the returned outcome carries
    /// tool calls and usage. Implementations must keep the request prefix stable so
    /// provider-side prompt caches hit.
    async fn stream_chat(
        &self,
        req: ChatRequest,
        tx: mpsc::Sender<ProviderEvent>,
    ) -> Result<ChatOutcome>;
}

pub struct ProviderRegistry {
    providers: std::sync::RwLock<BTreeMap<String, Arc<dyn Provider>>>,
    /// Providers that actually hold credentials (or need none). Built
    /// providers stay in the registry without a key so `/models` can list
    /// them, but the UI must not call those "connected".
    ready: std::sync::RwLock<BTreeSet<String>>,
}

impl ProviderRegistry {
    pub fn from_providers(
        providers: std::collections::BTreeMap<String, Arc<dyn Provider>>,
    ) -> Self {
        let ready = providers.keys().cloned().collect();
        Self {
            providers: std::sync::RwLock::new(providers),
            ready: std::sync::RwLock::new(ready),
        }
    }

    /// Insert or replace one provider (e.g. after `hadal auth` writes a new
    /// credential). Takes effect on the next turn without a restart.
    /// `ready` says whether it currently has usable credentials.
    pub fn upsert(&self, id: &str, provider: Arc<dyn Provider>, ready: bool) {
        self.providers
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string(), provider);
        let mut r = self.ready.write().unwrap_or_else(|e| e.into_inner());
        if ready {
            r.insert(id.to_string());
        } else {
            r.remove(id);
        }
    }

    pub fn remove(&self, id: &str) {
        self.providers
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        self.ready
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }

    pub fn from_config(cfg: &Config) -> Result<Self> {
        let mut providers = BTreeMap::new();
        let mut ready = BTreeSet::new();
        for (id, pc) in &cfg.providers {
            if !pc.enabled {
                continue;
            }
            let p = build_provider(id, pc)?;
            if provider_ready(id, pc) {
                ready.insert(id.clone());
            }
            providers.insert(id.clone(), p);
        }
        // Catalog providers (models.dev / OpenCode + CommandCode + Pi sets)
        // are added on demand: any catalog entry the user has credentials
        // for becomes usable without editing config.toml.
        for entry in catalog_data::CATALOG {
            if providers.contains_key(entry.id) {
                continue;
            }
            let pc = catalog::catalog_provider_config(entry);
            if crate::provider::api_key_for(entry.id, &pc).is_none() && !catalog::is_local(entry.id)
            {
                continue;
            }
            if let Ok(p) = build_provider(entry.id, &pc) {
                providers.insert(entry.id.to_string(), p);
                ready.insert(entry.id.to_string());
            }
        }
        Ok(Self {
            providers: std::sync::RwLock::new(providers),
            ready: std::sync::RwLock::new(ready),
        })
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn Provider>> {
        self.providers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    pub fn ids(&self) -> Vec<String> {
        self.providers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect()
    }

    /// Ids whose credentials resolve right now. This is what the UI shows as
    /// "connected"; `ids()` includes keyless catalog entries for listing.
    pub fn ready_ids(&self) -> Vec<String> {
        self.ready
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    pub fn all_models(&self) -> Vec<ModelInfo> {
        let mut out = Vec::new();
        let guard = self.providers.read().unwrap_or_else(|e| e.into_inner());
        for (id, p) in guard.iter() {
            let cat = catalog::catalog_entry(id);
            for (i, m) in p.models().iter().enumerate() {
                let cw = cat
                    .and_then(|e| e.context_windows.get(i).copied())
                    .filter(|c| *c > 0);
                out.push(ModelInfo {
                    id: m.clone(),
                    provider: id.clone(),
                    context_window: cw,
                    supports_tools: true,
                    supports_vision: false,
                });
            }
        }
        out
    }

    pub fn default_for(&self, provider: &str) -> Option<Arc<dyn Provider>> {
        self.get(provider)
    }
}

pub fn build_provider(id: &str, pc: &ProviderConfig) -> Result<Arc<dyn Provider>> {
    let base = if pc.base_url.trim().is_empty() {
        catalog::preset_base_url(id).unwrap_or_default().to_string()
    } else {
        pc.base_url.clone()
    };
    let inner = build_inner(id, pc, &base)?;
    if pc.refresh_url.trim().is_empty() {
        return Ok(inner);
    }
    Ok(Arc::new(refresh::RefreshingProvider::new(
        id, pc, base, inner,
    )?))
}

pub(crate) fn build_inner(id: &str, pc: &ProviderConfig, base: &str) -> Result<Arc<dyn Provider>> {
    let base = base.to_string();
    match pc.kind {
        ProviderKind::Openai => Ok(Arc::new(openai::OpenAiProvider::new(id, pc, base)?)),
        ProviderKind::Anthropic => Ok(Arc::new(anthropic::AnthropicProvider::new(id, pc, base)?)),
        ProviderKind::Gemini => Ok(Arc::new(gemini::GeminiProvider::new(id, pc, base)?)),
        ProviderKind::Responses => Ok(Arc::new(responses::ResponsesProvider::new(id, pc, base)?)),
    }
}

/// OpenCode/Pi-style credential store: `$HADAL_HOME/auth.json` (normally
/// `~/.hadal/auth.json`) maps provider id to {"key": "..."} (or a bare
/// string). Written by `hadal auth <provider>` and the TUI's `/connect`.
pub(crate) fn auth_json_key(provider_id: &str) -> Option<String> {
    let path = crate::config::hadal_home().join("auth.json");
    let text = std::fs::read_to_string(path).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let entry = v.get(provider_id)?;
    if let Some(k) = entry.get("key").and_then(|k| k.as_str()) {
        if !k.trim().is_empty() {
            return Some(k.trim().to_string());
        }
    }
    if let Some(k) = entry.as_str() {
        if !k.trim().is_empty() {
            return Some(k.trim().to_string());
        }
    }
    None
}

pub(crate) fn api_key_for(provider_id: &str, pc: &ProviderConfig) -> Option<String> {
    if let Some(v) = api_key(pc) {
        return Some(v);
    }
    auth_json_key(provider_id)
}

/// Whether a provider can make a request now: key present (env, config,
/// key file, auth.json), local server, or a refreshable OAuth token.
pub fn provider_ready(id: &str, pc: &ProviderConfig) -> bool {
    if catalog::is_local(id) || api_key_for(id, pc).is_some() {
        return true;
    }
    if !pc.refresh_url.trim().is_empty() {
        let env_ok = !pc.refresh_token_env.is_empty()
            && std::env::var(&pc.refresh_token_env)
                .map(|v| !v.trim().is_empty())
                .unwrap_or(false);
        let file_ok = !pc.refresh_token_file.trim().is_empty()
            && crate::config::expand_tilde(&pc.refresh_token_file).exists();
        if env_ok || file_ok {
            return true;
        }
    }
    false
}

pub(crate) fn api_key(pc: &ProviderConfig) -> Option<String> {
    if !pc.api_key_env.is_empty() {
        if let Ok(v) = std::env::var(&pc.api_key_env) {
            if !v.trim().is_empty() {
                return Some(v);
            }
        }
    }
    if let Some(v) = &pc.api_key {
        if !v.trim().is_empty() {
            return Some(v.clone());
        }
    }
    if !pc.api_key_file.trim().is_empty() {
        let expanded = if let Some(rest) = pc.api_key_file.strip_prefix("~/") {
            std::env::var("HOME")
                .map(|h| std::path::PathBuf::from(h).join(rest))
                .unwrap_or_else(|_| std::path::PathBuf::from(&pc.api_key_file))
        } else {
            std::path::PathBuf::from(&pc.api_key_file)
        };
        if pc.api_key_file.ends_with("auth.json") {
            // Multi-provider store: the per-provider key lives under our id;
            // resolved by api_key_for, so skip the whole-file read here.
        } else if let Ok(v) = std::fs::read_to_string(&expanded) {
            let v = v.trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

pub(crate) fn http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .pool_max_idle_per_host(16)
        .tcp_keepalive(std::time::Duration::from_secs(45))
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(600))
        .user_agent(concat!("hadal/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| HadalError::Config(format!("http client: {e}")))
}

/// Retry only before any stream bytes are consumed.
pub(crate) async fn send_with_retry<F>(build: F, provider: &str) -> Result<reqwest::Response>
where
    F: Fn() -> Result<reqwest::RequestBuilder>,
{
    let mut delay = Duration::from_millis(400);
    let mut last: Option<HadalError> = None;
    for attempt in 0..3 {
        let mut sleep_for = delay;
        let resp = match build() {
            Ok(rb) => rb.send().await,
            Err(e) => return Err(e),
        };
        match resp {
            Ok(r) if r.status().is_success() => return Ok(r),
            Ok(r) => {
                let status = r.status();
                sleep_for = retry_delay(r.headers(), delay);
                let body = r.text().await.unwrap_or_default();
                let err = HadalError::Upstream {
                    status: status.as_u16(),
                    body: truncate(&body, 2000),
                };
                if status.as_u16() == 429 || status.is_server_error() {
                    last = Some(err);
                } else {
                    return Err(err);
                }
            }
            Err(e) => {
                last = Some(HadalError::Provider {
                    provider: provider.to_string(),
                    message: e.to_string(),
                });
            }
        }
        if attempt < 2 {
            tokio::time::sleep(sleep_for).await;
            delay *= 2;
        }
    }
    Err(last.unwrap_or_else(|| HadalError::Provider {
        provider: provider.to_string(),
        message: "request failed".into(),
    }))
}

/// Honor a numeric `Retry-After` header (seconds), bounded so a provider cannot
/// stall a turn indefinitely. Invalid or absent headers use the backoff delay.
fn retry_delay(headers: &reqwest::header::HeaderMap, fallback: Duration) -> Duration {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(|secs| Duration::from_secs(secs.min(30)))
        .unwrap_or(fallback)
}

pub(crate) fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        let mut end = max;
        while !s.is_char_boundary(end) && end > 0 {
            end -= 1;
        }
        format!("{}…", &s[..end])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_requires_credentials() {
        let keyless = ProviderConfig::default();
        assert!(!provider_ready("hadal-test-keyless-provider", &keyless));
        let keyed = ProviderConfig {
            api_key: Some("x".into()),
            ..Default::default()
        };
        assert!(provider_ready("hadal-test-keyed-provider", &keyed));
        assert!(
            provider_ready("ollama", &keyless),
            "local servers need no key"
        );
    }

    #[test]
    fn reads_key_from_a_file() {
        let path = std::env::temp_dir().join(format!("hadal-key-{}", uuid::Uuid::new_v4()));
        std::fs::write(&path, "file-secret\n").unwrap();
        let pc = ProviderConfig {
            api_key_file: path.to_string_lossy().to_string(),
            ..Default::default()
        };
        assert_eq!(api_key(&pc).as_deref(), Some("file-secret"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn env_wins_over_file() {
        let path = std::env::temp_dir().join(format!("hadal-key-{}", uuid::Uuid::new_v4()));
        std::fs::write(&path, "file-secret\n").unwrap();
        let var = format!("HADAL_TEST_KEY_{}", uuid::Uuid::new_v4().simple());
        // Safety: the variable name is unique to this test process.
        unsafe { std::env::set_var(&var, "env-secret") };
        let pc = ProviderConfig {
            api_key_env: var.clone(),
            api_key_file: path.to_string_lossy().to_string(),
            ..Default::default()
        };
        assert_eq!(api_key(&pc).as_deref(), Some("env-secret"));
        unsafe { std::env::remove_var(&var) };
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn retry_after_header_is_bounded() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::RETRY_AFTER,
            reqwest::header::HeaderValue::from_static("2"),
        );
        assert_eq!(
            retry_delay(&headers, Duration::from_millis(400)),
            Duration::from_secs(2)
        );
        headers.insert(
            reqwest::header::RETRY_AFTER,
            reqwest::header::HeaderValue::from_static("999"),
        );
        assert_eq!(
            retry_delay(&headers, Duration::from_millis(400)),
            Duration::from_secs(30)
        );
        headers.insert(
            reqwest::header::RETRY_AFTER,
            reqwest::header::HeaderValue::from_static("not-a-number"),
        );
        assert_eq!(
            retry_delay(&headers, Duration::from_millis(400)),
            Duration::from_millis(400)
        );
    }
}
