//! Inbound message channels.
//!
//! Both routes are deliberately outside the device-token API surface: they
//! authenticate with a shared secret from the environment. Telegram updates
//! and generic webhooks map a chat id to one durable session, so a conversation
//! survives gateway restarts.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use hadal_core::model::Role;
use hadal_core::store::ConversationStore;

use crate::AppState;

type ChannelError = (StatusCode, Json<Value>);

#[derive(Debug, Deserialize)]
pub struct WebhookBody {
    pub text: String,
    pub chat_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct TelegramUpdate {
    #[serde(default)]
    pub update_id: Option<i64>,
    pub message: Option<TelegramMessage>,
}

#[derive(Debug, Deserialize)]
pub struct TelegramMessage {
    pub text: Option<String>,
    pub chat: TelegramChat,
}

#[derive(Debug, Deserialize)]
pub struct TelegramChat {
    pub id: i64,
}

fn reject(status: StatusCode, message: &str) -> ChannelError {
    (status, Json(json!({"error": message})))
}

fn check_secret(headers: &HeaderMap, header: &str, env_name: &str) -> Result<(), ChannelError> {
    if env_name.is_empty() {
        return Ok(());
    }
    let expected = std::env::var(env_name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| reject(StatusCode::SERVICE_UNAVAILABLE, "channel secret is not configured"))?;
    let supplied = headers
        .get(header)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if supplied == expected {
        Ok(())
    } else {
        Err(reject(StatusCode::UNAUTHORIZED, "invalid channel secret"))
    }
}

/// Claim an inbound message id for bounded dedupe. Returns false when the id
/// was already processed, so provider retries do not run the same turn twice.
fn claim_update(seen: Arc<Mutex<VecDeque<String>>>, key: String) -> bool {
    let mut guard = seen.lock().unwrap_or_else(|e| e.into_inner());
    if guard.iter().any(|k| k == &key) {
        return false;
    }
    guard.push_back(key);
    while guard.len() > 2048 {
        guard.pop_front();
    }
    true
}

pub(crate) async fn session_for(state: &AppState, channel: &str, chat_id: &str) -> hadal_core::Result<Uuid> {
    let key = format!("channel:{channel}:{chat_id}");
    if let Some(existing) = state.store.get_kv(&key).await? {
        if let Ok(id) = Uuid::parse_str(&existing) {
            if state.store.get_session(id).await?.is_some() {
                return Ok(id);
            }
        }
    }
    let title = format!("{channel} {chat_id}");
    let session = state.agent.create_session(&title).await?;
    state.store.set_kv(&key, &session.id.to_string()).await?;
    Ok(session.id)
}

pub(crate) async fn run_turn(
    state: &AppState,
    channel: &str,
    chat_id: &str,
    text: &str,
) -> Result<(Uuid, String), ChannelError> {
    let sid = session_for(state, channel, chat_id)
        .await
        .map_err(|e| reject(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))?;
    state
        .agent
        .run_turn(sid, text.to_string(), state.bus.sender(sid))
        .await
        .map_err(|e| reject(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))?;
    state.bus.sweep();
    let messages = state
        .store
        .list_messages(sid)
        .await
        .map_err(|e| reject(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))?;
    let reply = messages
        .iter()
        .rev()
        .find(|m| m.role == Role::Assistant && !m.content.trim().is_empty())
        .map(|m| m.content.clone())
        .unwrap_or_default();
    Ok((sid, reply))
}

/// `POST /channels/webhook` — generic JSON ingress for scripts and other bots.
pub async fn webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<WebhookBody>,
) -> Result<Json<Value>, ChannelError> {
    let cfg = &state.config.channels.webhook;
    if !cfg.enabled {
        return Err(reject(StatusCode::NOT_FOUND, "webhook channel is disabled"));
    }
    check_secret(&headers, "x-hadal-secret", &cfg.secret_env)?;
    if body.text.trim().is_empty() {
        return Err(reject(StatusCode::BAD_REQUEST, "text is required"));
    }
    let chat = body.chat_id.unwrap_or_else(|| "default".into());
    let (sid, reply) = run_turn(&state, "webhook", &chat, &body.text).await?;
    Ok(Json(json!({
        "session_id": sid,
        "reply": reply,
    })))
}

/// `POST /channels/telegram` — Telegram bot webhook.
pub async fn telegram(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(update): Json<TelegramUpdate>,
) -> Result<Json<Value>, ChannelError> {
    let cfg = &state.config.channels.telegram;
    if !cfg.enabled {
        return Err(reject(StatusCode::NOT_FOUND, "telegram channel is disabled"));
    }
    check_secret(
        &headers,
        "x-telegram-bot-api-secret-token",
        &cfg.secret_env,
    )?;
    if let Some(id) = update.update_id {
        if !claim_update(state.channel_seen.clone(), format!("telegram:{id}")) {
            return Ok(Json(json!({"ok": true, "duplicate": true})));
        }
    }

    let Some(message) = update.message else {
        return Ok(Json(json!({"ok": true, "ignored": "not a message"})));
    };
    let Some(text) = message.text.as_deref().filter(|t| !t.trim().is_empty()) else {
        return Ok(Json(json!({"ok": true, "ignored": "not text"})));
    };
    let chat_id = message.chat.id.to_string();
    if !cfg.allowed_chat_ids.is_empty() && !cfg.allowed_chat_ids.iter().any(|id| id == &chat_id) {
        return Err(reject(StatusCode::FORBIDDEN, "chat is not allowed"));
    }

    let (sid, reply) = run_turn(&state, "telegram", &chat_id, text).await?;
    let mut sent = false;
    if let Ok(token) = std::env::var(&cfg.token_env) {
        if !token.trim().is_empty() {
            sent = send_telegram(&cfg.api_base, &token, &chat_id, &reply).await;
        }
    }
    Ok(Json(json!({
        "ok": true,
        "session_id": sid,
        "sent": sent,
    })))
}

/// Split a reply into provider-sized chunks without cutting a UTF-8 character.
fn split_message(text: &str, max: usize) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = (start + max).min(text.len());
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            break;
        }
        parts.push(&text[start..end]);
        start = end;
    }
    parts
}

async fn send_telegram(api_base: &str, token: &str, chat_id: &str, text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
    {
        Ok(c) => c,
        Err(_) => return false,
    };
    let url = format!(
        "{}/bot{token}/sendMessage",
        api_base.trim_end_matches('/')
    );
    let mut all_ok = true;
    for part in split_message(text, 4096) {
        let result = client
            .post(&url)
            .json(&json!({
                "chat_id": chat_id,
                "text": part,
                "disable_web_page_preview": true,
            }))
            .send()
            .await;
        match result {
            Ok(resp) => {
                if !resp.status().is_success() {
                    // Never log the URL: it contains the bot token.
                    tracing::warn!(status = %resp.status(), "Telegram sendMessage failed");
                    all_ok = false;
                }
            }
            Err(e) => {
                tracing::warn!("Telegram sendMessage transport error: {e}");
                all_ok = false;
            }
        }
    }
    all_ok
}

#[derive(Debug, Deserialize)]
struct SlackEnvelope {
    #[serde(rename = "type")]
    kind: String,
    event_id: Option<String>,
    challenge: Option<String>,
    event: Option<SlackEvent>,
}

#[derive(Debug, Deserialize)]
struct SlackEvent {
    #[serde(rename = "type")]
    kind: String,
    text: Option<String>,
    channel: Option<String>,
    bot_id: Option<String>,
    thread_ts: Option<String>,
    subtype: Option<String>,
}

fn verify_slack(
    headers: &HeaderMap,
    body: &[u8],
    secret_env: &str,
) -> Result<(), ChannelError> {
    if secret_env.is_empty() {
        return Ok(());
    }
    let secret = std::env::var(secret_env)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| reject(StatusCode::SERVICE_UNAVAILABLE, "Slack signing secret is not configured"))?;
    let timestamp = headers
        .get("x-slack-request-timestamp")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| reject(StatusCode::UNAUTHORIZED, "missing Slack timestamp"))?;
    let ts: i64 = timestamp
        .parse()
        .map_err(|_| reject(StatusCode::UNAUTHORIZED, "invalid Slack timestamp"))?;
    if (chrono::Utc::now().timestamp() - ts).abs() > 300 {
        return Err(reject(StatusCode::UNAUTHORIZED, "stale Slack timestamp"));
    }
    let signature = headers
        .get("x-slack-signature")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| reject(StatusCode::UNAUTHORIZED, "missing Slack signature"))?;
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
        .map_err(|_| reject(StatusCode::INTERNAL_SERVER_ERROR, "HMAC init failed"))?;
    mac.update(format!("v0:{timestamp}:").as_bytes());
    mac.update(body);
    let expected = format!("v0={}", hex::encode(mac.finalize().into_bytes()));
    if expected == signature {
        Ok(())
    } else {
        Err(reject(StatusCode::UNAUTHORIZED, "invalid Slack signature"))
    }
}

/// `POST /channels/slack` — Slack Events API.
pub async fn slack(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ChannelError> {
    let cfg = &state.config.channels.slack;
    if !cfg.enabled {
        return Err(reject(StatusCode::NOT_FOUND, "slack channel is disabled"));
    }
    verify_slack(&headers, &body, &cfg.signing_secret_env)?;
    let envelope: SlackEnvelope = serde_json::from_slice(&body)
        .map_err(|_| reject(StatusCode::BAD_REQUEST, "invalid Slack payload"))?;

    if envelope.kind == "url_verification" {
        return Ok(Json(json!({"challenge": envelope.challenge.unwrap_or_default()})));
    }
    if let Some(id) = envelope.event_id.as_deref() {
        if !claim_update(state.channel_seen.clone(), format!("slack:{id}")) {
            return Ok(Json(json!({"ok": true, "duplicate": true})));
        }
    }
    let Some(event) = envelope.event else {
        return Ok(Json(json!({"ok": true, "ignored": "no event"})));
    };
    if event.kind != "message"
        || event.bot_id.is_some()
        || event.subtype.is_some()
        || event.text.as_deref().unwrap_or("").trim().is_empty()
    {
        return Ok(Json(json!({"ok": true, "ignored": "not a user message"})));
    }
    let channel = event.channel.clone().unwrap_or_default();
    if channel.is_empty() {
        return Ok(Json(json!({"ok": true, "ignored": "no channel"})));
    }
    if !cfg.allowed_channels.is_empty() && !cfg.allowed_channels.iter().any(|c| c == &channel) {
        return Err(reject(StatusCode::FORBIDDEN, "channel is not allowed"));
    }
    let text = event.text.unwrap_or_default();
    let thread_ts = event.thread_ts;
    let state2 = state.clone();
    let api_base = state.config.channels.slack.api_base.clone();
    tokio::spawn(async move {
        match run_turn(&state2, "slack", &channel, &text).await {
            Ok((_sid, reply)) => {
                if let Ok(token) = std::env::var(&state2.config.channels.slack.bot_token_env) {
                    if !token.trim().is_empty() {
                        send_slack(&api_base, &token, &channel, &reply, thread_ts.as_deref()).await;
                    }
                }
            }
            Err((_, body)) => {
                tracing::warn!(error = %body.0, "Slack turn failed");
            }
        }
    });
    Ok(Json(json!({"ok": true})))
}

async fn send_slack(api_base: &str, token: &str, channel: &str, text: &str, thread_ts: Option<&str>) -> bool {
    if text.is_empty() {
        return false;
    }
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
    {
        Ok(c) => c,
        Err(_) => return false,
    };
    let mut all_ok = true;
    for part in split_message(text, 3900) {
        let mut body = json!({"channel": channel, "text": part});
        if let Some(ts) = thread_ts {
            body["thread_ts"] = json!(ts);
        }
        let result = client
            .post(format!("{}/chat.postMessage", api_base.trim_end_matches('/')))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await;
        match result {
            Ok(resp) => {
                let ok = resp.status().is_success();
                if !ok {
                    tracing::warn!(status = %resp.status(), "Slack chat.postMessage failed");
                    all_ok = false;
                }
            }
            Err(e) => {
                tracing::warn!("Slack chat.postMessage transport error: {e}");
                all_ok = false;
            }
        }
    }
    all_ok
}

#[derive(Debug, Deserialize)]
struct DiscordInteraction {
    #[serde(rename = "type")]
    kind: u8,
    data: Option<DiscordData>,
    channel_id: Option<String>,
    application_id: Option<String>,
    token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DiscordData {
    name: Option<String>,
    options: Option<Vec<DiscordOption>>,
}

#[derive(Debug, Deserialize)]
struct DiscordOption {
    name: String,
    value: Value,
}

fn verify_discord(
    headers: &HeaderMap,
    body: &[u8],
    public_key_env: &str,
) -> Result<(), ChannelError> {
    use ed25519_dalek::{Signature, VerifyingKey};
    let key_hex = std::env::var(public_key_env)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| reject(StatusCode::SERVICE_UNAVAILABLE, "Discord public key is not configured"))?;
    let timestamp = headers
        .get("x-signature-timestamp")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| reject(StatusCode::UNAUTHORIZED, "missing Discord timestamp"))?;
    let signature_hex = headers
        .get("x-signature-ed25519")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| reject(StatusCode::UNAUTHORIZED, "missing Discord signature"))?;
    let key_bytes: [u8; 32] = hex::decode(key_hex.trim())
        .ok()
        .and_then(|v| v.try_into().ok())
        .ok_or_else(|| reject(StatusCode::INTERNAL_SERVER_ERROR, "invalid Discord public key"))?;
    let sig_bytes: [u8; 64] = hex::decode(signature_hex.trim())
        .ok()
        .and_then(|v| v.try_into().ok())
        .ok_or_else(|| reject(StatusCode::UNAUTHORIZED, "invalid Discord signature encoding"))?;
    let key = VerifyingKey::from_bytes(&key_bytes)
        .map_err(|_| reject(StatusCode::INTERNAL_SERVER_ERROR, "invalid Discord public key"))?;
    let signature = Signature::from_slice(&sig_bytes)
        .map_err(|_| reject(StatusCode::UNAUTHORIZED, "invalid Discord signature"))?;
    let mut message = timestamp.as_bytes().to_vec();
    message.extend_from_slice(body);
    key.verify_strict(&message, &signature)
        .map_err(|_| reject(StatusCode::UNAUTHORIZED, "invalid Discord signature"))
}

/// `POST /channels/discord` — Discord Interactions endpoint.
pub async fn discord(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ChannelError> {
    let cfg = &state.config.channels.discord;
    if !cfg.enabled {
        return Err(reject(StatusCode::NOT_FOUND, "discord channel is disabled"));
    }
    verify_discord(&headers, &body, &cfg.public_key_env)?;
    let interaction: DiscordInteraction = serde_json::from_slice(&body)
        .map_err(|_| reject(StatusCode::BAD_REQUEST, "invalid Discord payload"))?;

    // PING
    if interaction.kind == 1 {
        return Ok(Json(json!({"type": 1})));
    }
    if interaction.kind != 2 {
        return Ok(Json(json!({"type": 1})));
    }
    let data = interaction.data.unwrap_or(DiscordData {
        name: None,
        options: None,
    });
    if !matches!(data.name.as_deref(), Some("ask")) {
        return Ok(Json(json!({
            "type": 4,
            "data": {"content": "Unknown command. Use /ask prompt:<text>.", "flags": 64}
        })));
    }
    let prompt = data
        .options
        .unwrap_or_default()
        .into_iter()
        .find(|o| o.name == "prompt")
        .and_then(|o| o.value.as_str().map(str::to_string))
        .unwrap_or_default();
    if prompt.trim().is_empty() {
        return Ok(Json(json!({
            "type": 4,
            "data": {"content": "The prompt option is required.", "flags": 64}
        })));
    }
    let channel = interaction.channel_id.clone().unwrap_or_default();
    if channel.is_empty() {
        return Ok(Json(json!({
            "type": 4,
            "data": {"content": "This command must run in a channel.", "flags": 64}
        })));
    }
    if !cfg.allowed_channels.is_empty() && !cfg.allowed_channels.iter().any(|c| c == &channel) {
        return Ok(Json(json!({
            "type": 4,
            "data": {"content": "This channel is not allowed.", "flags": 64}
        })));
    }

    let app_id = interaction.application_id.clone();
    let interaction_token = interaction.token.clone();
    if let (Some(app_id), Some(interaction_token)) = (app_id, interaction_token) {
        let state2 = state.clone();
        let api_base = cfg.api_base.clone();
        let prompt = prompt.clone();
        let channel2 = channel.clone();
        tokio::spawn(async move {
            match run_turn(&state2, "discord", &channel2, &prompt).await {
                Ok((_sid, reply)) => {
                    edit_discord(&api_base, &app_id, &interaction_token, &reply).await;
                }
                Err((_, body)) => {
                    let msg = body.0["error"].as_str().unwrap_or("channel error");
                    edit_discord(&api_base, &app_id, &interaction_token, &format!("Hadal error: {msg}")).await;
                }
            }
        });
        return Ok(Json(json!({"type": 5})));
    }

    // Local/testing path without an interaction token: answer inline.
    match run_turn(&state, "discord", &channel, &prompt).await {
        Ok((_sid, reply)) => Ok(Json(json!({
            "type": 4,
            "data": {"content": reply.chars().take(2000).collect::<String>()}
        }))),
        Err((_, body)) => Ok(Json(json!({
            "type": 4,
            "data": {"content": format!("Hadal error: {}", body.0["error"].as_str().unwrap_or("channel error")), "flags": 64}
        }))),
    }
}

async fn edit_discord(api_base: &str, app_id: &str, token: &str, text: &str) {
    let parts = split_message(text, 2000);
    let Some((first, rest)) = parts.split_first() else {
        return;
    };
    let client = reqwest::Client::new();
    let url = format!(
        "{}/webhooks/{}/{}/messages/@original",
        api_base.trim_end_matches('/'),
        app_id,
        token
    );
    let result = client
        .patch(url)
        .json(&json!({"content": first}))
        .send()
        .await;
    match result {
        Ok(resp) if !resp.status().is_success() => {
            tracing::warn!(status = %resp.status(), "Discord edit failed");
            return;
        }
        Err(e) => {
            tracing::warn!("Discord edit transport error: {e}");
            return;
        }
        _ => {}
    }
    let followup = format!(
        "{}/webhooks/{}/{}",
        api_base.trim_end_matches('/'),
        app_id,
        token
    );
    for part in rest {
        let result = client
            .post(&followup)
            .json(&json!({"content": part}))
            .send()
            .await;
        match result {
            Ok(resp) if !resp.status().is_success() => {
                tracing::warn!(status = %resp.status(), "Discord follow-up failed");
            }
            Err(e) => tracing::warn!("Discord follow-up transport error: {e}"),
            _ => {}
        }
    }
}

#[derive(Debug, Deserialize)]
struct WhatsAppMessage {
    from: String,
    id: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    text: Option<WhatsAppText>,
    image: Option<WhatsAppMedia>,
    document: Option<WhatsAppMedia>,
    audio: Option<WhatsAppMedia>,
    video: Option<WhatsAppMedia>,
    sticker: Option<WhatsAppMedia>,
}

#[derive(Debug, Deserialize)]
struct WhatsAppText {
    body: String,
}

#[derive(Debug, Deserialize, Clone)]
struct WhatsAppMedia {
    id: String,
    #[serde(rename = "mime_type")]
    mime_type: Option<String>,
    filename: Option<String>,
    caption: Option<String>,
}

fn verify_whatsapp(
    headers: &HeaderMap,
    body: &[u8],
    secret_env: &str,
) -> Result<(), ChannelError> {
    if secret_env.is_empty() {
        return Ok(());
    }
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let secret = std::env::var(secret_env)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| reject(StatusCode::SERVICE_UNAVAILABLE, "WhatsApp app secret is not configured"))?;
    let supplied = headers
        .get("x-hub-signature-256")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| reject(StatusCode::UNAUTHORIZED, "missing WhatsApp signature"))?;
    let supplied = supplied.strip_prefix("sha256=").unwrap_or(supplied);
    let sig = hex::decode(supplied)
        .map_err(|_| reject(StatusCode::UNAUTHORIZED, "invalid WhatsApp signature"))?;
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
        .map_err(|_| reject(StatusCode::INTERNAL_SERVER_ERROR, "HMAC init failed"))?;
    mac.update(body);
    mac.verify_slice(&sig)
        .map_err(|_| reject(StatusCode::UNAUTHORIZED, "invalid WhatsApp signature"))
}

/// `GET /channels/whatsapp` — Meta webhook verification challenge.
pub async fn whatsapp_verify(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<String, ChannelError> {
    let cfg = &state.config.channels.whatsapp;
    if !cfg.enabled {
        return Err(reject(StatusCode::NOT_FOUND, "whatsapp channel is disabled"));
    }
    let expected = std::env::var(&cfg.verify_token_env)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| reject(StatusCode::SERVICE_UNAVAILABLE, "WhatsApp verify token is not configured"))?;
    if q.get("hub.mode").map(String::as_str) != Some("subscribe")
        || q.get("hub.verify_token").map(String::as_str) != Some(expected.as_str())
    {
        return Err(reject(StatusCode::FORBIDDEN, "invalid WhatsApp verify token"));
    }
    Ok(q.get("hub.challenge").cloned().unwrap_or_default())
}

async fn download_whatsapp_media(
    api_base: &str,
    token: &str,
    media: &WhatsAppMedia,
    workspace: &Path,
) -> Option<String> {
    const CAP: usize = 20 * 1024 * 1024;
    let client = reqwest::Client::new();
    let meta_url = format!("{}/{}", api_base.trim_end_matches('/'), media.id);
    let meta = client
        .get(meta_url)
        .bearer_auth(token)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json::<Value>()
        .await
        .ok()?;
    let url = meta.get("url").and_then(Value::as_str)?;
    if meta
        .get("file_size")
        .and_then(Value::as_u64)
        .is_some_and(|n| n as usize > CAP)
    {
        return None;
    }
    let bytes = client
        .get(url)
        .bearer_auth(token)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .bytes()
        .await
        .ok()?;
    if bytes.is_empty() || bytes.len() > CAP {
        return None;
    }
    let ext = match media.mime_type.as_deref().unwrap_or("") {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "audio/ogg" => "ogg",
        "audio/mpeg" => "mp3",
        "audio/mp4" => "m4a",
        "video/mp4" => "mp4",
        "application/pdf" => "pdf",
        _ => "bin",
    };
    let base = media
        .filename
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .and_then(|s| Path::new(s).file_name().and_then(|n| n.to_str()))
        .unwrap_or("file");
    let mut safe: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    safe = safe.trim_matches('.').to_string();
    if safe.is_empty() {
        safe = "file".into();
    }
    if !safe.contains('.') {
        safe.push('.');
        safe.push_str(ext);
    }
    let name = format!(
        "wa-{}-{}",
        Uuid::new_v4(),
        safe.chars().take(80).collect::<String>()
    );
    let dir = workspace.join("uploads");
    tokio::fs::create_dir_all(&dir).await.ok()?;
    let path = dir.join(&name);
    tokio::fs::write(&path, &bytes).await.ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .await
            .ok()?;
    }
    Some(format!("uploads/{name}"))
}

/// `POST /channels/whatsapp` — Meta Cloud API message webhook.
pub async fn whatsapp(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ChannelError> {
    let cfg = &state.config.channels.whatsapp;
    if !cfg.enabled {
        return Err(reject(StatusCode::NOT_FOUND, "whatsapp channel is disabled"));
    }
    verify_whatsapp(&headers, &body, &cfg.app_secret_env)?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| reject(StatusCode::BAD_REQUEST, "invalid WhatsApp payload"))?;

    let mut handled = 0;
    let workspace = state.config.workspace_path();
    for entry in payload["entry"].as_array().into_iter().flatten() {
        for change in entry["changes"].as_array().into_iter().flatten() {
            let value = &change["value"];
            let phone_id = value["metadata"]["phone_number_id"]
                .as_str()
                .unwrap_or(&cfg.phone_number_id)
                .to_string();
            for raw in value["messages"].as_array().into_iter().flatten() {
                let Ok(message) = serde_json::from_value::<WhatsAppMessage>(raw.clone()) else {
                    continue;
                };
                let media = match message.kind.as_str() {
                    "text" => None,
                    "image" => message.image.clone(),
                    "document" => message.document.clone(),
                    "audio" => message.audio.clone(),
                    "video" => message.video.clone(),
                    "sticker" => message.sticker.clone(),
                    _ => continue,
                };
                let text = if message.kind == "text" {
                    let Some(text) = message.text.map(|t| t.body) else {
                        continue;
                    };
                    text
                } else {
                    let Some(media) = media else {
                        continue;
                    };
                    let Ok(token) = std::env::var(&cfg.access_token_env) else {
                        tracing::warn!("WhatsApp media skipped: access token is not set");
                        continue;
                    };
                    if token.trim().is_empty() {
                        continue;
                    }
                    let Some(path) =
                        download_whatsapp_media(&cfg.api_base, &token, &media, &workspace).await
                    else {
                        tracing::warn!(kind = %message.kind, "WhatsApp media download failed");
                        continue;
                    };
                    let caption = media.caption.unwrap_or_default();
                    if caption.trim().is_empty() {
                        format!("[WhatsApp {}] {path}", message.kind)
                    } else {
                        format!("[WhatsApp {}] {path}\nCaption: {caption}", message.kind)
                    }
                };
                if text.trim().is_empty() {
                    continue;
                }
                if !cfg.allowed_numbers.is_empty()
                    && !cfg.allowed_numbers.iter().any(|n| n == &message.from)
                {
                    continue;
                }
                if let Some(id) = &message.id {
                    if !claim_update(state.channel_seen.clone(), format!("whatsapp:{id}")) {
                        continue;
                    }
                }
                let from = message.from.clone();
                let state2 = state.clone();
                let api_base = cfg.api_base.clone();
                let access_env = cfg.access_token_env.clone();
                let phone_id = phone_id.clone();
                tokio::spawn(async move {
                    match run_turn(&state2, "whatsapp", &from, &text).await {
                        Ok((_sid, reply)) => {
                            if !phone_id.is_empty() {
                                if let Ok(token) = std::env::var(&access_env) {
                                    if !token.trim().is_empty() {
                                        send_whatsapp(&api_base, &phone_id, &token, &from, &reply).await;
                                    }
                                }
                            }
                        }
                        Err((_, body)) => {
                            tracing::warn!(status = %body.0, "WhatsApp turn failed");
                        }
                    }
                });
                handled += 1;
            }
        }
    }
    Ok(Json(json!({"ok": true, "handled": handled})))
}

async fn send_whatsapp(api_base: &str, phone_id: &str, token: &str, to: &str, text: &str) {
    let url = format!(
        "{}/{}/messages",
        api_base.trim_end_matches('/'),
        phone_id
    );
    let client = reqwest::Client::new();
    for part in split_message(text, 4096) {
        let result = client
            .post(&url)
            .bearer_auth(token)
            .json(&json!({
                "messaging_product": "whatsapp",
                "to": to,
                "type": "text",
                "text": {"body": part}
            }))
            .send()
            .await;
        match result {
            Ok(resp) if !resp.status().is_success() => {
                tracing::warn!(status = %resp.status(), "WhatsApp send failed");
            }
            Err(e) => tracing::warn!("WhatsApp send transport error: {e}"),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn long_messages_split_on_utf8_boundaries() {
        let text = "é".repeat(5000);
        let parts = split_message(&text, 4096);
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|p| p.len() <= 4096));
        assert!(parts.iter().all(|p| std::str::from_utf8(p.as_bytes()).is_ok()));
        assert_eq!(parts.concat(), text);
        assert!(split_message("", 4096).is_empty());
    }

    #[test]
    fn channel_updates_are_deduped_and_bounded() {
        let seen = Arc::new(Mutex::new(VecDeque::new()));
        assert!(claim_update(seen.clone(), "a".into()));
        assert!(!claim_update(seen.clone(), "a".into()));
        for i in 0..2050 {
            claim_update(seen.clone(), format!("k{i}"));
        }
        assert_eq!(seen.lock().unwrap().len(), 2048);
        assert!(!claim_update(seen.clone(), "k2049".into()));
        assert!(claim_update(seen.clone(), "a".into()));
    }

    #[test]
    fn slack_signature_is_checked_over_the_raw_body() {
        use hmac::{Hmac, Mac};
        use sha2::Sha256;
        let env = format!("HADAL_SLACK_TEST_SECRET_{}", uuid::Uuid::new_v4().simple());
        unsafe { std::env::set_var(&env, "test-secret") };
        let body = br#"{"type":"url_verification","challenge":"x"}"#;
        let timestamp = chrono::Utc::now().timestamp().to_string();
        let mut mac = Hmac::<Sha256>::new_from_slice(b"test-secret").unwrap();
        mac.update(format!("v0:{timestamp}:").as_bytes());
        mac.update(body);
        let signature = format!("v0={}", hex::encode(mac.finalize().into_bytes()));

        let mut headers = HeaderMap::new();
        headers.insert("x-slack-request-timestamp", timestamp.parse().unwrap());
        headers.insert("x-slack-signature", signature.parse().unwrap());
        assert!(verify_slack(&headers, body, &env).is_ok());

        headers.insert("x-slack-signature", "v0=bad".parse().unwrap());
        assert!(verify_slack(&headers, body, &env).is_err());
        unsafe { std::env::remove_var(&env) };
    }

    #[test]
    fn whatsapp_signature_is_checked_over_the_raw_body() {
        use hmac::{Hmac, Mac};
        use sha2::Sha256;
        let env = format!("HADAL_WHATSAPP_TEST_SECRET_{}", uuid::Uuid::new_v4().simple());
        unsafe { std::env::set_var(&env, "wa-secret") };
        let body = br#"{"entry":[]}"#;
        let mut mac = Hmac::<Sha256>::new_from_slice(b"wa-secret").unwrap();
        mac.update(body);
        let signature = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));
        let mut headers = HeaderMap::new();
        headers.insert("x-hub-signature-256", signature.parse().unwrap());
        assert!(verify_whatsapp(&headers, body, &env).is_ok());
        headers.insert("x-hub-signature-256", "sha256=00".parse().unwrap());
        assert!(verify_whatsapp(&headers, body, &env).is_err());
        unsafe { std::env::remove_var(&env) };
    }

    #[test]
    fn discord_signature_is_checked_over_timestamp_and_body() {
        use ed25519_dalek::{Signer, SigningKey};
        let signing = SigningKey::from_bytes(&[7u8; 32]);
        let env = format!("HADAL_DISCORD_TEST_KEY_{}", uuid::Uuid::new_v4().simple());
        unsafe { std::env::set_var(&env, hex::encode(signing.verifying_key().to_bytes())) };
        let body = br#"{"type":1}"#;
        let timestamp = "1700000000";
        let mut message = timestamp.as_bytes().to_vec();
        message.extend_from_slice(body);
        let signature = signing.sign(&message);

        let mut headers = HeaderMap::new();
        headers.insert("x-signature-timestamp", timestamp.parse().unwrap());
        headers.insert(
            "x-signature-ed25519",
            hex::encode(signature.to_bytes()).parse().unwrap(),
        );
        assert!(verify_discord(&headers, body, &env).is_ok());

        headers.insert("x-signature-ed25519", "00".parse().unwrap());
        assert!(verify_discord(&headers, body, &env).is_err());
        unsafe { std::env::remove_var(&env) };
    }

    #[tokio::test]
    async fn whatsapp_media_downloads_to_the_workspace() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let server_base = base.clone();
        let server = tokio::spawn(async move {
            for i in 0..2 {
                let (socket, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(socket);
                let mut request_line = String::new();
                reader.read_line(&mut request_line).await.unwrap();
                let mut headers = BTreeMap::new();
                loop {
                    let mut line = String::new();
                    let n = reader.read_line(&mut line).await.unwrap();
                    if n == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                    }
                }
                assert_eq!(headers.get("authorization").map(String::as_str), Some("Bearer media-token"));
                let payload = if i == 0 {
                    format!(r#"{{"url":"{server_base}/file","mime_type":"image/jpeg","file_size":5}}"#)
                } else {
                    "hello".to_string()
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/octet-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                let mut socket = reader.into_inner();
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });

        let workspace = std::env::temp_dir().join(format!("hadal-wa-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&workspace).unwrap();
        let media = WhatsAppMedia {
            id: "media-1".into(),
            mime_type: Some("image/jpeg".into()),
            filename: None,
            caption: Some("a caption".into()),
        };
        let path = download_whatsapp_media(&base, "media-token", &media, &workspace)
            .await
            .expect("media download");
        assert!(path.starts_with("uploads/"), "{path}");
        assert!(path.ends_with("-file.jpg"), "{path}");
        let full = workspace.join(&path);
        assert_eq!(std::fs::read(&full).unwrap(), b"hello");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&full).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        server.await.unwrap();
        std::fs::remove_dir_all(workspace).ok();
    }
}
