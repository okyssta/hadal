//! The `web_search` tool talks to an operator-configured SearXNG endpoint.

use std::time::Duration;

use hadal_core::tools::search::WebSearchTool;
use hadal_core::tools::{Tool, ToolCtx};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

#[tokio::test]
async fn searches_a_searxng_endpoint() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(socket);
        let mut request_line = String::new();
        reader.read_line(&mut request_line).await.unwrap();
        loop {
            let mut line = String::new();
            let n = reader.read_line(&mut line).await.unwrap();
            if n == 0 || line == "\r\n" {
                break;
            }
        }
        let payload = r#"{"results":[
            {"title":"Rust async","url":"https://example.com/rust","content":"Async Rust explained"},
            {"title":"Tokio","url":"https://example.com/tokio","content":"Runtime for Rust"}
        ]}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            payload.len(),
            payload
        );
        let mut socket = reader.into_inner();
        socket.write_all(response.as_bytes()).await.unwrap();
        request_line
    });

    let tool = WebSearchTool::new(&format!("http://{addr}"), 5);
    let spec = tool.spec();
    assert_eq!(spec.name, "web_search");
    let ctx = ToolCtx::new(
        std::env::temp_dir(),
        vec![],
        64_000,
        Duration::from_secs(5),
        vec![],
    );
    let out = tool
        .execute(&ctx, json!({"query":"rust async", "limit": 1}))
        .await
        .unwrap();
    assert!(!out.is_error);
    assert!(out.content.contains("Rust async"), "{}", out.content);
    assert!(
        out.content.contains("https://example.com/rust"),
        "{}",
        out.content
    );
    assert!(
        !out.content.contains("Tokio"),
        "limit should cap to one: {}",
        out.content
    );

    let request_line = server.await.unwrap();
    assert!(request_line.contains("/search?"), "{request_line}");
    assert!(
        request_line.contains("q=rust+async") || request_line.contains("q=rust%20async"),
        "{request_line}"
    );
    assert!(request_line.contains("format=json"), "{request_line}");
}
