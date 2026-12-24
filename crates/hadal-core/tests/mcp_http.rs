use std::collections::BTreeMap;

use hadal_core::config::McpServerConfig;
use hadal_core::mcp_http::connect_http_all;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

struct Seen {
    method: String,
    session: Option<String>,
    auth: Option<String>,
    body: Value,
}

async fn serve() -> (String, tokio::task::JoinHandle<Vec<Seen>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let mut seen = Vec::new();
        for _ in 0..8 {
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
            let body: Value = serde_json::from_slice(&buf).unwrap();
            let method = body["method"].as_str().unwrap_or("").to_string();
            seen.push(Seen {
                method: method.clone(),
                session: headers.get("mcp-session-id").cloned(),
                auth: headers.get("authorization").cloned(),
                body,
            });
            let mut extra = String::new();
            let payload = match method.as_str() {
                "initialize" => {
                    extra.push_str("mcp-session-id: sess-1\r\n");
                    json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","serverInfo":{"name":"http-echo","version":"1.0"}}})
                }
                "notifications/initialized" => json!({}),
                "tools/list" => {
                    json!({"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo","description":"echo text","inputSchema":{"type":"object","properties":{"text":{"type":"string"}}}}]}})
                }
                "resources/list" => {
                    json!({"jsonrpc":"2.0","id":2,"result":{"resources":[{"uri":"http://fixture/readme","name":"Readme"}]}})
                }
                "prompts/list" => {
                    json!({"jsonrpc":"2.0","id":2,"result":{"prompts":[{"name":"review","arguments":[{"name":"code"}]}]}})
                }
                "resources/read" => {
                    json!({"jsonrpc":"2.0","id":2,"result":{"contents":[{"uri":"http://fixture/readme","mimeType":"text/plain","text":"http resource body"}]}})
                }
                "prompts/get" => {
                    json!({"jsonrpc":"2.0","id":2,"result":{"messages":[{"role":"user","content":{"type":"text","text":"http prompt body"}}]}})
                }
                "tools/call" => {
                    json!({"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"echo: http hello"}]}})
                }
                _ => json!({"jsonrpc":"2.0","id":0,"error":{"message":"unknown"}}),
            };
            let (status, body) = if method == "notifications/initialized" {
                ("202 Accepted", String::new())
            } else {
                ("200 OK", payload.to_string())
            };
            let response = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let mut socket = reader.into_inner();
            socket.write_all(response.as_bytes()).await.unwrap();
            socket.flush().await.unwrap();
        }
        seen
    });
    (format!("http://{addr}/mcp"), handle)
}

#[tokio::test]
async fn connects_lists_and_calls_an_http_mcp_server() {
    let (url, server) = serve().await;
    unsafe { std::env::set_var("HADAL_TEST_MCP_TOKEN", "mcp-token") };
    let cfg = McpServerConfig {
        command: String::new(),
        args: vec![],
        env: BTreeMap::new(),
        roots: vec![],
        url,
        auth_header: "authorization".into(),
        auth_prefix: "Bearer ".into(),
        auth_env: "HADAL_TEST_MCP_TOKEN".into(),
        enabled: true,
        timeout_secs: 5,
        ..Default::default()
    };
    let mut servers = BTreeMap::new();
    servers.insert("http_echo".to_string(), cfg);
    let tools = connect_http_all(&servers).await;
    assert_eq!(tools.len(), 3);
    let names: Vec<String> = tools.iter().map(|t| t.spec().name).collect();
    assert!(
        names.contains(&"mcp__http_echo__echo".to_string()),
        "{names:?}"
    );
    assert!(
        names.contains(&"mcp__http_echo__read_resource".to_string()),
        "{names:?}"
    );
    assert!(
        names.contains(&"mcp__http_echo__get_prompt".to_string()),
        "{names:?}"
    );
    let out = tools[0]
        .execute(
            &hadal_core::tools::ToolCtx::new(
                std::env::temp_dir(),
                vec![],
                64_000,
                std::time::Duration::from_secs(5),
                vec![],
            ),
            json!({"text":"hi"}),
        )
        .await
        .unwrap();
    assert!(!out.is_error);
    assert_eq!(out.content, "echo: http hello");

    let resource = tools[1]
        .execute(
            &hadal_core::tools::ToolCtx::new(
                std::env::temp_dir(),
                vec![],
                64_000,
                std::time::Duration::from_secs(5),
                vec![],
            ),
            json!({"uri":"http://fixture/readme"}),
        )
        .await
        .unwrap();
    assert_eq!(resource.content, "http resource body");

    let prompt = tools[2]
        .execute(
            &hadal_core::tools::ToolCtx::new(
                std::env::temp_dir(),
                vec![],
                64_000,
                std::time::Duration::from_secs(5),
                vec![],
            ),
            json!({"name":"review","arguments":{"code":"x"}}),
        )
        .await
        .unwrap();
    assert_eq!(prompt.content, "[user] http prompt body");

    let seen = server.await.unwrap();
    let methods: Vec<&str> = seen.iter().map(|s| s.method.as_str()).collect();
    assert_eq!(
        methods,
        vec![
            "initialize",
            "notifications/initialized",
            "tools/list",
            "resources/list",
            "prompts/list",
            "tools/call",
            "resources/read",
            "prompts/get"
        ]
    );
    assert_eq!(seen[0].auth.as_deref(), Some("Bearer mcp-token"));
    assert_eq!(seen[2].session.as_deref(), Some("sess-1"));
    assert_eq!(seen[5].session.as_deref(), Some("sess-1"));
    assert_eq!(seen[5].body["params"]["name"], "echo");
}
