use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, FromRequestParts, State};
use axum::http::{header, request::Parts, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;
use uuid::Uuid;

use hadal_core::agent::Agent;
use hadal_core::config::{BotConfig, Config};
use hadal_core::events::AgentEvent;
use hadal_core::store::ConversationStore;
use hadal_store::SqliteStore;
use tokio::sync::RwLock;

pub mod agui;
pub mod api;
pub mod broker;
pub mod channels;
mod scheduler;
pub mod ws;

pub use broker::ApprovalBroker;

/// Failed pairing attempts per client address in a sliding minute. This is a
/// blunt anti-bruteforce guard, not an account lockout: a successful pair
/// clears the counter.
#[derive(Default)]
pub struct PairLimiter {
    attempts: Mutex<HashMap<IpAddr, (u32, Instant)>>,
}

impl PairLimiter {
    pub fn allow(&self, ip: IpAddr) -> bool {
        let mut map = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if map.len() > 512 {
            map.retain(|_, (_, started)| now.duration_since(*started) < Duration::from_secs(60));
        }
        let entry = map.entry(ip).or_insert((0, now));
        if now.duration_since(entry.1) >= Duration::from_secs(60) {
            *entry = (0, now);
        }
        if entry.0 >= 8 {
            return false;
        }
        entry.0 += 1;
        true
    }

    pub fn clear(&self, ip: IpAddr) {
        self.attempts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&ip);
    }
}

#[derive(Clone)]
pub struct AppState {
    pub agent: Arc<Agent>,
    pub store: Arc<SqliteStore>,
    pub config: Arc<Config>,
    pub paths: Arc<PathBuf>,
    pub bus: Arc<EventBus>,
    pub approvals: Arc<ApprovalBroker>,
    pub pairing_code: Arc<RwLock<String>>,
    pub started: Instant,
    pub server_name: String,
    pub environment_id: String,
    /// Runtime bot registry, persisted in SQLite KV and seeded from config once.
    pub bots: Arc<RwLock<Vec<BotConfig>>>,
    pub pair_limiter: Arc<PairLimiter>,
    /// Recent inbound message ids per channel, bounded to keep retries from
    /// running the same turn twice without growing memory.
    pub channel_seen: Arc<Mutex<VecDeque<String>>>,
}

#[derive(Default)]
pub struct EventBus {
    map: Mutex<HashMap<Uuid, broadcast::Sender<AgentEvent>>>,
}

impl EventBus {
    pub fn sender(&self, session: Uuid) -> broadcast::Sender<AgentEvent> {
        let mut map = self.map.lock().expect("event bus lock");
        map.entry(session)
            .or_insert_with(|| broadcast::channel(512).0)
            .clone()
    }

    pub fn subscribe(&self, session: Uuid) -> broadcast::Receiver<AgentEvent> {
        self.sender(session).subscribe()
    }

    /// Drop channels nobody is listening to. Without this, every abandoned
    /// session keeps its broadcast ring buffer alive for the process lifetime.
    pub fn sweep(&self) {
        if let Ok(mut map) = self.map.lock() {
            map.retain(|_, sender| sender.receiver_count() > 0);
        }
    }
}

pub struct Auth {
    pub device: String,
}

impl FromRequestParts<AppState> for Auth {
    type Rejection = (StatusCode, Json<Value>);

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        if state.config.server.trust_loopback {
            if let Some(ConnectInfo(addr)) = parts.extensions.get::<ConnectInfo<SocketAddr>>() {
                if addr.ip().is_loopback() {
                    return Ok(Auth {
                        device: "loopback".into(),
                    });
                }
            }
        }
        let token = bearer(&parts.headers)
            .or_else(|| subprotocol_token(&parts.headers))
            .or_else(|| query_token(parts.uri.query()));
        let Some(token) = token else {
            return Err((
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": "pair this device first"})),
            ));
        };
        let hash = hash_token(&token);
        match state.store.device_name_for_token(&hash).await {
            Ok(Some(name)) => Ok(Auth { device: name }),
            _ => Err((
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": "invalid device token"})),
            )),
        }
    }
}

/// Browsers cannot set an Authorization header on a WebSocket. They send the
/// token as a subprotocol (`hadal.auth.<token>`) so it stays out of the URL.
fn subprotocol_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get("sec-websocket-protocol")
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| {
            raw.split(',')
                .map(str::trim)
                .find_map(|p| p.strip_prefix("hadal.auth.").map(str::to_string))
        })
}

fn bearer(headers: &HeaderMap) -> Option<String> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            headers
                .get("x-hadal-token")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        })
}

fn query_token(query: Option<&str>) -> Option<String> {
    let q = query?;
    q.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        if k == "token" {
            Some(percent_decode(v))
        } else {
            None
        }
    })
}

fn percent_decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(b as char);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

pub fn hash_token(token: &str) -> String {
    let mut h = Sha256::new();
    h.update(token.as_bytes());
    hex::encode(h.finalize())
}

pub fn generate_pairing_code() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let bytes: [u8; 10] = rand::random();
    let code: String = bytes
        .iter()
        .map(|b| ALPHABET[*b as usize % ALPHABET.len()] as char)
        .collect();
    format!("{}-{}", &code[..5], &code[5..])
}

pub fn generate_token() -> String {
    let bytes: [u8; 32] = rand::random();
    hex::encode(bytes)
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/manifest.webmanifest", get(manifest))
        .route("/sw.js", get(service_worker))
        .route("/icon.svg", get(icon))
        .route("/icon.png", get(icon_png))
        .route("/apple-touch-icon.png", get(apple_icon))
        .route("/favicon-32.png", get(favicon))
        .route("/fonts/playfair-display-400.woff2", get(display_font))
        .route("/.well-known/hadal", get(well_known))
        .route("/api/health", get(api::health))
        .route("/api/pair", post(api::pair))
        .route("/api/sessions", get(api::list_sessions).post(api::create_session_handler))
        .route(
            "/api/sessions/{id}",
            get(api::get_session).delete(api::delete_session).patch(api::rename_session),
        )
        .route("/api/sessions/{id}/export", get(api::export_session))
        .route("/api/sessions/{id}/prompt", post(api::prompt))
        .route("/api/sessions/{id}/cancel", post(api::cancel_session))
        .route("/api/sessions/{id}/regenerate", post(api::regenerate))
        .route("/api/sessions/{id}/fork", post(api::fork_session))
        .route(
            "/api/attachments",
            post(api::upload_attachment)
                .layer(axum::extract::DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .route(
            "/api/schedules",
            get(api::list_schedules).post(api::create_schedule),
        )
        .route("/api/schedules/{id}", delete(api::delete_schedule))
        .route("/api/schedules/{id}/run", post(api::run_schedule_now))
        .route("/api/schedules/{id}/toggle", post(api::toggle_schedule))
        .route("/api/turns/{id}", get(api::turn))
        .route("/api/approvals/{id}", post(api::approval))
        .route("/api/providers", get(api::providers))
        .route("/api/providers/{id}/models", get(api::provider_models))
        .route("/api/bots", get(api::bots).post(api::upsert_bot))
        .route("/api/bots/{id}", axum::routing::delete(api::delete_bot))
        .route("/api/stats", get(api::stats))
        .route("/api/search", get(api::search))
        .route("/api/audit", get(api::audit))
        .route("/api/profiling", get(api::profiling))
        .route("/api/models", get(api::models))
        .route("/api/memory", get(api::memory_search).post(api::memory_write))
        .route(
            "/api/memory/{id}",
            axum::routing::delete(api::memory_delete).patch(api::memory_update),
        )
        .route("/api/tools", get(api::tools))
        .route("/api/artifacts", get(api::artifacts))
        .route("/api/artifacts/file", get(api::artifact_file))
        .route("/api/artifacts/download", get(api::artifact_download))
        .route("/api/screen", get(api::screen))
        .route("/api/devices", get(api::devices))
        .route("/api/devices/{id}", axum::routing::delete(api::remove_device))
        .route("/api/config", get(api::config))
        .route("/channels/webhook", post(channels::webhook))
        .route("/channels/telegram", post(channels::telegram))
        .route("/channels/slack", post(channels::slack))
        .route("/channels/discord", post(channels::discord))
        .route(
            "/channels/whatsapp",
            get(channels::whatsapp_verify).post(channels::whatsapp),
        )
        .route("/agui", post(agui::run))
        .route("/ws", get(ws::handler))
        .with_state(state)
        .layer(axum::middleware::from_fn(security_headers))
}

async fn security_headers(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        HeaderName::from_static("content-security-policy"),
        HeaderValue::from_static(
            "default-src 'self'; img-src 'self' data: blob:; \
             style-src 'self' 'unsafe-inline'; script-src 'self' 'unsafe-inline'; \
             connect-src 'self' ws: wss:; font-src 'self'; worker-src 'self'; \
             manifest-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'",
        ),
    );
    headers.insert(
        HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static("camera=(), microphone=(), geolocation=()"),
    );
    response
}

async fn index() -> axum::response::Html<&'static str> {
    axum::response::Html(include_str!("../../../apps/web/index.html"))
}

async fn manifest() -> impl axum::response::IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "application/manifest+json",
        )],
        include_str!("../../../apps/web/manifest.webmanifest"),
    )
}

async fn service_worker() -> impl axum::response::IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "application/javascript",
        )],
        include_str!("../../../apps/web/sw.js"),
    )
}

async fn icon() -> impl axum::response::IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE, "image/svg+xml")],
        include_str!("../../../apps/web/icon.svg"),
    )
}

async fn icon_png() -> impl axum::response::IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE, "image/png")],
        include_bytes!("../../../apps/web/icon.png").as_slice(),
    )
}

async fn apple_icon() -> impl axum::response::IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE, "image/png")],
        include_bytes!("../../../apps/web/icon-180.png").as_slice(),
    )
}

async fn favicon() -> impl axum::response::IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE, "image/png")],
        include_bytes!("../../../apps/web/icon-32.png").as_slice(),
    )
}

async fn display_font() -> impl axum::response::IntoResponse {
    (
        [
            (axum::http::header::CONTENT_TYPE, "font/woff2"),
            (
                axum::http::header::CACHE_CONTROL,
                "public, max-age=31536000, immutable",
            ),
        ],
        include_bytes!("../../../apps/web/fonts/playfair-display-400.woff2").as_slice(),
    )
}

/// Stable identity for connection pinning: a client that saved this server
/// refuses a different environment that reuses the same hostname.
async fn well_known(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "name": "hadal",
        "environment_id": state.environment_id,
        "server": state.server_name,
        "version": env!("CARGO_PKG_VERSION"),
        "capabilities": {
            "chat": true,
            "websocket": true,
            "mcp": true,
            "pairing": true,
            "channels": true,
            "bots": true,
            "agui": std::env::var("HADAL_AGUI_SECRET")
                .map(|v| !v.trim().is_empty())
                .unwrap_or(false),
        }
    }))
}

pub async fn serve(state: AppState, addr: SocketAddr) -> anyhow::Result<()> {
    scheduler::spawn(state.clone());
    let app = build_router(state.clone());
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!("Hadal gateway listening on http://{addr}");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;
    Ok(())
}

/// Convenience for tests and embedded use.
pub async fn serve_listener(state: AppState, listener: tokio::net::TcpListener) -> anyhow::Result<()> {
    let app = build_router(state);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;
    Ok(())
}

pub async fn new_state(
    config: Config,
    paths: PathBuf,
    store: Arc<SqliteStore>,
    agent: Agent,
    pairing_code: String,
    approvals: Arc<ApprovalBroker>,
) -> AppState {
    let environment_id = match store.get_kv("environment_id").await {
        Ok(Some(id)) => id,
        _ => {
            let id = Uuid::new_v4().to_string();
            let _ = store.set_kv("environment_id", &id).await;
            id
        }
    };
    if let Ok(n) = store.interrupt_open_turns().await {
        if n > 0 {
            tracing::warn!(turns = n, "marked unfinished turns as interrupted after restart");
        }
    }
    let bots = match store.get_kv("bots").await {
        Ok(Some(raw)) => serde_json::from_str::<Vec<BotConfig>>(&raw).unwrap_or_else(|e| {
            tracing::warn!("invalid persisted bot registry: {e}");
            config.bots.clone()
        }),
        _ => {
            let seeds = config.bots.clone();
            if let Ok(raw) = serde_json::to_string(&seeds) {
                let _ = store.set_kv("bots", &raw).await;
            }
            seeds
        }
    };
    AppState {
        agent: Arc::new(agent),
        store,
        config: Arc::new(config),
        paths: Arc::new(paths),
        bus: Arc::new(EventBus::default()),
        approvals,
        pairing_code: Arc::new(RwLock::new(pairing_code)),
        started: Instant::now(),
        server_name: hostname(),
        environment_id,
        bots: Arc::new(RwLock::new(bots)),
        pair_limiter: Arc::new(PairLimiter::default()),
        channel_seen: Arc::new(Mutex::new(VecDeque::new())),
    }
}

fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "hadal".into())
}

/// Create a session through the agent so provider/model resolution is shared.
pub async fn create_session(state: &AppState, title: &str) -> hadal_core::Result<hadal_core::store::Session> {
    state.agent.create_session(title).await
}

pub async fn session_exists(state: &AppState, id: Uuid) -> bool {
    matches!(state.store.get_session(id).await, Ok(Some(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn event_bus_drops_abandoned_sessions() {
        let bus = EventBus::default();
        let sid = Uuid::new_v4();
        let _tx = bus.sender(sid);
        assert_eq!(bus.map.lock().unwrap().len(), 1);
        // No receiver yet: the channel is disposable.
        bus.sweep();
        assert_eq!(bus.map.lock().unwrap().len(), 0);

        let rx = bus.subscribe(sid);
        bus.sweep();
        assert_eq!(bus.map.lock().unwrap().len(), 1, "live subscriber keeps the channel");
        drop(rx);
        bus.sweep();
        assert_eq!(bus.map.lock().unwrap().len(), 0, "last receiver gone frees it");
    }
}
