//! Live model discovery uses the provider's own models endpoint.

use hadal_core::config::{ProviderConfig, ProviderKind};
use hadal_core::provider::build_provider;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

#[tokio::test]
async fn openai_compatible_models_are_discovered_and_deduped() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let (read_half, mut socket) = socket.into_split();
        let mut reader = BufReader::new(read_half);
        let mut request_line = String::new();
        reader.read_line(&mut request_line).await.unwrap();
        assert!(request_line.contains("/models"), "{request_line}");
        let mut auth = String::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                break;
            }
            if let Some(v) = line.strip_prefix("authorization:") {
                auth = v.trim().to_string();
            }
        }
        assert_eq!(auth, "Bearer test-key");
        let body = r#"{"data":[{"id":"z-model"},{"id":"a-model"},{"id":"a-model"}]}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes()).await.unwrap();
    });

    let cfg = ProviderConfig {
        kind: ProviderKind::Openai,
        base_url: format!("http://{addr}/v1"),
        api_key: Some("test-key".into()),
        default_model: "a-model".into(),
        models: vec!["static-only".into()],
        ..Default::default()
    };
    let provider = build_provider("local", &cfg).unwrap();
    let models = provider.list_models().await.unwrap();
    assert_eq!(models, vec!["a-model", "z-model"]);
    server.await.unwrap();
}
