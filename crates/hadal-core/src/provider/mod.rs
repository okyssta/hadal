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
pub mod chatgpt;
pub mod claude_code;
pub mod gemini;
pub mod live;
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
    /// True for a backend that does its own file and shell work (the Claude
    /// Code CLI) instead of returning tool calls.
    fn runs_own_tools(&self) -> bool {
        false
    }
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
    /// The effective config this registry was built from. Kept so per-model
    /// metadata and custom endpoints survive a provider reload and so the TUI
    /// can resolve budgets without a second config read.
    config: std::sync::RwLock<Config>,
    /// Providers that actually hold credentials (or need none). Built
    /// providers stay in the registry without a key so `/models` can list
    /// them, but the UI must not call those "connected".
    ready: std::sync::RwLock<BTreeSet<String>>,
    /// Model lists fetched from the providers, persisted between runs.
    live: std::sync::RwLock<live::Cache>,
}

impl ProviderRegistry {
    pub fn from_providers(
        providers: std::collections::BTreeMap<String, Arc<dyn Provider>>,
    ) -> Self {
        let ready = providers.keys().cloned().collect();
        Self {
            providers: std::sync::RwLock::new(providers),
            config: std::sync::RwLock::new(Config::default()),
            ready: std::sync::RwLock::new(ready),
            live: Default::default(),
        }
    }

    /// Subagent settings, read at the start of each turn.
    pub fn delegation(&self) -> crate::config::DelegationConfig {
        self.config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .delegation
            .clone()
    }

    /// Replace the stored config (after the wizard saves a custom endpoint).
    pub fn set_config(&self, cfg: Config) {
        *self.config.write().unwrap_or_else(|e| e.into_inner()) = cfg;
    }

    pub fn config(&self) -> Config {
        self.config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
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
        // Read the private credential store once per registry load. Probing it
        // per provider cost hundreds of file reads on a cold start.
        let auth = crate::provider::load_auth_keys();
        let mut ready = BTreeSet::new();
        for (id, pc) in &cfg.providers {
            if !pc.enabled {
                continue;
            }
            let mut pc = pc.clone();
            if pc.api_key.is_none() {
                if let Some(key) = resolved_key(id, &pc, &auth) {
                    pc.api_key = Some(key);
                }
            }
            let p = build_provider(id, &pc)?;
            if usable(id, &pc) {
                ready.insert(id.clone());
            }
            providers.insert(id.clone(), p);
        }
        // Catalog providers (models.dev / OpenCode + CommandCode + Pi sets)
        // are added on demand: any catalog entry the user has credentials
        // for becomes usable without editing config.toml. Check credentials
        // before allocating its model list.
        for entry in catalog_data::CATALOG {
            if providers.contains_key(entry.id) {
                continue;
            }
            let local = catalog::is_local(entry.id);
            if !local && !env_ready(entry.key_env) && !auth.contains_key(entry.id) {
                continue;
            }
            let mut pc = catalog::catalog_provider_config(entry);
            if pc.api_key.is_none() {
                if let Some(key) = resolved_key(entry.id, &pc, &auth) {
                    pc.api_key = Some(key);
                }
            }
            if let Ok(p) = build_provider(entry.id, &pc) {
                providers.insert(entry.id.to_string(), p);
                ready.insert(entry.id.to_string());
            }
        }
        // Sign-in providers appear once signed in, even in an older config.
        for id in ACCOUNT_PROVIDERS {
            if providers.contains_key(id) || cfg.providers.contains_key(id) {
                continue;
            }
            let Some(pc) = catalog::catalog_provider_config_for(id) else {
                continue;
            };
            if usable(id, &pc) {
                providers.insert(id.to_string(), build_provider(id, &pc)?);
                ready.insert(id.to_string());
            }
        }
        Ok(Self {
            providers: std::sync::RwLock::new(providers),
            config: std::sync::RwLock::new(cfg.clone()),
            ready: std::sync::RwLock::new(ready),
            live: std::sync::RwLock::new(live::load_cache()),
        })
    }

    fn live_model(&self, provider: &str, model: &str) -> Option<live::LiveModel> {
        let cache = self.live.read().unwrap_or_else(|e| e.into_inner());
        cache
            .get(provider)?
            .models
            .iter()
            .find(|m| m.id == model)
            .cloned()
    }

    /// The models to offer for `id`: the fetched list when there is one,
    /// otherwise the configured and built-in names. A custom endpoint keeps
    /// exactly what the user chose for it.
    pub fn models_for(&self, id: &str) -> Vec<String> {
        let cfg = self.config.read().unwrap_or_else(|e| e.into_inner());
        let pc = cfg.providers.get(id);
        let custom = pc.is_some_and(|pc| pc.custom);
        let mut out: Vec<String> = Vec::new();
        if !custom {
            let cache = self.live.read().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = cache.get(id) {
                out.extend(entry.models.iter().map(|m| m.id.clone()));
            }
        }
        let fetched = !out.is_empty();
        let mut seen: BTreeSet<String> = out.iter().cloned().collect();
        let mut add = |out: &mut Vec<String>, model: &str| {
            if !model.is_empty() && seen.insert(model.to_string()) {
                out.push(model.to_string());
            }
        };
        if let Some(pc) = pc {
            if !fetched {
                pc.models.iter().for_each(|m| add(&mut out, m));
            }
            pc.model_map.keys().for_each(|m| add(&mut out, m));
        }
        if !fetched && !custom {
            if let Some(entry) = catalog::catalog_entry(id) {
                entry.models.iter().for_each(|m| add(&mut out, m));
            }
        }
        if out.is_empty() {
            if let Some(provider) = self.get(id) {
                provider.models().iter().for_each(|m| add(&mut out, m));
            }
        }
        out
    }

    /// Connected providers whose list is missing or older than `max_age_secs`.
    pub fn stale_models(&self, max_age_secs: u64) -> Vec<String> {
        let custom: BTreeSet<String> = self
            .config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .providers
            .iter()
            .filter(|(_, pc)| pc.custom)
            .map(|(id, _)| id.clone())
            .collect();
        let now = live::now();
        let cache = self.live.read().unwrap_or_else(|e| e.into_inner());
        self.ready_ids()
            .into_iter()
            // Claude Code takes aliases, which need no listing.
            .filter(|id| !custom.contains(id) && id != "claude-code")
            .filter(|id| {
                cache
                    .get(id)
                    .is_none_or(|e| now.saturating_sub(e.fetched_at) >= max_age_secs)
            })
            .collect()
    }

    /// Fetch current model lists for `ids` and save them. Returns, per
    /// provider, how many models it has now or why the fetch failed; a failed
    /// fetch keeps the previous list.
    pub async fn refresh_models(
        &self,
        ids: &[String],
    ) -> Vec<(String, std::result::Result<usize, String>)> {
        let listings = ids.iter().map(|id| {
            let provider = self.get(id);
            async move {
                match provider {
                    Some(p) => p.list_models().await.map_err(|e| e.to_string()),
                    None => Err("not configured".to_string()),
                }
            }
        });
        let (listings, dev) = tokio::join!(
            futures_util::future::join_all(listings),
            live::fetch_models_dev()
        );
        let mut report = Vec::new();
        let snapshot = {
            let mut cache = self.live.write().unwrap_or_else(|e| e.into_inner());
            for (id, listed) in ids.iter().zip(listings) {
                // Local servers serve what is installed; models.dev must not
                // invent entries for them.
                let entry = dev
                    .as_ref()
                    .filter(|_| !catalog::is_local(id))
                    .and_then(|d| d.get(live::dev_id(id)));
                let (listed, error) = match listed {
                    Ok(models) => (Some(models), None),
                    Err(error) => (None, Some(error)),
                };
                // A rejected key must be reported, not papered over.
                let rejected = error
                    .as_deref()
                    .is_some_and(|e| e.contains("401") || e.contains("403"));
                let models = if rejected {
                    Vec::new()
                } else {
                    live::merge(listed, entry)
                };
                if models.is_empty() {
                    report.push((
                        id.clone(),
                        Err(error.unwrap_or_else(|| "no usable models listed".into())),
                    ));
                    continue;
                }
                report.push((id.clone(), Ok(models.len())));
                cache.insert(
                    id.clone(),
                    live::ProviderModels {
                        fetched_at: live::now(),
                        models,
                    },
                );
            }
            cache.clone()
        };
        live::save_cache(&snapshot);
        report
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
        for id in guard.keys() {
            for m in self.models_for(id) {
                let meta = self.model_meta(id, &m);
                out.push(ModelInfo {
                    id: m,
                    provider: id.clone(),
                    context_window: meta.context_window,
                    supports_tools: meta.supports_tools.unwrap_or(true),
                    supports_vision: meta.supports_vision.unwrap_or(false),
                });
            }
        }
        out
    }

    /// Resolve one model's capabilities: the user's override wins, then cached
    /// detected metadata, then the catalog's context window. Unknown stays
    /// `None`; callers decide the labelled default.
    pub fn model_meta(&self, provider: &str, model: &str) -> ResolvedModel {
        let fetched = self.live_model(provider, model).unwrap_or_default();
        let cfg = self.config.read().unwrap_or_else(|e| e.into_inner());
        let entry = cfg
            .providers
            .get(provider)
            .and_then(|pc| pc.model_map.get(model));
        let (detected, overrides) = match entry {
            Some(e) => (e.detected.clone(), e.overrides.clone()),
            None => (Default::default(), Default::default()),
        };
        let catalog_window = catalog::catalog_entry(provider)
            .and_then(|e| {
                e.models
                    .iter()
                    .position(|m| *m == model)
                    .and_then(|i| e.context_windows.get(i).copied())
            })
            .filter(|w| *w > 0);
        let pick = |o: Option<u64>, d: Option<u64>, fallback: Option<u64>| o.or(d).or(fallback);
        ResolvedModel {
            context_window: pick(
                overrides.context_window,
                detected.context_window,
                fetched.context.or(catalog_window),
            ),
            max_output_tokens: pick_u32(overrides.max_output_tokens, detected.max_output_tokens),
            supports_tools: overrides
                .supports_tools
                .or(detected.supports_tools)
                .or(fetched.tools),
            supports_vision: overrides
                .supports_vision
                .or(detected.supports_vision)
                .or(fetched.vision),
            supports_effort: overrides
                .supports_effort
                .or(detected.supports_effort)
                .or(fetched.effort),
            detected,
            overrides,
        }
    }

    pub fn default_for(&self, provider: &str) -> Option<Arc<dyn Provider>> {
        self.get(provider)
    }

    /// Build one provider from `cfg` (custom entries included) and install it.
    pub fn install_from_config(&self, cfg: &Config, id: &str) -> Result<()> {
        let pc = cfg
            .providers
            .get(id)
            .cloned()
            .or_else(|| catalog::catalog_provider_config_for(id))
            .ok_or_else(|| HadalError::Config(format!("unknown provider '{id}'")))?;
        let auth = load_auth_keys();
        let mut pc = pc;
        if pc.api_key.is_none() {
            if let Some(key) = resolved_key(id, &pc, &auth) {
                pc.api_key = Some(key);
            }
        }
        let p = build_provider(id, &pc)?;
        let ready = usable(id, &pc);
        self.upsert(id, p, ready);
        self.set_config(cfg.clone());
        Ok(())
    }
}

/// One model's resolved capabilities. `detected` and `overrides` are kept for
/// the shared model editor ("512k · Set by you" with "Detected 128k").
#[derive(Debug, Clone, Default)]
pub struct ResolvedModel {
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u32>,
    pub supports_tools: Option<bool>,
    pub supports_vision: Option<bool>,
    pub supports_effort: Option<bool>,
    pub detected: crate::config::ModelCapabilities,
    pub overrides: crate::config::ModelCapabilities,
}

fn pick_u32(override_v: Option<u64>, detected: Option<u64>) -> Option<u32> {
    override_v
        .or(detected)
        .map(|v| v.min(u32::MAX as u64) as u32)
        .filter(|v| *v > 0)
}

pub fn build_provider(id: &str, pc: &ProviderConfig) -> Result<Arc<dyn Provider>> {
    let base = if pc.base_url.trim().is_empty() {
        catalog::preset_base_url(id).unwrap_or_default().to_string()
    } else {
        pc.base_url.clone()
    };
    match id {
        "chatgpt" if !pc.custom => {
            return Ok(Arc::new(chatgpt::ChatGptProvider::new(id, pc, &base)));
        }
        "claude-code" if !pc.custom => {
            return Ok(Arc::new(claude_code::ClaudeCodeProvider::new(id, pc)));
        }
        _ => {}
    }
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

/// Load the whole credential store once: provider id -> key. The file is
/// `<HADAL_HOME>/auth.json`; both `{"key": "..."}` entries and bare strings
/// are accepted, matching the old format.
pub(crate) fn load_auth_keys() -> BTreeMap<String, String> {
    let path = crate::config::hadal_home().join("auth.json");
    let Some(text) = std::fs::read_to_string(path).ok() else {
        return BTreeMap::new();
    };
    let Some(value) = serde_json::from_str::<serde_json::Value>(&text).ok() else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    if let Some(obj) = value.as_object() {
        for (id, entry) in obj {
            let key = entry
                .get("accounts")
                .and_then(|a| a.as_array())
                .and_then(|accounts| {
                    let active = entry.get("active").and_then(|v| v.as_str());
                    accounts.iter().find(|a| {
                        active
                            .map(|id| a.get("id").and_then(|v| v.as_str()) == Some(id))
                            .unwrap_or(false)
                    })
                })
                .and_then(|a| a.get("key"))
                .and_then(|k| k.as_str())
                .or_else(|| entry.get("key").and_then(|k| k.as_str()))
                .or_else(|| entry.as_str())
                .map(str::trim)
                .filter(|k| !k.is_empty());
            if let Some(key) = key {
                out.insert(id.clone(), key.to_string());
            }
        }
    }
    out
}

fn env_ready(name: &str) -> bool {
    !name.is_empty()
        && std::env::var(name)
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false)
}

/// Credential precedence: environment/config first, then the saved store.
fn resolved_key(id: &str, pc: &ProviderConfig, auth: &BTreeMap<String, String>) -> Option<String> {
    api_key(pc).or_else(|| auth.get(id).cloned())
}

pub(crate) fn auth_json_key(provider_id: &str) -> Option<String> {
    load_auth_keys().remove(provider_id)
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
    api_key_for(id, pc).is_some() || usable(id, pc)
}

/// `provider_ready` for a config whose stored key has already been filled in,
/// so loading the registry does not read the credential store once per entry.
/// Providers backed by an account sign-in instead of a pasted key.
pub const ACCOUNT_PROVIDERS: [&str; 2] = ["chatgpt", "claude-code"];

fn usable(id: &str, pc: &ProviderConfig) -> bool {
    if !pc.custom {
        match id {
            "chatgpt" => return crate::oauth::chatgpt_signed_in(),
            "claude-code" => return claude_code::binary().is_some(),
            _ => {}
        }
    }
    if catalog::is_local(id)
        || pc.auth_mode == crate::config::AuthMode::None
        || api_key(pc).is_some()
    {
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
            crate::config::home_dir().join(rest)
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
        // Per read, not for the whole reply: a long stream stays open.
        .read_timeout(std::time::Duration::from_secs(300))
        .user_agent(concat!("hadal/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| HadalError::Config(format!("http client: {e}")))
}

/// Retry only before any stream bytes are consumed.
/// OpenAI's reasoning models reject `temperature`, and on Chat Completions
/// `max_tokens`.
pub(crate) fn is_openai_reasoning(model: &str) -> bool {
    let id = model.rsplit('/').next().unwrap_or(model);
    ["gpt-5", "o1", "o3", "o4"]
        .iter()
        .any(|prefix| id.starts_with(prefix))
        && !id.contains("chat")
}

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
    #[ignore = "manual timing probe"]
    fn registry_load_cost() {
        let dir =
            std::env::temp_dir().join(format!("hadal-registry-bench-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let old_home = std::env::var_os("HADAL_HOME");
        // SAFETY: this test runs with --test-threads=1 and restores the value.
        unsafe {
            std::env::set_var("HADAL_HOME", &dir);
        }
        let cfg = Config::default();
        let iterations = 20;

        // Warm up both paths.
        let _ = ProviderRegistry::from_config(&cfg);
        for entry in catalog_data::CATALOG {
            let pc = catalog::catalog_provider_config(entry);
            let _ = crate::provider::api_key_for(entry.id, &pc);
        }

        let start = std::time::Instant::now();
        for _ in 0..iterations {
            for entry in catalog_data::CATALOG {
                let pc = catalog::catalog_provider_config(entry);
                let _ = crate::provider::api_key_for(entry.id, &pc);
            }
        }
        let old = start.elapsed().as_secs_f64() * 1000.0 / iterations as f64;

        let start = std::time::Instant::now();
        for _ in 0..iterations {
            let _ = ProviderRegistry::from_config(&cfg);
        }
        let new = start.elapsed().as_secs_f64() * 1000.0 / iterations as f64;

        match old_home {
            Some(v) => unsafe { std::env::set_var("HADAL_HOME", v) },
            None => unsafe { std::env::remove_var("HADAL_HOME") },
        }
        std::fs::remove_dir_all(&dir).ok();
        println!("registry load: old {old:.2} ms, new {new:.2} ms over {iterations} runs");
        assert!(new < old, "registry load did not get faster");
    }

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
        let open = ProviderConfig {
            auth_mode: crate::config::AuthMode::None,
            ..Default::default()
        };
        assert!(provider_ready("hadal-test-open-endpoint", &open));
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

#[cfg(test)]
mod meta_tests {
    use super::*;
    use crate::config::{ModelCapabilities, ModelEntry};

    #[test]
    fn overrides_win_over_detected_and_catalog() {
        let mut cfg = Config::default();
        let mut pc = ProviderConfig {
            base_url: "http://127.0.0.1:1234/v1".into(),
            ..Default::default()
        };
        pc.model_map.insert(
            "lab/code.1".into(),
            ModelEntry {
                manual: true,
                detected: ModelCapabilities {
                    context_window: Some(128_000),
                    supports_tools: Some(true),
                    ..Default::default()
                },
                overrides: ModelCapabilities {
                    context_window: Some(512_000),
                    supports_effort: Some(true),
                    ..Default::default()
                },
            },
        );
        cfg.providers.insert("desk".into(), pc.clone());
        let reg = ProviderRegistry::from_config(&cfg).unwrap();
        let meta = reg.model_meta("desk", "lab/code.1");
        assert_eq!(meta.context_window, Some(512_000));
        assert_eq!(meta.detected.context_window, Some(128_000));
        assert_eq!(meta.supports_tools, Some(true));
        assert_eq!(meta.supports_effort, Some(true));
        assert_eq!(meta.supports_vision, None);
    }

    #[test]
    fn unknown_stays_unknown() {
        let mut cfg = Config::default();
        cfg.providers.insert(
            "desk".into(),
            ProviderConfig {
                base_url: "http://127.0.0.1:1234/v1".into(),
                ..Default::default()
            },
        );
        let reg = ProviderRegistry::from_config(&cfg).unwrap();
        let meta = reg.model_meta("desk", "mystery-model");
        assert_eq!(meta.context_window, None);
        assert_eq!(meta.supports_effort, None);
        assert_eq!(meta.supports_tools, None);
    }
}
