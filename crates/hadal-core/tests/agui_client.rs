use std::collections::BTreeMap;

use hadal_core::agui_client;
use hadal_core::config::AguiAgentConfig;
use hadal_core::tools::{ToolCtx, ToolRegistry};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

async fn serve() -> (
    String,
    tokio::task::JoinHandle<(String, BTreeMap<String, String>, String)>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(socket);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let mut headers = BTreeMap::new();
        loop {
            let mut h = String::new();
            if reader.read_line(&mut h).await.unwrap() == 0 || h == "\r\n" {
                break;
            }
            if let Some((k, v)) = h.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        let len: usize = headers
            .get("content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let mut buf = vec![0u8; len];
        reader.read_exact(&mut buf).await.unwrap();
        let body = String::from_utf8_lossy(&buf).to_string();
        let payload = "event: RUN_STARTED\ndata: {\"type\":\"RUN_STARTED\"}\n\n\
                       event: TEXT_MESSAGE_CONTENT\ndata: {\"type\":\"TEXT_MESSAGE_CONTENT\",\"delta\":\"remote says hi\"}\n\n\
                       event: TOOL_CALL_START\ndata: {\"type\":\"TOOL_CALL_START\",\"toolCallName\":\"search\"}\n\n\
                       event: RUN_FINISHED\ndata: {\"type\":\"RUN_FINISHED\"}\n\n";
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            payload.len(),
            payload
        );
        let mut socket = reader.into_inner();
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.flush().await.unwrap();
        (line, headers, body)
    });
    (format!("http://{addr}/agui"), handle)
}

#[tokio::test]
async fn calls_an_external_agui_agent_and_returns_its_text() {
    let (url, server) = serve().await;
    unsafe { std::env::set_var("HADAL_TEST_AGUI_TOKEN", "agent-token") };
    let cfg = AguiAgentConfig {
        id: "planner".into(),
        name: "Planner".into(),
        url,
        auth_header: "authorization".into(),
        auth_prefix: "Bearer ".into(),
        auth_env: "HADAL_TEST_AGUI_TOKEN".into(),
        timeout_secs: 5,
    };
    let registry = agui_client::register(ToolRegistry::new(), &[cfg]);
    let tool = registry.get("agui_agent").expect("tool registered");
    let ctx = ToolCtx::new(
        std::env::temp_dir(),
        vec![],
        64_000,
        std::time::Duration::from_secs(5),
        vec![],
    );
    let out = tool
        .execute(&ctx, json!({"prompt":"make a plan"}))
        .await
        .unwrap();
    assert!(!out.is_error, "{}", out.content);
    assert!(out.content.contains("remote says hi"), "{}", out.content);
    assert!(out.content.contains("search"), "{}", out.content);

    let (request_line, headers, body) = server.await.unwrap();
    assert!(request_line.contains("/agui"), "{request_line}");
    assert_eq!(
        headers.get("authorization").map(String::as_str),
        Some("Bearer agent-token")
    );
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["messages"][0]["content"], "make a plan");
    assert!(parsed["threadId"].as_str().unwrap().starts_with("hadal-"));
}
