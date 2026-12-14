//! Contract tests for every provider preset.
//!
//! Each preset is built from `default_providers()` with its base URL pointed at
//! a local HTTP server that captures the request and returns the wire-format
//! stream for that provider kind. No external network and no real key is used.

use std::collections::BTreeMap;

use hadal_core::config::ProviderKind;
use hadal_core::model::{ChatMessage, ChatRequest};
use hadal_core::provider::{build_provider, catalog};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

struct Captured {
    request_line: String,
    headers: BTreeMap<String, String>,
    body: String,
}

fn sse(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::Openai => {
            "data: {\"id\":\"c1\",\"model\":\"test-model\",\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n\
             data: {\"id\":\"c1\",\"model\":\"test-model\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1,\"total_tokens\":2}}\n\n\
             data: [DONE]\n\n"
        }
        ProviderKind::Anthropic => {
            "event: message_start\n\
             data: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"model\":\"test-model\",\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}\n\n\
             event: content_block_start\n\
             data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
             event: content_block_delta\n\
             data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n\
             event: message_delta\n\
             data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n\
             event: message_stop\n\
             data: {\"type\":\"message_stop\"}\n\n"
        }
        ProviderKind::Gemini => {
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"ok\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":1,\"candidatesTokenCount\":1,\"totalTokenCount\":2}}\n\n"
        }
        ProviderKind::Responses => {
            "event: response.created\n\
             data: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\",\"model\":\"test-model\"}}\n\n\
             event: response.output_text.delta\n\
             data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n\
             event: response.completed\n\
             data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"model\":\"test-model\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}\n\n"
        }
    }
}

async fn serve(kind: ProviderKind) -> (String, tokio::task::JoinHandle<Captured>) {
    serve_payload(sse(kind).to_string()).await
}

async fn serve_payload(payload: String) -> (String, tokio::task::JoinHandle<Captured>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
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
        let len: usize = headers
            .get("content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let mut buf = vec![0u8; len];
        if len > 0 {
            reader.read_exact(&mut buf).await.unwrap();
        }
        let body = String::from_utf8_lossy(&buf).to_string();
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            payload.len(),
            payload
        );
        let mut socket = reader.into_inner();
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.flush().await.unwrap();
        Captured {
            request_line,
            headers,
            body,
        }
    });
    (format!("http://{addr}"), handle)
}

fn expected_path(kind: ProviderKind, model: &str) -> String {
    match kind {
        ProviderKind::Openai => "/chat/completions".into(),
        ProviderKind::Anthropic => "/v1/messages".into(),
        ProviderKind::Gemini => format!("/models/{model}:streamGenerateContent?alt=sse"),
        ProviderKind::Responses => "/responses".into(),
    }
}

#[tokio::test]
async fn every_preset_builds_sends_its_wire_format_and_parses() {
    let presets = catalog::default_providers();
    assert_eq!(presets.len(), 51, "preset count drifted");
    let mut checked = 0;
    for (id, mut pc) in presets {
        pc.enabled = true;
        pc.api_key = Some("test-key".into());
        pc.api_key_env = String::new();
        let (url, server) = serve(pc.kind).await;
        pc.base_url = url;
        let provider = build_provider(&id, &pc)
            .unwrap_or_else(|e| panic!("{id}: build failed: {e}"));
        let model = pc.default_model.clone();
        let req = ChatRequest {
            model: model.clone(),
            messages: vec![ChatMessage::user("hello")],
            tools: Vec::new(),
            temperature: Some(0.0),
            max_tokens: Some(16),
            cache_hint: false,
        };
        let (tx, mut rx) = mpsc::channel(32);
        let collect = tokio::spawn(async move {
            let mut text = String::new();
            while let Some(ev) = rx.recv().await {
                if let hadal_core::model::ProviderEvent::TextDelta(d) = ev {
                    text.push_str(&d);
                }
            }
            text
        });
        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            provider.stream_chat(req, tx),
        )
        .await
        .unwrap_or_else(|_| panic!("{id}: timed out"))
        .unwrap_or_else(|e| panic!("{id}: stream failed: {e}"));
        let streamed = collect.await.unwrap();
        let captured = tokio::time::timeout(std::time::Duration::from_secs(2), server)
            .await
            .unwrap_or_else(|_| panic!("{id}: server did not finish"))
            .unwrap();

        let path = expected_path(pc.kind, &model);
        assert!(
            captured.request_line.contains(&path),
            "{id}: request line {:?} does not contain {path:?}",
            captured.request_line
        );
        assert!(
            captured
                .headers
                .get("authorization")
                .map(|v| v.contains("test-key"))
                .unwrap_or(false)
                || captured
                    .headers
                    .get("x-api-key")
                    .map(|v| v.contains("test-key"))
                    .unwrap_or(false)
                || captured
                    .headers
                    .get("x-goog-api-key")
                    .map(|v| v.contains("test-key"))
                    .unwrap_or(false)
                || captured
                    .headers
                    .get("api-key")
                    .map(|v| v.contains("test-key"))
                    .unwrap_or(false),
            "{id}: no key header in {:?}",
            captured.headers
        );
        assert!(
            !captured.body.is_empty(),
            "{id}: empty request body"
        );
        assert!(
            outcome.content.contains("ok") || streamed.contains("ok"),
            "{id}: response not parsed, outcome={:?} streamed={:?}",
            outcome.content,
            streamed
        );
        checked += 1;
    }
    assert_eq!(checked, 51);
}

#[tokio::test]
async fn final_sse_frame_without_blank_line_is_parsed() {
    let cases = [
        (
            ProviderKind::Openai,
            "data: {\"id\":\"c1\",\"model\":\"test-model\",\"choices\":[{\"delta\":{\"content\":\"tail\"}}]}",
        ),
        (
            ProviderKind::Anthropic,
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"tail\"}}",
        ),
        (
            ProviderKind::Gemini,
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"tail\"}]},\"finishReason\":\"STOP\"}]}",
        ),
        (
            ProviderKind::Responses,
            "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"tail\"}",
        ),
    ];
    for (kind, payload) in cases {
        let (id, mut pc) = catalog::default_providers()
            .into_iter()
            .find(|(_, p)| p.kind == kind)
            .unwrap_or_else(|| panic!("{kind:?}: no preset"));
        pc.enabled = true;
        pc.api_key = Some("test-key".into());
        pc.api_key_env = String::new();
        let (url, server) = serve_payload(payload.to_string()).await;
        pc.base_url = url;
        let provider = build_provider(&id, &pc)
            .unwrap_or_else(|e| panic!("{id}: build failed: {e}"));
        let req = ChatRequest {
            model: pc.default_model.clone(),
            messages: vec![ChatMessage::user("hello")],
            tools: Vec::new(),
            temperature: Some(0.0),
            max_tokens: Some(16),
            cache_hint: false,
        };
        let (tx, mut rx) = mpsc::channel(32);
        let collect = tokio::spawn(async move {
            let mut text = String::new();
            while let Some(ev) = rx.recv().await {
                if let hadal_core::model::ProviderEvent::TextDelta(d) = ev {
                    text.push_str(&d);
                }
            }
            text
        });
        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            provider.stream_chat(req, tx),
        )
        .await
        .unwrap_or_else(|_| panic!("{id}: timed out"))
        .unwrap_or_else(|e| panic!("{id}: stream failed: {e}"));
        let streamed = collect.await.unwrap();
        let _captured = tokio::time::timeout(std::time::Duration::from_secs(2), server)
            .await
            .unwrap_or_else(|_| panic!("{id}: server did not finish"))
            .unwrap();
        assert!(
            outcome.content.contains("tail") || streamed.contains("tail"),
            "{id}: final tail was dropped, outcome={:?} streamed={:?}",
            outcome.content,
            streamed
        );
    }
}
