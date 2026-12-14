use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;

use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use hadal_core::agent::ApprovalDecision;
use hadal_core::config::BotConfig;
use hadal_core::error::HadalError;
use hadal_core::memory::MemoryAccess;
use hadal_core::provider::build_provider;
use hadal_core::store::ConversationStore;

use crate::{generate_pairing_code, generate_token, hash_token, AppState, Auth};

pub struct ApiError(pub HadalError);

impl From<HadalError> for ApiError {
    fn from(e: HadalError) -> Self {
        Self(e)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> axum::response::Response {
        let status = match &self.0 {
            HadalError::SessionNotFound(_) => StatusCode::NOT_FOUND,
            HadalError::Config(_) => StatusCode::BAD_REQUEST,
            HadalError::ApprovalDenied(_) => StatusCode::FORBIDDEN,
            HadalError::RateLimited(_) => StatusCode::TOO_MANY_REQUESTS,
            HadalError::Upstream { status, .. } => {
                StatusCode::from_u16(*status).unwrap_or(StatusCode::BAD_GATEWAY)
            }
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (status, Json(json!({"error": self.0.to_string()}))).into_response()
    }
}

pub async fn health(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "server": state.server_name,
        "uptime_secs": state.started.elapsed().as_secs(),
        "pairing_required": !state.config.server.trust_loopback,
    }))
}

#[derive(Deserialize)]
pub struct PairRequest {
    pub code: String,
    #[serde(default)]
    pub name: String,
}

fn normalize_code(code: &str) -> String {
    code.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn codes_equal(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

fn title_from_prompt(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    if line.is_empty() {
        return "New chat".into();
    }
    let title: String = line.chars().take(60).collect();
    if title.trim().is_empty() {
        "New chat".into()
    } else {
        title
    }
}

pub async fn pair(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<PairRequest>,
) -> Result<Json<Value>, ApiError> {
    if !state.pair_limiter.allow(addr.ip()) {
        return Err(ApiError(HadalError::RateLimited(
            "too many pairing attempts; retry in a minute".into(),
        )));
    }
    let supplied = normalize_code(&req.code);
    let expected = normalize_code(&state.pairing_code.read().await);
    if !codes_equal(&supplied, &expected) {
        tracing::warn!(client = %addr.ip(), "rejected pairing attempt");
        return Err(ApiError(HadalError::Config(
            "pairing code is wrong or expired".into(),
        )));
    }
    state.pair_limiter.clear(addr.ip());
    // Consume the code immediately so one leaked code cannot enroll a second
    // device. The replacement is written to the service log.
    let next_code = generate_pairing_code();
    *state.pairing_code.write().await = next_code.clone();
    tracing::warn!(pairing_code = %next_code, "pairing code rotated after use");
    let token = generate_token();
    let name = if req.name.trim().is_empty() {
        headers
            .get("user-agent")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.chars().take(60).collect::<String>())
            .unwrap_or_else(|| "device".into())
    } else {
        req.name.chars().take(60).collect()
    };
    let device_id = state.store.add_device(&name, &hash_token(&token)).await?;
    Ok(Json(json!({
        "token": token,
        "device_id": device_id,
        "server": state.server_name,
        "version": env!("CARGO_PKG_VERSION"),
    })))
}

pub async fn list_sessions(
    State(state): State<AppState>,
    _auth: Auth,
) -> Result<Json<Value>, ApiError> {
    let sessions = state.store.list_sessions(100).await?;
    Ok(Json(json!({ "sessions": sessions })))
}

#[derive(Deserialize, Default)]
pub struct CreateSession {
    #[serde(default)]
    pub title: String,
    /// Optional bot profile id from config.toml.
    #[serde(default)]
    pub bot_id: Option<String>,
    /// Optional provider override. Must name a configured, enabled provider.
    #[serde(default)]
    pub provider: Option<String>,
    /// Optional model override; defaults to the provider's default model.
    #[serde(default)]
    pub model: Option<String>,
}

fn resolve_route(
    state: &AppState,
    provider: Option<&str>,
    model: Option<&str>,
) -> Result<(String, String), HadalError> {
    let provider = provider.map(str::trim).filter(|p| !p.is_empty());
    let model = model.map(str::trim).filter(|m| !m.is_empty());
    let Some(provider) = provider else {
        if model.is_some() {
            return Err(HadalError::Config(
                "provider is required when model is set".into(),
            ));
        }
        return state.config.resolve_model(&state.config.agent.default_model);
    };
    let cfg = state
        .config
        .providers
        .get(provider)
        .ok_or_else(|| HadalError::Config(format!("unknown provider '{provider}'")))?;
    if !cfg.enabled {
        return Err(HadalError::Config(format!("provider '{provider}' is disabled")));
    }
    let model = model
        .map(str::to_string)
        .unwrap_or_else(|| cfg.default_model.clone());
    if model.is_empty() {
        return Err(HadalError::Config(format!(
            "provider '{provider}' has no default model; choose one explicitly"
        )));
    }
    Ok((provider.to_string(), model))
}

pub async fn create_session_handler(
    State(state): State<AppState>,
    _auth: Auth,
    Json(req): Json<CreateSession>,
) -> Result<Json<Value>, ApiError> {
    let bot = match req.bot_id.as_deref() {
        Some(id) => {
            let bots = state.bots.read().await;
            Some(
                bots.iter()
                    .find(|b| b.id == id)
                    .cloned()
                    .ok_or_else(|| HadalError::Config(format!("unknown bot '{id}'")))?,
            )
        }
        None => None,
    };
    let title = if req.title.trim().is_empty() {
        bot.as_ref()
            .map(|b| format!("{} chat", b.name))
            .unwrap_or_else(|| "New chat".into())
    } else {
        req.title.trim().to_string()
    };

    let (provider, model) = match bot.as_ref() {
        Some(b) if !b.provider.is_empty() => {
            let model = if b.model.is_empty() {
                state
                    .config
                    .providers
                    .get(&b.provider)
                    .map(|p| p.default_model.clone())
                    .unwrap_or_else(|| "default".into())
            } else {
                b.model.clone()
            };
            (b.provider.clone(), model)
        }
        _ => resolve_route(&state, req.provider.as_deref(), req.model.as_deref())?,
    };
    let s = state
        .agent
        .create_session_for(
            &title,
            &provider,
            &model,
            bot.as_ref().map(|b| b.system_extra.as_str()).unwrap_or(""),
            bot.as_ref()
                .map(|b| b.allowed_tools.as_slice())
                .unwrap_or(&[]),
        )
        .await?;
    Ok(Json(json!(s)))
}

pub async fn stats(
    State(state): State<AppState>,
    _auth: Auth,
) -> Result<Json<Value>, ApiError> {
    let s = state.store.stats().await?;
    Ok(Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "uptime_secs": state.started.elapsed().as_secs(),
        "rss_bytes": rss_bytes(),
        "sessions": s.sessions,
        "messages": s.messages,
        "memories": s.memories,
        "devices": s.devices,
        "input_tokens": s.input_tokens,
        "output_tokens": s.output_tokens,
        "providers": state.config.providers.values().filter(|p| p.enabled).count(),
        "bots": state.config.bots.len(),
    })))
}

fn rss_bytes() -> u64 {
    let Ok(text) = std::fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            if let Some(kb) = rest.split_whitespace().next() {
                return kb.parse::<u64>().unwrap_or(0) * 1024;
            }
        }
    }
    0
}

pub async fn bots(State(state): State<AppState>, _auth: Auth) -> Json<Value> {
    let list = state.bots.read().await.clone();
    let bots: Vec<Value> = list
        .iter()
        .map(|b| {
            let provider = if b.provider.is_empty() {
                state
                    .config
                    .resolve_model(&state.config.agent.default_model)
                    .map(|(p, _)| p)
                    .unwrap_or_default()
            } else {
                b.provider.clone()
            };
            let model = if b.model.is_empty() {
                state
                    .config
                    .providers
                    .get(&provider)
                    .map(|p| p.default_model.clone())
                    .unwrap_or_default()
            } else {
                b.model.clone()
            };
            json!({
                "id": b.id,
                "name": b.name,
                "emoji": b.emoji,
                "description": b.description,
                "system_extra": b.system_extra,
                "allowed_tools": b.allowed_tools,
                "provider": provider,
                "model": model,
            })
        })
        .collect();
    Json(json!({ "bots": bots }))
}

#[derive(Deserialize)]
pub struct BotInput {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub emoji: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub system_extra: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    /// Empty means every tool.
    #[serde(default)]
    pub allowed_tools: Vec<String>,
}

fn validate_bot(b: &BotConfig) -> Result<(), HadalError> {
    if b.id.is_empty() || b.id.len() > 32 {
        return Err(HadalError::Config("bot id must be 1-32 characters".into()));
    }
    if !b
        .id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(HadalError::Config(
            "bot id may contain only letters, digits, '-' and '_'".into(),
        ));
    }
    if b.name.trim().is_empty() || b.name.len() > 80 {
        return Err(HadalError::Config("bot name must be 1-80 characters".into()));
    }
    if b.description.len() > 300 {
        return Err(HadalError::Config("bot description is too long".into()));
    }
    if b.system_extra.len() > 8000 {
        return Err(HadalError::Config("bot system prompt is too long".into()));
    }
    Ok(())
}

async fn persist_bots(state: &AppState, bots: &[BotConfig]) -> Result<(), HadalError> {
    let raw = serde_json::to_string(bots)
        .map_err(|e| HadalError::Other(format!("serialize bots: {e}")))?;
    state.store.set_kv("bots", &raw).await?;
    Ok(())
}

/// Create or replace a bot profile. The id is the stable key.
pub async fn upsert_bot(
    State(state): State<AppState>,
    _auth: Auth,
    Json(input): Json<BotInput>,
) -> Result<Json<Value>, ApiError> {
    let bot = BotConfig {
        id: input.id.trim().to_string(),
        name: input.name.trim().to_string(),
        emoji: input.emoji,
        description: input.description,
        system_extra: input.system_extra,
        provider: input.provider,
        model: input.model,
        allowed_tools: input.allowed_tools,
    };
    validate_bot(&bot)?;
    let mut list = state.bots.write().await;
    if let Some(existing) = list.iter_mut().find(|b| b.id == bot.id) {
        *existing = bot.clone();
    } else {
        list.push(bot.clone());
    }
    persist_bots(&state, &list).await?;
    Ok(Json(json!({"bot": bot})))
}

pub async fn delete_bot(
    State(state): State<AppState>,
    _auth: Auth,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let mut list = state.bots.write().await;
    let before = list.len();
    list.retain(|b| b.id != id);
    if list.len() == before {
        return Err(HadalError::Config(format!("unknown bot '{id}'")).into());
    }
    persist_bots(&state, &list).await?;
    Ok(Json(json!({"deleted": true})))
}

#[derive(Deserialize)]
pub struct PromptRequest {
    pub text: String,
    /// Optional client key; repeating it returns the original turn instead of
    /// starting a duplicate.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

pub async fn prompt(
    State(state): State<AppState>,
    _auth: Auth,
    Path(id): Path<String>,
    Json(req): Json<PromptRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let session_id = Uuid::parse_str(&id).map_err(|_| HadalError::Config("invalid session id".into()))?;
    let session = state
        .store
        .get_session(session_id)
        .await?
        .ok_or_else(|| ApiError(HadalError::SessionNotFound(id.clone())))?;
    if req.text.trim().is_empty() {
        return Err(ApiError(HadalError::Config("text is required".into())));
    }
    if session.title == "New chat" || session.title == "New session" || session.title.trim().is_empty() {
        let title = title_from_prompt(&req.text);
        if title != "New chat" {
            if let Err(e) = state.store.update_title(session_id, &title).await {
                tracing::warn!("could not title session {session_id}: {e}");
            }
        }
    }
    let turn = state
        .store
        .enqueue_turn(session_id, &req.text, req.idempotency_key.as_deref())
        .await?;
    if turn.status != "queued" {
        return Ok((
            StatusCode::OK,
            Json(json!({
                "accepted": false,
                "turn_id": turn.id,
                "status": turn.status,
            })),
        ));
    }
    if !state.store.claim_turn(turn.id).await? {
        let current = state.store.get_turn(turn.id).await?;
        return Ok((
            StatusCode::OK,
            Json(json!({
                "accepted": false,
                "turn_id": turn.id,
                "status": current.map(|t| t.status).unwrap_or_else(|| "unknown".into()),
            })),
        ));
    }
    let turn_id = turn.id;
    let sender = state.bus.sender(session_id);
    let agent = state.agent.clone();
    let bus = state.bus.clone();
    let store = state.store.clone();
    let text = req.text;
    tokio::spawn(async move {
        let outcome = agent.run_turn(session_id, text, sender).await;
        let (status, error) = match &outcome {
            Ok(_) => ("done", None),
            Err(e) => ("error", Some(e.to_string())),
        };
        if let Err(e) = store.finish_turn(turn_id, status, error.as_deref()).await {
            tracing::warn!("could not record turn {turn_id}: {e}");
        }
        if let Err(e) = outcome {
            tracing::warn!("turn failed: {e}");
        }
        bus.sweep();
    });
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "accepted": true,
            "turn_id": turn_id,
            "session_id": session_id,
            "status": "running",
        })),
    ))
}

pub async fn turn(
    State(state): State<AppState>,
    _auth: Auth,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let id = Uuid::parse_str(&id).map_err(|_| HadalError::Config("invalid turn id".into()))?;
    let turn = state
        .store
        .get_turn(id)
        .await?
        .ok_or_else(|| ApiError(HadalError::Other("turn not found".into())))?;
    Ok(Json(json!(turn)))
}

pub async fn get_session(
    State(state): State<AppState>,
    _auth: Auth,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let session_id = Uuid::parse_str(&id).map_err(|_| HadalError::Config("invalid session id".into()))?;
    let session = state
        .store
        .get_session(session_id)
        .await?
        .ok_or_else(|| HadalError::SessionNotFound(id.clone()))?;
    let messages = state.store.list_messages(session_id).await?;
    Ok(Json(json!({"session": session, "messages": messages})))
}

#[derive(Deserialize)]
pub struct RenameSession {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

pub async fn rename_session(
    State(state): State<AppState>,
    _auth: Auth,
    Path(id): Path<String>,
    Json(req): Json<RenameSession>,
) -> Result<Json<Value>, ApiError> {
    let id = Uuid::parse_str(&id).map_err(|_| HadalError::Config("invalid session id".into()))?;
    if state.store.get_session(id).await?.is_none() {
        return Err(ApiError(HadalError::SessionNotFound(id.to_string())));
    }
    if req.title.is_none() && req.provider.is_none() {
        return Err(ApiError(HadalError::Config(
            "title or provider is required".into(),
        )));
    }
    let mut response = json!({"updated": true});
    if let Some(title) = req.title.as_deref() {
        let title = title.trim();
        if title.is_empty() {
            return Err(ApiError(HadalError::Config("title is required".into())));
        }
        if title.chars().count() > 120 {
            return Err(ApiError(HadalError::Config(
                "title is longer than 120 characters".into(),
            )));
        }
        state.store.update_title(id, title).await?;
        response["title"] = json!(title);
    }
    if let Some(provider) = req.provider.as_deref() {
        let (provider, model) = resolve_route(&state, Some(provider), req.model.as_deref())?;
        if !state.store.update_route(id, &provider, &model).await? {
            return Err(ApiError(HadalError::SessionNotFound(id.to_string())));
        }
        response["provider"] = json!(provider);
        response["model"] = json!(model);
    } else if req.model.is_some() {
        return Err(ApiError(HadalError::Config(
            "provider is required when model is set".into(),
        )));
    }
    Ok(Json(response))
}

#[derive(Deserialize)]
pub struct ForkSession {
    #[serde(default)]
    pub message_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
}

pub async fn fork_session(
    State(state): State<AppState>,
    _auth: Auth,
    Path(id): Path<String>,
    Json(req): Json<ForkSession>,
) -> Result<Json<Value>, ApiError> {
    let source = Uuid::parse_str(&id).map_err(|_| HadalError::Config("invalid session id".into()))?;
    let session = state
        .store
        .get_session(source)
        .await?
        .ok_or_else(|| HadalError::SessionNotFound(id.clone()))?;
    let up_to = match req.message_id.as_deref() {
        Some(raw) => Some(
            Uuid::parse_str(raw)
                .map_err(|_| HadalError::Config("invalid message id".into()))?,
        ),
        None => None,
    };
    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let base = if session.title.trim().is_empty() {
                "New chat"
            } else {
                session.title.trim()
            };
            format!("{base} (branch)")
        });
    if let Some(message) = up_to {
        let messages = state.store.list_messages(source).await?;
        if !messages.iter().any(|m| m.id == message) {
            return Err(ApiError(HadalError::Config(
                "message is not in this session".into(),
            )));
        }
    }
    let (forked, copied) = state.store.fork_session(source, up_to, &title).await?;
    Ok(Json(json!({"session": forked, "copied_messages": copied})))
}

pub async fn regenerate(
    State(state): State<AppState>,
    _auth: Auth,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let session_id = Uuid::parse_str(&id).map_err(|_| HadalError::Config("invalid session id".into()))?;
    if state.store.get_session(session_id).await?.is_none() {
        return Err(ApiError(HadalError::SessionNotFound(id)));
    }
    let Some(text) = state.store.rewind_last_turn(session_id).await? else {
        return Err(ApiError(HadalError::Config(
            "session has no user message to regenerate".into(),
        )));
    };
    let turn = state.store.enqueue_turn(session_id, &text, None).await?;
    if turn.status != "queued" {
        return Ok((
            StatusCode::OK,
            Json(json!({"accepted": false, "turn_id": turn.id, "status": turn.status})),
        ));
    }
    if !state.store.claim_turn(turn.id).await? {
        return Err(ApiError(HadalError::Other("turn claim lost".into())));
    }
    let turn_id = turn.id;
    let sender = state.bus.sender(session_id);
    let agent = state.agent.clone();
    let bus = state.bus.clone();
    let store = state.store.clone();
    tokio::spawn(async move {
        let outcome = agent.run_turn_fresh(session_id, text, sender).await;
        let (status, error) = match &outcome {
            Ok(_) => ("done", None),
            Err(e) => ("error", Some(e.to_string())),
        };
        if let Err(e) = store.finish_turn(turn_id, status, error.as_deref()).await {
            tracing::warn!("could not record turn {turn_id}: {e}");
        }
        if let Err(e) = outcome {
            tracing::warn!("regenerated turn failed: {e}");
        }
        bus.sweep();
    });
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "accepted": true,
            "turn_id": turn_id,
            "session_id": session_id,
            "status": "running",
        })),
    ))
}

pub async fn cancel_session(
    State(state): State<AppState>,
    _auth: Auth,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let session_id = Uuid::parse_str(&id).map_err(|_| HadalError::Config("invalid session id".into()))?;
    if state.store.get_session(session_id).await?.is_none() {
        return Err(ApiError(HadalError::SessionNotFound(id)));
    }
    state.agent.cancel_session(session_id);
    Ok(Json(json!({"cancelling": true})))
}

pub async fn delete_session(
    State(state): State<AppState>,
    _auth: Auth,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let session_id = Uuid::parse_str(&id).map_err(|_| HadalError::Config("invalid session id".into()))?;
    state.agent.delete_session(session_id).await?;
    Ok(Json(json!({"deleted": true})))
}

#[derive(Deserialize)]
pub struct ApprovalBody {
    pub decision: String,
}

pub async fn approval(
    State(state): State<AppState>,
    _auth: Auth,
    Path(id): Path<String>,
    Json(body): Json<ApprovalBody>,
) -> Result<Json<Value>, ApiError> {
    let decision = match body.decision.as_str() {
        "allow" | "approve" => ApprovalDecision::Allow,
        _ => ApprovalDecision::Deny,
    };
    state.approvals.resolve(&id, decision);
    Ok(Json(json!({"resolved": true})))
}

pub async fn providers(
    State(state): State<AppState>,
    _auth: Auth,
) -> Json<Value> {
    let configured: Vec<Value> = state
        .config
        .providers
        .iter()
        .map(|(id, p)| {
            let env_ok = if p.api_key_env.is_empty() {
                false
            } else {
                std::env::var(&p.api_key_env)
                    .map(|v| !v.trim().is_empty())
                    .unwrap_or(false)
            };
            let key_present = env_ok
                || p.api_key.as_ref().map(|v| !v.trim().is_empty()).unwrap_or(false)
                || (!p.api_key_file.trim().is_empty()
                    && std::path::Path::new(&p.api_key_file).exists());
            json!({
                "id": id,
                "kind": p.kind,
                "base_url": p.base_url,
                "default_model": p.default_model,
                "models": p.models,
                "enabled": p.enabled,
                "api_key_env": p.api_key_env,
                "key_present": key_present,
            })
        })
        .collect();
    Json(json!({
        "configured": configured,
        "presets": hadal_core::provider::catalog::presets_json(),
        "default_model": state.config.agent.default_model,
    }))
}

pub async fn models(
    State(state): State<AppState>,
    _auth: Auth,
) -> Json<Value> {
    Json(json!({ "models": state.agent.providers.all_models() }))
}

pub async fn memory_search(
    State(state): State<AppState>,
    _auth: Auth,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let query = q.get("q").cloned().unwrap_or_default();
    let limit = q
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(20)
        .min(100);
    let hits = if query.trim().is_empty() {
        state.store.recent(limit).await?
    } else {
        state.store.search(&query, limit).await?
    };
    Ok(Json(json!({"memories": hits})))
}

#[derive(Deserialize)]
pub struct MemoryWrite {
    pub content: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

pub async fn memory_write(
    State(state): State<AppState>,
    _auth: Auth,
    Json(req): Json<MemoryWrite>,
) -> Result<Json<Value>, ApiError> {
    if req.content.trim().is_empty() {
        return Err(ApiError(HadalError::Config("content is required".into())));
    }
    let hit = state.store.write(&req.content, &req.tags).await?;
    Ok(Json(json!(hit)))
}

#[derive(Deserialize)]
pub struct MemoryUpdate {
    pub content: String,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
}

pub async fn memory_update(
    State(state): State<AppState>,
    _auth: Auth,
    Path(id): Path<String>,
    Json(req): Json<MemoryUpdate>,
) -> Result<Json<Value>, ApiError> {
    let content = req.content.trim();
    if content.is_empty() {
        return Err(ApiError(HadalError::Config("content is required".into())));
    }
    if !state.store.update_memory(&id, content, req.tags).await? {
        return Err(ApiError(HadalError::Config(format!(
            "unknown memory '{id}'"
        ))));
    }
    Ok(Json(json!({"updated": true})))
}

pub async fn memory_delete(
    State(state): State<AppState>,
    _auth: Auth,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if !state.store.delete_memory(&id).await? {
        return Err(HadalError::Config(format!("unknown memory '{id}'")).into());
    }
    Ok(Json(json!({"deleted": true})))
}

#[derive(Deserialize)]
pub struct AttachmentUpload {
    pub name: String,
    /// Base64-encoded file bytes, capped at 10 MiB decoded.
    pub data: String,
}

fn safe_filename(name: &str) -> String {
    let base = std::path::Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.').to_string();
    if trimmed.is_empty() {
        "file".into()
    } else {
        trimmed.chars().take(80).collect()
    }
}

pub async fn upload_attachment(
    State(state): State<AppState>,
    _auth: Auth,
    Json(req): Json<AttachmentUpload>,
) -> Result<Json<Value>, ApiError> {
    use base64::Engine;
    if req.data.len() > 14 * 1024 * 1024 {
        return Err(ApiError(HadalError::Config(
            "attachment is larger than 10 MiB".into(),
        )));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(req.data.as_bytes())
        .map_err(|_| ApiError(HadalError::Config("invalid base64 attachment".into())))?;
    if bytes.is_empty() {
        return Err(ApiError(HadalError::Config("attachment is empty".into())));
    }
    if bytes.len() > 10 * 1024 * 1024 {
        return Err(ApiError(HadalError::Config(
            "attachment is larger than 10 MiB".into(),
        )));
    }
    let safe = safe_filename(&req.name);
    let relative = format!("uploads/{}-{}", Uuid::new_v4(), safe);
    let dir = state.config.workspace_path().join("uploads");
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| ApiError(HadalError::Io(e)))?;
    let path = dir.join(relative.trim_start_matches("uploads/"));
    tokio::fs::write(&path, &bytes)
        .await
        .map_err(|e| ApiError(HadalError::Io(e)))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .await
            .map_err(|e| ApiError(HadalError::Io(e)))?;
    }
    Ok(Json(json!({
        "path": relative,
        "name": safe,
        "size": bytes.len(),
    })))
}

pub async fn export_session(
    State(state): State<AppState>,
    _auth: Auth,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let sid = Uuid::parse_str(&id).map_err(|_| ApiError(HadalError::Config("invalid session id".into())))?;
    let session = state
        .store
        .get_session(sid)
        .await?
        .ok_or_else(|| ApiError(HadalError::Other("session not found".into())))?;
    let messages = state.store.list_messages(sid).await?;
    let md = session_markdown(&session, &messages);
    let mut response = md.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/markdown; charset=utf-8"),
    );
    let disposition = HeaderValue::from_str(&format!("attachment; filename=\"hadal-{sid}.md\""))
        .unwrap_or_else(|_| HeaderValue::from_static("attachment"));
    response
        .headers_mut()
        .insert(header::CONTENT_DISPOSITION, disposition);
    Ok(response)
}

fn session_markdown(session: &hadal_core::store::Session, messages: &[hadal_core::model::ChatMessage]) -> String {
    use std::fmt::Write;
    let mut md = String::new();
    let _ = writeln!(md, "# {}\n", session.title);
    let _ = writeln!(md, "- Session: `{}`", session.id);
    let _ = writeln!(md, "- Model: `{}/{}`", session.provider, session.model);
    let _ = writeln!(md, "- Created: {}", session.created_at.to_rfc3339());
    let _ = writeln!(
        md,
        "- Tokens: {} in / {} out\n",
        session.total_input_tokens, session.total_output_tokens
    );
    md.push_str("---\n\n");
    for msg in messages {
        match msg.role {
            hadal_core::model::Role::System => continue,
            hadal_core::model::Role::User => {
                let _ = writeln!(md, "## User\n\n{}\n", msg.content.trim());
            }
            hadal_core::model::Role::Assistant => {
                let _ = writeln!(md, "## Assistant\n\n{}\n", msg.content.trim());
                for call in &msg.tool_calls {
                    let _ = writeln!(
                        md,
                        "### Tool call `{}`\n\n```json\n{}\n```\n",
                        call.name, call.arguments
                    );
                }
            }
            hadal_core::model::Role::Tool => {
                let name = msg.name.clone().unwrap_or_else(|| "tool".into());
                let _ = writeln!(md, "### Tool result `{name}`\n\n```text\n{}\n```\n", msg.content.trim());
            }
        }
    }
    md
}

pub async fn search(
    State(state): State<AppState>,
    _auth: Auth,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let query = q.get("q").cloned().unwrap_or_default();
    let limit = q
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(30)
        .min(100);
    if query.trim().chars().count() < 2 {
        return Ok(Json(json!({"hits": []})));
    }
    let hits = state.store.search_messages(&query, limit).await?;
    Ok(Json(json!({"hits": hits})))
}

#[derive(Deserialize)]
pub struct CreateSchedule {
    pub name: String,
    pub prompt: String,
    pub every_secs: i64,
    #[serde(default)]
    pub bot_id: Option<String>,
    #[serde(default)]
    pub session_id: Option<Uuid>,
}

pub async fn list_schedules(
    State(state): State<AppState>,
    _auth: Auth,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!({"schedules": state.store.list_schedules().await?})))
}

pub async fn create_schedule(
    State(state): State<AppState>,
    _auth: Auth,
    Json(req): Json<CreateSchedule>,
) -> Result<Json<Value>, ApiError> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err(ApiError(HadalError::Config("name is required".into())));
    }
    if req.prompt.trim().is_empty() {
        return Err(ApiError(HadalError::Config("prompt is required".into())));
    }
    if !(60..=30 * 24 * 3600).contains(&req.every_secs) {
        return Err(ApiError(HadalError::Config(
            "every_secs must be between 60 and 2592000".into(),
        )));
    }
    if let Some(bot) = req.bot_id.as_deref() {
        if !state.bots.read().await.iter().any(|b| b.id == bot) {
            return Err(ApiError(HadalError::Config(format!(
                "unknown bot '{bot}'"
            ))));
        }
    }
    if let Some(session) = req.session_id {
        if state.store.get_session(session).await?.is_none() {
            return Err(ApiError(HadalError::SessionNotFound(
                session.to_string(),
            )));
        }
    }
    let schedule = state
        .store
        .create_schedule(
            name,
            req.prompt.trim(),
            req.every_secs,
            req.bot_id.as_deref(),
            req.session_id,
        )
        .await?;
    Ok(Json(json!(schedule)))
}

pub async fn delete_schedule(
    State(state): State<AppState>,
    _auth: Auth,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let id = Uuid::parse_str(&id).map_err(|_| HadalError::Config("invalid schedule id".into()))?;
    if !state.store.delete_schedule(id).await? {
        return Err(ApiError(HadalError::Other("schedule not found".into())));
    }
    Ok(Json(json!({"deleted": true})))
}

#[derive(Deserialize)]
pub struct ToggleSchedule {
    pub enabled: bool,
}

pub async fn toggle_schedule(
    State(state): State<AppState>,
    _auth: Auth,
    Path(id): Path<String>,
    Json(req): Json<ToggleSchedule>,
) -> Result<Json<Value>, ApiError> {
    let id = Uuid::parse_str(&id).map_err(|_| HadalError::Config("invalid schedule id".into()))?;
    if !state.store.set_schedule_enabled(id, req.enabled).await? {
        return Err(ApiError(HadalError::Other("schedule not found".into())));
    }
    Ok(Json(json!({"enabled": req.enabled})))
}

pub async fn run_schedule_now(
    State(state): State<AppState>,
    _auth: Auth,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let id = Uuid::parse_str(&id).map_err(|_| HadalError::Config("invalid schedule id".into()))?;
    let schedule = state
        .store
        .list_schedules()
        .await?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| ApiError(HadalError::Other("schedule not found".into())))?;
    crate::scheduler::spawn_one(state, schedule);
    Ok(Json(json!({"accepted": true})))
}

pub async fn audit(
    State(state): State<AppState>,
    _auth: Auth,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let limit = q
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(50)
        .min(200);
    let session = q
        .get("session")
        .and_then(|v| Uuid::parse_str(v).ok());
    let entries = state.store.list_tool_audit(session, limit).await?;
    Ok(Json(json!({"entries": entries})))
}

/// Aggregate the most recent tool-audit rows into a small latency profile.
/// This is a decision-ledger rollup, not a per-turn trace.
pub async fn profiling(
    State(state): State<AppState>,
    _auth: Auth,
) -> Result<Json<Value>, ApiError> {
    let entries = state.store.list_tool_audit(None, 5_000).await?;
    let mut by_tool: BTreeMap<String, (u64, u64, u64, Vec<u64>, String)> = BTreeMap::new();
    for entry in &entries {
        let row = by_tool
            .entry(entry.tool.clone())
            .or_insert_with(|| (0, 0, 0, Vec::new(), entry.created_at.to_rfc3339()));
        row.0 += 1;
        if !entry.ok {
            row.1 += 1;
        }
        if entry.decision != "allowed" {
            row.2 += 1;
        }
        row.3.push(entry.duration_ms);
    }
    let mut tools: Vec<Value> = by_tool
        .into_iter()
        .map(|(tool, (calls, errors, denied, mut durations, last_at))| {
            durations.sort_unstable();
            let sum: u64 = durations.iter().sum();
            let p95 = durations
                .get(((durations.len() as f64 * 0.95).ceil() as usize).saturating_sub(1))
                .copied()
                .unwrap_or(0);
            json!({
                "tool": tool,
                "calls": calls,
                "errors": errors,
                "denied": denied,
                "avg_ms": (sum as f64 / calls.max(1) as f64).round(),
                "p95_ms": p95,
                "max_ms": durations.last().copied().unwrap_or(0),
                "last_at": last_at,
            })
        })
        .collect();
    tools.sort_by(|a, b| {
        b["calls"]
            .as_u64()
            .unwrap_or(0)
            .cmp(&a["calls"].as_u64().unwrap_or(0))
    });
    let stats = state.store.stats().await?;
    Ok(Json(json!({
        "window": entries.len(),
        "tools": tools,
        "sessions": stats.sessions,
        "messages": stats.messages,
        "memories": stats.memories,
        "input_tokens": stats.input_tokens,
        "output_tokens": stats.output_tokens,
    })))
}

/// Ask a provider for its live model list. Falls back to the configured static
/// list when the upstream endpoint is unavailable or unauthenticated.
pub async fn provider_models(
    State(state): State<AppState>,
    _auth: Auth,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let cfg = state
        .config
        .providers
        .get(&id)
        .cloned()
        .ok_or_else(|| HadalError::Config(format!("unknown provider '{id}'")))?;
    if !cfg.enabled {
        return Err(ApiError(HadalError::Config(format!(
            "provider '{id}' is disabled"
        ))));
    }
    let static_models = if cfg.models.is_empty() {
        vec![cfg.default_model.clone()]
    } else {
        cfg.models.clone()
    };
    match build_provider(&id, &cfg) {
        Ok(provider) => match provider.list_models().await {
            Ok(models) => Ok(Json(json!({
                "provider": id,
                "models": models,
                "source": "live",
            }))),
            Err(error) => Ok(Json(json!({
                "provider": id,
                "models": static_models,
                "source": "static",
                "error": error.to_string(),
            }))),
        },
        Err(error) => Ok(Json(json!({
            "provider": id,
            "models": static_models,
            "source": "static",
            "error": error.to_string(),
        }))),
    }
}

/// Capture the configured X11 display as PNG for the web Screen panel.
pub async fn screen(
    State(state): State<AppState>,
    _auth: Auth,
) -> Result<Response, ApiError> {
    if !state.config.tools.screen_enabled {
        return Err(ApiError(HadalError::Config(
            "screen tools are disabled; set tools.screen_enabled = true".into(),
        )));
    }
    let workspace = state.config.workspace_path();
    let geometry = state.config.tools.screen_geometry.clone();
    let captured = tokio::task::spawn_blocking(move || {
        hadal_core::tools::screen::capture(&workspace, &geometry)
    })
    .await
    .map_err(|e| HadalError::Tool(format!("screen capture task: {e}")))??;
    let mut response = Response::new(axum::body::Body::from(captured.bytes));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("image/png"),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

pub async fn devices(
    State(state): State<AppState>,
    _auth: Auth,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!({"devices": state.store.list_devices().await?})))
}

pub async fn remove_device(
    State(state): State<AppState>,
    _auth: Auth,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    state.store.remove_device(&id).await?;
    Ok(Json(json!({"removed": true})))
}

pub async fn config(
    State(state): State<AppState>,
    _auth: Auth,
) -> Json<Value> {
    Json(json!({
        "server": {
            "host": state.config.server.host,
            "port": state.config.server.port,
            "public_url": state.config.server.public_url,
            "trust_loopback": state.config.server.trust_loopback,
        },
        "agent": {
            "default_model": state.config.agent.default_model,
            "max_steps": state.config.agent.max_steps,
            "approval_mode": state.config.agent.approval_mode,
            "context_window": state.config.agent.context_window,
            "memory_enabled": state.config.agent.memory_enabled,
            "skills_enabled": state.config.agent.skills_enabled,
        },
        "tools": {
            "workspace": state.config.tools.workspace,
            "shell_enabled": state.config.tools.shell_enabled,
            "http_enabled": state.config.tools.http_enabled,
        },
        "paths": {
            "home": state.paths.to_string_lossy(),
        },
        "health": {
            "pairing_pending": state.approvals.pending(),
            "fts": state.store.fts_enabled(),
        },
        "environment_id": state.environment_id,
        "version": env!("CARGO_PKG_VERSION"),
        "server_name": state.server_name,
    }))
}

pub async fn tools(
    State(state): State<AppState>,
    _auth: Auth,
) -> Json<Value> {
    let tools: Vec<Value> = state
        .agent
        .tools
        .specs()
        .into_iter()
        .map(|t| {
            let source = if t.name.starts_with("mcp__") {
                "mcp"
            } else if t.name.starts_with("hermes__") {
                "hermes"
            } else if t.name.starts_with("openclaw__") {
                "openclaw"
            } else {
                "core"
            };
            json!({
                "name": t.name,
                "description": t.description,
                "source": source,
                "parameters": t.parameters,
            })
        })
        .collect();
    Json(json!({"count": tools.len(), "tools": tools}))
}

pub async fn artifacts(
    State(state): State<AppState>,
    _auth: Auth,
) -> Result<Json<Value>, ApiError> {
    let root = state.config.workspace_path();
    let (root, mut files) = tokio::task::spawn_blocking(move || {
        let _ = std::fs::create_dir_all(&root);
        let mut files = Vec::new();
        walk_artifacts(&root, &root, 0, &mut files);
        (root, files)
    })
    .await
    .map_err(|e| ApiError(HadalError::Config(format!("artifact scan failed: {e}"))))?;
    files.sort_by(|a, b| {
        b["modified"]
            .as_str()
            .unwrap_or("")
            .cmp(a["modified"].as_str().unwrap_or(""))
    });
    files.truncate(300);
    Ok(Json(json!({
        "workspace": root.to_string_lossy(),
        "count": files.len(),
        "files": files,
    })))
}

fn walk_artifacts(root: &std::path::Path, dir: &std::path::Path, depth: usize, out: &mut Vec<Value>) {
    if depth > 5 || out.len() >= 400 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().to_string();
        if matches!(
            name.as_str(),
            ".git" | "node_modules" | "target" | "dist" | ".next" | "__pycache__"
        ) {
            continue;
        }
        let path = e.path();
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .to_string();
        let Ok(meta) = e.metadata() else { continue };
        if meta.is_dir() {
            walk_artifacts(root, &path, depth + 1, out);
        } else {
            let modified = meta
                .modified()
                .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339())
                .unwrap_or_default();
            out.push(json!({
                "path": rel,
                "size": meta.len(),
                "modified": modified,
            }));
        }
    }
}

#[derive(Deserialize)]
pub struct ArtifactQuery {
    pub path: String,
}

pub async fn artifact_download(
    State(state): State<AppState>,
    _auth: Auth,
    Query(q): Query<ArtifactQuery>,
) -> Result<Response, ApiError> {
    let root = hadal_core::tools::fs::canonicalize_lenient(&state.config.workspace_path());
    let full = hadal_core::tools::fs::canonicalize_lenient(&root.join(&q.path));
    if !full.starts_with(&root) {
        return Err(ApiError(HadalError::Config(
            "artifact path is outside the workspace".into(),
        )));
    }
    let meta = tokio::fs::metadata(&full).await.map_err(HadalError::Io)?;
    if !meta.is_file() {
        return Err(ApiError(HadalError::Config("not a file".into())));
    }
    if meta.len() > 50 * 1024 * 1024 {
        return Err(ApiError(HadalError::Config(
            "file is larger than 50 MiB".into(),
        )));
    }
    let bytes = tokio::fs::read(&full).await.map_err(HadalError::Io)?;
    let name = full
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("artifact")
        .replace(['"', '\\', '\r', '\n'], "_");
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{name}\""),
        )
        .body(axum::body::Body::from(bytes))
        .map_err(|e| ApiError(HadalError::Other(e.to_string())))
}

pub async fn artifact_file(
    State(state): State<AppState>,
    _auth: Auth,
    Query(q): Query<ArtifactQuery>,
) -> Result<Json<Value>, ApiError> {
    let root = hadal_core::tools::fs::canonicalize_lenient(&state.config.workspace_path());
    let full = hadal_core::tools::fs::canonicalize_lenient(&root.join(&q.path));
    if !full.starts_with(&root) {
        return Err(ApiError(HadalError::Config(
            "artifact path is outside the workspace".into(),
        )));
    }
    let meta = tokio::fs::metadata(&full).await.map_err(HadalError::Io)?;
    if !meta.is_file() {
        return Err(ApiError(HadalError::Config("not a file".into())));
    }
    if meta.len() > 512 * 1024 {
        return Err(ApiError(HadalError::Config(
            "file is larger than 512 KiB".into(),
        )));
    }
    let content = tokio::fs::read_to_string(&full).await.map_err(HadalError::Io)?;
    Ok(Json(json!({
        "path": q.path,
        "size": meta.len(),
        "content": content,
    })))
}
