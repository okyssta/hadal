//! ChatGPT plan usage: the Responses API with the access token from
//! "Sign in with ChatGPT", refreshed as it expires.

use async_trait::async_trait;
use tokio::sync::mpsc;

use crate::config::{ProviderConfig, ProviderKind};
use crate::error::{HadalError, Result};
use crate::model::{ChatOutcome, ChatRequest, ProviderEvent};
use crate::oauth::chatgpt_access_token;

use super::{Provider, responses::ResponsesProvider};

pub struct ChatGptProvider {
    id: String,
    base: String,
    cfg: ProviderConfig,
}

impl ChatGptProvider {
    pub fn new(id: &str, pc: &ProviderConfig, base: &str) -> Self {
        Self {
            id: id.to_string(),
            base: base.to_string(),
            cfg: pc.clone(),
        }
    }

    fn with_token(&self, token: &str) -> Result<ResponsesProvider> {
        let mut cfg = self.cfg.clone();
        cfg.api_key = Some(token.to_string());
        cfg.api_key_env.clear();
        ResponsesProvider::new(&self.id, &cfg, self.base.clone())
    }
}

#[async_trait]
impl Provider for ChatGptProvider {
    fn id(&self) -> &str {
        &self.id
    }
    fn kind(&self) -> ProviderKind {
        ProviderKind::Responses
    }
    fn models(&self) -> Vec<String> {
        self.cfg.models.clone()
    }
    fn default_model(&self) -> String {
        self.cfg.default_model.clone()
    }

    async fn list_models(&self) -> Result<Vec<String>> {
        let token = chatgpt_access_token(None).await?;
        match self.with_token(&token)?.list_models().await {
            Err(HadalError::Upstream { status: 401, .. }) => {
                let token = chatgpt_access_token(Some(&token)).await?;
                self.with_token(&token)?.list_models().await
            }
            other => other,
        }
    }

    async fn stream_chat(
        &self,
        req: ChatRequest,
        tx: mpsc::Sender<ProviderEvent>,
    ) -> Result<ChatOutcome> {
        let token = chatgpt_access_token(None).await?;
        match self
            .with_token(&token)?
            .stream_chat(req.clone(), tx.clone())
            .await
        {
            Err(HadalError::Upstream { status: 401, .. }) => {
                let token = chatgpt_access_token(Some(&token)).await?;
                self.with_token(&token)?.stream_chat(req, tx).await
            }
            other => other,
        }
    }
}
