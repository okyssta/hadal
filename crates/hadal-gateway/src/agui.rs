//! AG-UI server adapter.
//!
//! This is intentionally small: it translates a `RunAgentInput` into one Hadal
//! turn and streams the assistant text back as AG-UI events. Hadal executes its
//! own tools server-side; AG-UI `tools` are not forwarded because Hadal already
//! owns its workspace tool registry. The endpoint is disabled unless
//! `HADAL_AGUI_SECRET` is set, and it uses auto-approval: expose it only on a
//! trusted network or behind an authenticating proxy.

use std::convert::Infallible;
use std::sync::Arc;

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::sse::{Event, KeepAlive, Sse},
    Json,
};
use futures_util::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use uuid::Uuid;

use hadal_core::agent::AutoApprover;
use hadal_core::events::AgentEvent;
use hadal_core::store::ConversationStore;

use crate::AppState;

#[derive(Debug, Deserialize)]
pub struct RunInput {
    #[serde(rename = "threadId")]
    pub thread_id: String,
    #[serde(rename = "runId")]
    pub run_id: String,
    #[serde(default)]
    pub messages: Vec<AguiMessage>,
}

#[derive(Debug, Deserialize)]
pub struct AguiMessage {
    pub role: String,
    pub content: Value,
}

fn reject(status: StatusCode, message: &str) -> (StatusCode, Json<Value>) {
    (status, Json(json!({"error": message})))
}

fn user_text(m: &AguiMessage) -> String {
    match &m.content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| {
                p.get("text")
                    .and_then(Value::as_str)
                    .or_else(|| p.get("content").and_then(Value::as_str))
            })
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

async fn session_for(state: &AppState, thread_id: &str) -> hadal_core::Result<Uuid> {
    let key = format!("agui:thread:{thread_id}");
    if let Some(existing) = state.store.get_kv(&key).await? {
        if let Ok(id) = Uuid::parse_str(&existing) {
            if state.store.get_session(id).await?.is_some() {
                return Ok(id);
            }
        }
    }
    let title = format!(
        "AG-UI {}",
        thread_id.chars().take(8).collect::<String>()
    );
    let session = state.agent.create_session(&title).await?;
    state.store.set_kv(&key, &session.id.to_string()).await?;
    Ok(session.id)
}

/// `POST /agui` — AG-UI RunAgentInput, SSE response.
pub async fn run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<RunInput>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, (StatusCode, Json<Value>)> {
    let expected = std::env::var("HADAL_AGUI_SECRET")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| reject(StatusCode::SERVICE_UNAVAILABLE, "AG-UI is not enabled"))?;
    let supplied = headers
        .get("x-hadal-agui-secret")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if supplied != expected {
        return Err(reject(StatusCode::UNAUTHORIZED, "invalid AG-UI secret"));
    }
    if input.thread_id.trim().is_empty() || input.run_id.trim().is_empty() {
        return Err(reject(StatusCode::BAD_REQUEST, "threadId and runId are required"));
    }
    let text = input
        .messages
        .iter()
        .rev()
        .find(|m| m.role == "user")
        .map(user_text)
        .unwrap_or_default();
    if text.trim().is_empty() {
        return Err(reject(StatusCode::BAD_REQUEST, "no user message"));
    }

    let sid = session_for(&state, &input.thread_id)
        .await
        .map_err(|e| reject(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))?;
    let (tx, rx) = mpsc::channel::<Result<Event, Infallible>>(256);
    let message_id = Uuid::new_v4().to_string();
    let thread_id = input.thread_id.clone();
    let run_id = input.run_id.clone();

    let start = json!({
        "type": "RUN_STARTED",
        "threadId": thread_id,
        "runId": run_id,
        "protocolVersion": "1.0",
    });
    send(&tx, start).await;
    send(
        &tx,
        json!({
            "type": "TEXT_MESSAGE_START",
            "messageId": message_id,
            "role": "assistant",
        }),
    )
    .await;

    let state2 = state.clone();
    let thread2 = thread_id.clone();
    let run2 = run_id.clone();
    let message2 = message_id.clone();
    tokio::spawn(async move {
        let events = state2.bus.sender(sid);
        let mut rx = events.subscribe();
        let agent = state2.agent.clone();
        let runner = tokio::spawn(async move {
            agent
                .run_turn_with_approver(sid, text, events, Arc::new(AutoApprover))
                .await
        });

        let mut finished: Option<AgentEvent> = None;
        loop {
            match rx.recv().await {
                Ok(AgentEvent::Delta { text, .. }) => {
                    send(
                        &tx,
                        json!({
                            "type": "TEXT_MESSAGE_CONTENT",
                            "messageId": message2,
                            "delta": text,
                        }),
                    )
                    .await;
                }
                Ok(AgentEvent::ToolCall {
                    call_id,
                    name,
                    arguments,
                    ..
                }) => {
                    send(
                        &tx,
                        json!({
                            "type": "TOOL_CALL_START",
                            "toolCallId": call_id,
                            "toolCallName": name,
                            "parentMessageId": message2,
                        }),
                    )
                    .await;
                    send(
                        &tx,
                        json!({
                            "type": "TOOL_CALL_ARGS",
                            "toolCallId": call_id,
                            "delta": arguments.to_string(),
                        }),
                    )
                    .await;
                    send(&tx, json!({"type": "TOOL_CALL_END", "toolCallId": call_id})).await;
                }
                Ok(AgentEvent::ToolResult {
                    call_id,
                    output,
                    is_error,
                    ..
                }) => {
                    send(
                        &tx,
                        json!({
                            "type": "TOOL_CALL_RESULT",
                            "messageId": Uuid::new_v4().to_string(),
                            "toolCallId": call_id,
                            "content": output,
                            "role": "tool",
                            "isError": is_error,
                        }),
                    )
                    .await;
                }
                Ok(AgentEvent::Error { message, .. }) => {
                    send(
                        &tx,
                        json!({"type": "RUN_ERROR", "message": message, "runId": run2}),
                    )
                    .await;
                    break;
                }
                Ok(event @ AgentEvent::TurnFinished { .. }) => {
                    finished = Some(event);
                    break;
                }
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
            }
        }
        let outcome = runner.await;
        send(
            &tx,
            json!({"type": "TEXT_MESSAGE_END", "messageId": message2}),
        )
        .await;
        match outcome {
            Ok(Ok(_)) if finished.is_some() => {
                send(
                    &tx,
                    json!({
                        "type": "RUN_FINISHED",
                        "threadId": thread2,
                        "runId": run2,
                        "protocolVersion": "1.0",
                    }),
                )
                .await;
            }
            Ok(Err(e)) => {
                send(
                    &tx,
                    json!({"type": "RUN_ERROR", "message": e.to_string(), "runId": run2}),
                )
                .await;
            }
            Ok(Ok(_)) => {
                send(
                    &tx,
                    json!({"type": "RUN_ERROR", "message": "turn ended without a terminal event", "runId": run2}),
                )
                .await;
            }
            Err(e) => {
                send(
                    &tx,
                    json!({"type": "RUN_ERROR", "message": format!("turn task failed: {e}"), "runId": run2}),
                )
                .await;
            }
        }
        state2.bus.sweep();
    });

    Ok(Sse::new(ReceiverStream::new(rx)).keep_alive(KeepAlive::default()))
}

async fn send(tx: &mpsc::Sender<Result<Event, Infallible>>, value: Value) {
    let _ = tx.send(Ok(Event::default().data(value.to_string()))).await;
}
