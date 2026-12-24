//! A provider that returns 401 triggers exactly one OAuth refresh and retry.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use hadal_core::config::{AuthMode, ProviderConfig, ProviderKind};
use hadal_core::model::{ChatMessage, ChatRequest};
use hadal_core::provider::build_provider;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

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
        for _ in 0..3 {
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
            let auth = headers.get("authorization").cloned();
            let body = String::from_utf8_lossy(&buf).to_string();
            log.lock().unwrap().push(Seen {
                path: path.clone(),
                auth: auth.clone(),
                body,
            });
            if path == "/token" {
                let payload = r#"{"access_token":"new-token","refresh_token":"refresh-2","token_type":"Bearer","expires_in":3600}"#;
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            } else if auth.as_deref() == Some("Bearer new-token") {
                let payload = "data: {\"id\":\"c1\",\"model\":\"mock\",\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: {\"id\":\"c1\",\"model\":\"mock\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1,\"total_tokens\":2}}\n\ndata: [DONE]\n\n";
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            } else {
                let payload =
                    r#"{"error":{"message":"token expired","type":"invalid_request_error"}}"#;
                let response = format!(
                    "HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        }
    });
    (format!("http://{addr}"), seen, handle)
}

#[tokio::test]
async fn a_401_refreshes_once_and_retries() {
    let (base, seen, server) = serve().await;
    let tmp = std::env::temp_dir().join(format!("hadal-refresh-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tmp).unwrap();
    let access_file = tmp.join("access.txt");
    let refresh_file = tmp.join("refresh.txt");
    std::fs::write(&access_file, "old-token").unwrap();
    std::fs::write(&refresh_file, "refresh-1").unwrap();

    let pc = ProviderConfig {
        kind: ProviderKind::Openai,
        auth_mode: AuthMode::Stored,
        model_map: Default::default(),
        display_name: String::new(),
        custom: false,
        base_url: format!("{base}/v1"),
        api_key: None,
        api_key_env: String::new(),
        api_key_file: access_file.to_string_lossy().to_string(),
        refresh_url: format!("{base}/token"),
        client_id: "client-1".into(),
        client_secret_env: String::new(),
        refresh_token_env: String::new(),
        refresh_token_file: refresh_file.to_string_lossy().to_string(),
        api_key_header: String::new(),
        default_model: "mock".into(),
        models: vec!["mock".into()],
        headers: BTreeMap::new(),
        query: BTreeMap::new(),
        include_usage: true,
        enabled: true,
    };
    let provider = build_provider("mock", &pc).unwrap();
    let (tx, mut rx) = mpsc::channel(16);
    let request = ChatRequest {
        model: "mock".into(),
        messages: vec![ChatMessage::user("hello")],
        tools: vec![],
        temperature: None,
        max_tokens: None,
        cache_hint: false,
        reasoning_effort: None,
        local_agent: None,
    };
    let outcome = provider.stream_chat(request, tx).await.unwrap();
    while rx.recv().await.is_some() {}
    assert_eq!(outcome.content, "ok");
    server.await.unwrap();

    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 3, "{seen:?}");
    assert_eq!(seen[0].path, "/v1/chat/completions");
    assert_eq!(seen[0].auth.as_deref(), Some("Bearer old-token"));
    assert_eq!(seen[1].path, "/token");
    assert!(
        seen[1].body.contains("grant_type=refresh_token"),
        "{seen:?}"
    );
    assert!(seen[1].body.contains("refresh_token=refresh-1"), "{seen:?}");
    assert!(seen[1].body.contains("client_id=client-1"), "{seen:?}");
    assert_eq!(seen[2].path, "/v1/chat/completions");
    assert_eq!(seen[2].auth.as_deref(), Some("Bearer new-token"));

    assert_eq!(std::fs::read_to_string(&access_file).unwrap(), "new-token");
    assert_eq!(std::fs::read_to_string(&refresh_file).unwrap(), "refresh-2");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&access_file)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
    std::fs::remove_dir_all(tmp).ok();
}
