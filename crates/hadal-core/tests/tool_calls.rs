//! Each provider's tool loop on the wire: a local server streams a tool call,
//! and the follow-up request is checked for what the API requires back.

use hadal_core::config::{ProviderConfig, ProviderKind};
use hadal_core::model::{ChatMessage, ChatOutcome, ChatRequest, Effort, ToolSpec};
use hadal_core::provider::{Provider, build_provider};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

/// Answer one request per payload and return the request bodies.
async fn serve(payloads: Vec<String>) -> (String, tokio::task::JoinHandle<Vec<Value>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = tokio::spawn(async move {
        let mut bodies = Vec::new();
        for payload in payloads {
            let (socket, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(socket);
            let mut length = 0;
            loop {
                let mut line = String::new();
                let n = reader.read_line(&mut line).await.unwrap();
                if n == 0 || line == "\r\n" {
                    break;
                }
                let line = line.to_ascii_lowercase();
                if let Some(value) = line.strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).await.unwrap();
            bodies.push(serde_json::from_slice(&body).unwrap());
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}",
                payload.len()
            );
            reader
                .into_inner()
                .write_all(response.as_bytes())
                .await
                .unwrap();
        }
        bodies
    });
    (url, handle)
}

fn sse(events: &[Value]) -> String {
    events.iter().map(|e| format!("data: {e}\n\n")).collect()
}

fn provider(kind: ProviderKind, url: &str) -> Arc<dyn Provider> {
    let pc = ProviderConfig {
        kind,
        base_url: url.into(),
        api_key: Some("test-key".into()),
        default_model: "m".into(),
        ..Default::default()
    };
    build_provider("test", &pc).unwrap()
}

fn request(model: &str, messages: Vec<ChatMessage>) -> ChatRequest {
    ChatRequest {
        model: model.into(),
        messages,
        tools: vec![ToolSpec {
            name: "read_file".into(),
            description: "read".into(),
            parameters: json!({"type": "object", "additionalProperties": false}),
        }],
        temperature: Some(0.2),
        max_tokens: None,
        cache_hint: true,
        reasoning_effort: Some(Effort::High),
        local_agent: None,
    }
}

async fn send(provider: &Arc<dyn Provider>, req: ChatRequest) -> ChatOutcome {
    let (tx, mut rx) = mpsc::channel(64);
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let outcome = provider.stream_chat(req, tx).await.unwrap();
    drain.await.unwrap();
    outcome
}

/// What the agent appends after a reply with a tool call.
fn follow_up(mut history: Vec<ChatMessage>, outcome: &ChatOutcome) -> Vec<ChatMessage> {
    let mut assistant = ChatMessage::assistant(outcome.content.clone());
    assistant.tool_calls = outcome.tool_calls.clone();
    assistant.reasoning = Some(outcome.reasoning.clone());
    assistant.replay = outcome.replay.clone();
    history.push(assistant);
    for call in &outcome.tool_calls {
        history.push(ChatMessage::tool(&call.id, &call.name, "contents"));
    }
    history
}

/// Run one tool step and return (first outcome, the two request bodies).
async fn tool_step(
    kind: ProviderKind,
    model: &str,
    reply: String,
    done: String,
) -> (ChatOutcome, Vec<Value>) {
    let (url, server) = serve(vec![reply, done]).await;
    let provider = provider(kind, &url);
    let history = vec![ChatMessage::user("read it")];
    let outcome = send(&provider, request(model, history.clone())).await;
    send(&provider, request(model, follow_up(history, &outcome))).await;
    (outcome, server.await.unwrap())
}

#[tokio::test]
async fn anthropic_returns_signed_thinking_with_the_tool_result() {
    let reply = sse(&[
        json!({"type": "message_start", "message": {"id": "m1", "usage":
            {"input_tokens": 3, "cache_creation_input_tokens": 100}}}),
        json!({"type": "content_block_start", "index": 0,
            "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
        json!({"type": "content_block_delta", "index": 0,
            "delta": {"type": "thinking_delta", "thinking": "look first"}}),
        json!({"type": "content_block_delta", "index": 0,
            "delta": {"type": "signature_delta", "signature": "SIG"}}),
        json!({"type": "content_block_start", "index": 1,
            "content_block": {"type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {}}}),
        json!({"type": "content_block_delta", "index": 1,
            "delta": {"type": "input_json_delta", "partial_json": "{\"path\":"}}),
        json!({"type": "content_block_delta", "index": 1,
            "delta": {"type": "input_json_delta", "partial_json": "\"a.txt\"}"}}),
        json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}}),
    ]);
    let done = sse(&[json!({"type": "message_stop"})]);
    let (outcome, bodies) =
        tool_step(ProviderKind::Anthropic, "claude-opus-5-6", reply, done).await;

    assert_eq!(outcome.tool_calls[0].arguments, r#"{"path":"a.txt"}"#);
    assert_eq!(outcome.usage.input_tokens, 103);
    // Current models take effort, not a thinking budget, and no temperature.
    assert_eq!(bodies[0]["thinking"]["type"], "adaptive");
    assert_eq!(bodies[0]["output_config"]["effort"], "high");
    assert!(bodies[0].get("temperature").is_none());
    assert_eq!(
        bodies[1]["messages"][1]["content"],
        json!([
            {"type": "thinking", "thinking": "look first", "signature": "SIG"},
            {"type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {"path": "a.txt"}},
        ])
    );
    let result = &bodies[1]["messages"][2]["content"][0];
    assert_eq!(result["tool_use_id"], "toolu_1");
    assert_eq!(result["cache_control"]["type"], "ephemeral");
}

#[tokio::test]
async fn anthropic_older_models_keep_the_budget_below_max_tokens() {
    let done = sse(&[json!({"type": "message_stop"})]);
    let (url, server) = serve(vec![done]).await;
    let provider = provider(ProviderKind::Anthropic, &url);
    let mut req = request("claude-haiku-4-5", vec![ChatMessage::user("hi")]);
    req.max_tokens = Some(4096);
    send(&provider, req).await;

    let body = &server.await.unwrap()[0];
    assert_eq!(body["thinking"]["type"], "enabled");
    assert!(body.get("output_config").is_none());
    let budget = body["thinking"]["budget_tokens"].as_u64().unwrap();
    assert!(body["max_tokens"].as_u64().unwrap() > budget);
}

#[tokio::test]
async fn anthropic_off_never_disables_thinking_where_that_is_refused() {
    let done = sse(&[json!({"type": "message_stop"})]);
    let (url, server) = serve(vec![done.clone(), done]).await;
    let provider = provider(ProviderKind::Anthropic, &url);
    for model in ["claude-sonnet-5-6", "claude-sonnet-4-6"] {
        let mut req = request(model, vec![ChatMessage::user("hi")]);
        req.reasoning_effort = Some(Effort::Off);
        send(&provider, req).await;
    }

    let bodies = server.await.unwrap();
    assert!(bodies[0].get("thinking").is_none());
    assert_eq!(bodies[0]["output_config"]["effort"], "low");
    assert_eq!(bodies[1]["thinking"]["type"], "disabled");
}

#[tokio::test]
async fn gemini_returns_the_thought_signature_on_the_same_part() {
    let reply = sse(&[json!({"candidates": [{"content": {"parts": [
        {"functionCall": {"id": "fc-1", "name": "read_file", "args": {"path": "a"}},
         "thoughtSignature": "SIG"},
        {"functionCall": {"name": "read_file", "args": {"path": "b"}}},
    ]}, "finishReason": "STOP"}]})]);
    let done = sse(&[
        json!({"candidates": [{"content": {"parts": [{"text": "ok"}]}, "finishReason": "STOP"}]}),
    ]);
    let (outcome, bodies) = tool_step(ProviderKind::Gemini, "gemini-3-pro", reply, done).await;

    assert_ne!(outcome.tool_calls[0].id, outcome.tool_calls[1].id);
    let declaration = &bodies[0]["tools"][0]["functionDeclarations"][0];
    assert_eq!(
        declaration["parametersJsonSchema"]["additionalProperties"],
        false
    );
    assert!(declaration.get("parameters").is_none());
    let model = &bodies[1]["contents"][1]["parts"];
    assert_eq!(model[0]["thoughtSignature"], "SIG");
    assert!(model[1].get("thoughtSignature").is_none());
    let results = &bodies[1]["contents"][2]["parts"];
    assert_eq!(results[0]["functionResponse"]["id"], "fc-1");
    // The second call had no id from Gemini, so none is sent back.
    assert!(results[1]["functionResponse"].get("id").is_none());
}

#[tokio::test]
async fn deepseek_gets_its_reasoning_back_and_separates_unindexed_calls() {
    let call = |id: &str, args: &str| {
        json!({"choices": [{"delta": {"tool_calls":
            [{"id": id, "function": {"name": "read_file", "arguments": args}}]}}]})
    };
    let reply = sse(&[
        json!({"choices": [{"delta": {"reasoning_content": "think"}}]}),
        call("a", r#"{"path":"a"}"#),
        call("b", r#"{"path":"b"}"#),
    ]);
    let done = sse(&[json!({"choices": [{"delta": {"content": "ok"}}]})]);
    let (outcome, bodies) = tool_step(ProviderKind::Openai, "deepseek-reasoner", reply, done).await;

    assert_eq!(outcome.tool_calls.len(), 2);
    assert_eq!(outcome.tool_calls[1].arguments, r#"{"path":"b"}"#);
    assert_eq!(bodies[1]["messages"][1]["reasoning_content"], "think");
}

#[tokio::test]
async fn other_openai_compatible_models_are_not_sent_reasoning() {
    let done = sse(&[json!({"choices": [{"delta": {"content": "ok"}}]})]);
    let (url, server) = serve(vec![done]).await;
    let provider = provider(ProviderKind::Openai, &url);
    let mut assistant = ChatMessage::assistant("hi");
    assistant.reasoning = Some("private".into());
    let history = vec![ChatMessage::user("a"), assistant, ChatMessage::user("b")];
    send(&provider, request("llama", history)).await;

    let body = &server.await.unwrap()[0];
    assert!(body["messages"][1].get("reasoning_content").is_none());
}
