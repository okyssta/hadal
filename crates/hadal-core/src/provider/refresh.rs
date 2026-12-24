use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::{Mutex, RwLock, mpsc};

use crate::config::{ProviderConfig, ProviderKind};
use crate::error::{HadalError, Result};
use crate::model::{ChatOutcome, ChatRequest, ProviderEvent};
use crate::provider::{Provider, build_inner};

/// Wraps a provider whose access token can expire. On the first HTTP 401 it
/// performs one refresh-token exchange, rebuilds the inner provider and retries
/// the same request once.
pub struct RefreshingProvider {
    id: String,
    kind: ProviderKind,
    base: String,
    models: Vec<String>,
    default_model: String,
    cfg: Mutex<ProviderConfig>,
    refresh_token: Mutex<Option<String>>,
    inner: RwLock<Arc<dyn Provider>>,
    refresh_lock: Mutex<()>,
}

impl RefreshingProvider {
    pub fn new(
        id: &str,
        pc: &ProviderConfig,
        base: String,
        inner: Arc<dyn Provider>,
    ) -> Result<Self> {
        let refresh_token = read_secret(&pc.refresh_token_env, &pc.refresh_token_file);
        Ok(Self {
            id: id.to_string(),
            kind: pc.kind,
            base,
            models: pc.models.clone(),
            default_model: pc.default_model.clone(),
            cfg: Mutex::new(pc.clone()),
            refresh_token: Mutex::new(refresh_token),
            inner: RwLock::new(inner),
            refresh_lock: Mutex::new(()),
        })
    }

    async fn refresh(&self) -> Result<()> {
        let cfg = self.cfg.lock().await.clone();
        if cfg.refresh_url.trim().is_empty() {
            return Err(HadalError::Config(format!(
                "provider '{}' returned 401 and has no refresh_url",
                self.id
            )));
        }
        let refresh = self.refresh_token.lock().await.clone().ok_or_else(|| {
            HadalError::Config(format!(
                "provider '{}' returned 401 and no refresh token is configured",
                self.id
            ))
        })?;
        let mut form = vec![
            ("grant_type".to_string(), "refresh_token".to_string()),
            ("refresh_token".to_string(), refresh),
        ];
        if !cfg.client_id.is_empty() {
            form.push(("client_id".to_string(), cfg.client_id.clone()));
        }
        if !cfg.client_secret_env.is_empty() {
            if let Ok(secret) = std::env::var(&cfg.client_secret_env) {
                if !secret.trim().is_empty() {
                    form.push(("client_secret".to_string(), secret));
                }
            }
        }
        let response = reqwest::Client::new()
            .post(&cfg.refresh_url)
            .form(&form)
            .send()
            .await
            .map_err(|e| HadalError::Provider {
                provider: self.id.clone(),
                message: format!("token refresh failed: {e}"),
            })?;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(HadalError::Upstream {
                status: status.as_u16(),
                body: format!("token refresh: {body}"),
            });
        }
        let parsed: Value = serde_json::from_str(&body).map_err(|e| HadalError::Provider {
            provider: self.id.clone(),
            message: format!("token refresh returned non-JSON: {e}"),
        })?;
        let access = parsed
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| HadalError::Provider {
                provider: self.id.clone(),
                message: "token refresh response has no access_token".into(),
            })?;
        let rotated = parsed
            .get("refresh_token")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string);

        let mut cfg = cfg;
        if !cfg.api_key_file.is_empty() {
            write_private(&expand(&cfg.api_key_file), access).await?;
        } else {
            cfg.api_key = Some(access.to_string());
            cfg.api_key_env.clear();
        }
        if let Some(token) = &rotated {
            *self.refresh_token.lock().await = Some(token.clone());
            if !cfg.refresh_token_file.is_empty() {
                write_private(&expand(&cfg.refresh_token_file), token).await?;
            }
        }
        let rebuilt = build_inner(&self.id, &cfg, &self.base)?;
        *self.inner.write().await = rebuilt;
        *self.cfg.lock().await = cfg;
        tracing::info!(provider = %self.id, "provider access token refreshed");
        Ok(())
    }
}

#[async_trait]
impl Provider for RefreshingProvider {
    fn id(&self) -> &str {
        &self.id
    }
    fn kind(&self) -> ProviderKind {
        self.kind
    }
    fn models(&self) -> Vec<String> {
        self.models.clone()
    }
    fn default_model(&self) -> String {
        self.default_model.clone()
    }
    async fn list_models(&self) -> Result<Vec<String>> {
        let provider = self.inner.read().await.clone();
        match provider.list_models().await {
            Err(HadalError::Upstream { status: 401, .. }) => {
                let _guard = self.refresh_lock.lock().await;
                self.refresh().await?;
                let provider = self.inner.read().await.clone();
                provider.list_models().await
            }
            other => other,
        }
    }
    async fn stream_chat(
        &self,
        req: ChatRequest,
        tx: mpsc::Sender<ProviderEvent>,
    ) -> Result<ChatOutcome> {
        let provider = self.inner.read().await.clone();
        match provider.stream_chat(req.clone(), tx.clone()).await {
            Err(HadalError::Upstream { status: 401, .. }) => {
                let _guard = self.refresh_lock.lock().await;
                self.refresh().await?;
                let provider = self.inner.read().await.clone();
                provider.stream_chat(req, tx).await
            }
            other => other,
        }
    }
}

fn read_secret(env_name: &str, file: &str) -> Option<String> {
    if !env_name.is_empty() {
        if let Ok(value) = std::env::var(env_name) {
            if !value.trim().is_empty() {
                return Some(value.trim().to_string());
            }
        }
    }
    if !file.is_empty() {
        let path = expand(file);
        if let Ok(value) = std::fs::read_to_string(path) {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn expand(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(path)
}

async fn write_private(path: &Path, value: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            tokio::fs::create_dir_all(parent).await?;
        }
    }
    let temp = path.with_extension("tmp");
    tokio::fs::write(&temp, value.as_bytes()).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600)).await?;
    }
    tokio::fs::rename(&temp, path).await?;
    Ok(())
}
