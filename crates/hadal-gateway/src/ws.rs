use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use uuid::Uuid;

use hadal_core::agent::ApprovalDecision;

use crate::{AppState, Auth};

pub async fn handler(
    ws: WebSocketUpgrade,
    headers: axum::http::HeaderMap,
    State(state): State<AppState>,
    _auth: Auth,
) -> axum::response::Response {
    if !origin_allowed(&headers) {
        return (
            axum::http::StatusCode::FORBIDDEN,
            "cross-origin websocket refused",
        )
            .into_response();
    }
    ws.protocols(["hadal-v1"])
        .on_upgrade(move |socket| run(socket, state))
}

/// Browsers attach Origin. Native clients usually do not. When it is present it
/// must match Host, so a page on another origin cannot drive the local gateway.
fn origin_allowed(headers: &axum::http::HeaderMap) -> bool {
    let Some(origin) = headers.get("origin").and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let Some(host) = headers.get("host").and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let authority = origin
        .split("://")
        .nth(1)
        .unwrap_or("")
        .split('/')
        .next()
        .unwrap_or("");
    authority.eq_ignore_ascii_case(host)
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientMsg {
    Subscribe { session_id: String },
    Prompt {
        session_id: String,
        text: String,
        #[serde(default)]
        idempotency_key: Option<String>,
    },
    Approval { approval_id: String, decision: String },
    Ping,
}

async fn run(mut socket: WebSocket, state: AppState) {
    let (out_tx, mut out_rx) = mpsc::channel::<Value>(512);
    let mut forwarder: Option<tokio::task::JoinHandle<()>> = None;

    let hello = json!({
        "type": "hello",
        "server": state.server_name,
        "version": env!("CARGO_PKG_VERSION"),
    });
    let _ = socket.send(Message::Text(hello.to_string().into())).await;
    let mut ticker = tokio::time::interval(Duration::from_secs(30));
    ticker.tick().await;

    loop {
        tokio::select! {
            incoming = socket.recv() => {
                let Some(Ok(msg)) = incoming else { break };
                let text = match msg {
                    Message::Text(t) => t.to_string(),
                    Message::Binary(b) => String::from_utf8_lossy(&b).to_string(),
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) => continue,
                };
                let Ok(cmd) = serde_json::from_str::<ClientMsg>(&text) else {
                    let _ = out_tx.send(json!({"type":"error","message":"invalid message"})).await;
                    continue;
                };
                match cmd {
                    ClientMsg::Ping => {
                        let _ = out_tx.send(json!({"type":"pong"})).await;
                    }
                    ClientMsg::Subscribe { session_id } => {
                        let Ok(sid) = Uuid::parse_str(&session_id) else {
                            let _ = out_tx.send(json!({"type":"error","message":"invalid session id"})).await;
                            continue;
                        };
                        if !crate::session_exists(&state, sid).await {
                            let _ = out_tx.send(json!({"type":"error","message":"session not found"})).await;
                            continue;
                        }
                        if let Some(h) = forwarder.take() {
                            h.abort();
                        }
                        let mut rx = state.bus.subscribe(sid);
                        let tx = out_tx.clone();
                        forwarder = Some(tokio::spawn(async move {
                            loop {
                                match rx.recv().await {
                                    Ok(ev) => {
                                        if tx.send(serde_json::to_value(&ev).unwrap_or_else(|_| json!({"type":"error","message":"serialize"}))).await.is_err() {
                                            break;
                                        }
                                    }
                                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                                        let _ = tx.send(json!({"type":"lagged","skipped": n})).await;
                                    }
                                    Err(_) => break,
                                }
                            }
                        }));
                        let _ = out_tx.send(json!({"type":"subscribed","session_id": sid})).await;
                    }
                    ClientMsg::Prompt { session_id, text, idempotency_key } => {
                        let Ok(sid) = Uuid::parse_str(&session_id) else {
                            let _ = out_tx.send(json!({"type":"error","message":"invalid session id"})).await;
                            continue;
                        };
                        if !crate::session_exists(&state, sid).await {
                            let _ = out_tx.send(json!({"type":"error","message":"session not found"})).await;
                            continue;
                        }
                        if text.trim().is_empty() {
                            let _ = out_tx.send(json!({"type":"error","message":"text is required"})).await;
                            continue;
                        }
                        let turn = match state
                            .store
                            .enqueue_turn(sid, &text, idempotency_key.as_deref())
                            .await
                        {
                            Ok(t) => t,
                            Err(e) => {
                                let _ = out_tx.send(json!({"type":"error","message":e.to_string()})).await;
                                continue;
                            }
                        };
                        let claimed = state.store.claim_turn(turn.id).await.unwrap_or(false);
                        let _ = out_tx
                            .send(json!({
                                "type": "turn_status",
                                "turn_id": turn.id,
                                "status": if claimed { "running" } else { turn.status.as_str() },
                            }))
                            .await;
                        if !claimed {
                            continue;
                        }
                        let turn_id = turn.id;
                        let sender = state.bus.sender(sid);
                        let agent = state.agent.clone();
                        let bus = state.bus.clone();
                        let store = state.store.clone();
                        tokio::spawn(async move {
                            let outcome = agent.run_turn(sid, text, sender).await;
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
                    }
                    ClientMsg::Approval { approval_id, decision } => {
                        let d = match decision.as_str() {
                            "allow" | "approve" => ApprovalDecision::Allow,
                            _ => ApprovalDecision::Deny,
                        };
                        state.approvals.resolve(&approval_id, d);
                    }
                }
            }
            out = out_rx.recv() => {
                let Some(v) = out else { break };
                if socket.send(Message::Text(v.to_string().into())).await.is_err() {
                    break;
                }
            }
            _ = ticker.tick() => {
                if socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            }
        }
    }
    if let Some(h) = forwarder {
        h.abort();
    }
    state.bus.sweep();
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};

    #[test]
    fn extracts_a_token_from_the_websocket_subprotocol() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "sec-websocket-protocol",
            HeaderValue::from_static("hadal-v1, hadal.auth.abc123"),
        );
        assert_eq!(crate::subprotocol_token(&headers).as_deref(), Some("abc123"));
    }

    #[test]
    fn ignores_subprotocols_without_the_auth_prefix() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "sec-websocket-protocol",
            HeaderValue::from_static("hadal-v1, other"),
        );
        assert_eq!(crate::subprotocol_token(&headers), None);
        assert_eq!(crate::subprotocol_token(&HeaderMap::new()), None);
    }
}
