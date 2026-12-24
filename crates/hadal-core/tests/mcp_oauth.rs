//! An HTTP MCP server that returns 401 triggers one OAuth refresh and retry.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use hadal_core::config::McpServerConfig;
use hadal_core::mcp_http::McpHttpClient;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
struct Seen {
    path: String,
    auth: Option<String>,
    body: String,
}

async fn serve() -> (String, Arc<Mutex<Vec<Seen>>>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let handle = tokio::spawn(async move {
        for _ in 0..7 {
            let (socket, _) = listener.accept().await.unwrap();
            let (read_half, mut socket) = socket.into_split();
            let mut reader = BufReader::new(read_half);
            let mut request_line = String::new();
            reader.read_line(&mut request_line).await.unwrap();
            let path = request_line
                .split_whitespace()
                .nth(1)
                .unwrap_or("")
                .to_string();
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
            log.lock().unwrap().push(Seen {
                path: path.clone(),
                auth: headers.get("authorization").cloned(),
                body: body.clone(),
            });
            let (status, ctype, payload) = if path == "/token" {
                (
                    "200 OK",
                    "application/json",
                    r#"{"access_token":"new-token","refresh_token":"refresh-2","token_type":"Bearer","expires_in":3600}"#.to_string(),
                )
            } else if headers.get("authorization").map(String::as_str) != Some("Bearer new-token") {
                (
                    "401 Unauthorized",
                    "application/json",
                    r#"{"error":"expired"}"#.to_string(),
                )
            } else {
                let method = serde_json::from_str::<Value>(&body)
                    .ok()
                    .and_then(|v| v.get("method").and_then(Value::as_str).map(str::to_string))
                    .unwrap_or_default();
                if method == "notifications/initialized" {
                    ("202 Accepted", "text/plain", String::new())
                } else {
                    let id = serde_json::from_str::<Value>(&body)
                        .ok()
                        .and_then(|v| v.get("id").cloned())
                        .unwrap_or(json!(0));
                    let result = match method.as_str() {
                        "initialize" => json!({
                            "protocolVersion":"2024-11-05",
                            "capabilities":{"tools":{}},
                            "serverInfo":{"name":"oauth-fixture","version":"1.0.0"}
                        }),
                        "tools/list" => json!({"tools":[]}),
                        "resources/list" => json!({"resources":[]}),
                        "prompts/list" => json!({"prompts":[]}),
                        _ => json!({}),
                    };
                    (
                        "200 OK",
                        "application/json",
                        json!({"jsonrpc":"2.0","id":id,"result":result}).to_string(),
                    )
                }
            };
            let response = format!(
                "HTTP/1.1 {status}\r\ncontent-type: {ctype}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}",
                payload.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        }
    });
    (format!("http://{addr}"), seen, handle)
}

#[tokio::test]
async fn a_401_refreshes_mcp_oauth_and_retries() {
    let (base, seen, server) = serve().await;
    let tmp = std::env::temp_dir().join(format!("hadal-mcp-oauth-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tmp).unwrap();
    let access_file = tmp.join("access.txt");
    let refresh_file = tmp.join("refresh.txt");
    std::fs::write(&access_file, "old-token").unwrap();
    std::fs::write(&refresh_file, "refresh-1").unwrap();
    let cfg = McpServerConfig {
        url: base.clone(),
        auth_file: access_file.to_string_lossy().to_string(),
        refresh_url: format!("{base}/token"),
        client_id: "mcp-client".into(),
        refresh_token_file: refresh_file.to_string_lossy().to_string(),
        auth_header: "authorization".into(),
        auth_prefix: "Bearer ".into(),
        timeout_secs: 10,
        ..Default::default()
    };
    let client = match McpHttpClient::connect("oauth", &cfg).await {
        Ok(client) => client,
        Err(error) => {
            println!("seen: {:?}", seen.lock().unwrap());
            panic!("connect failed: {error}");
        }
    };
    assert_eq!(client.specs().len(), 0);
    server.await.unwrap();

    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 7, "{seen:?}");
    assert_eq!(seen[0].auth.as_deref(), Some("Bearer old-token"));
    assert_eq!(seen[1].path, "/token");
    assert!(seen[1].body.contains("refresh_token=refresh-1"), "{seen:?}");
    assert!(seen[1].body.contains("client_id=mcp-client"), "{seen:?}");
    assert_eq!(seen[2].auth.as_deref(), Some("Bearer new-token"));
    assert!(seen[2].body.contains("initialize"), "{seen:?}");
    assert_eq!(std::fs::read_to_string(&access_file).unwrap(), "new-token");
    assert_eq!(std::fs::read_to_string(&refresh_file).unwrap(), "refresh-2");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&access_file)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    std::fs::remove_dir_all(tmp).ok();
}
