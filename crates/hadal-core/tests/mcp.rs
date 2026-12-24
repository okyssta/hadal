use std::collections::BTreeMap;

use serde_json::json;

use hadal_core::config::McpServerConfig;
use hadal_core::mcp::{McpClient, attach, attach_all};
use hadal_core::tools::{ServerStatus, ToolRegistry};

#[tokio::test]
async fn roots_are_advertised_to_the_server() {
    let tmp = std::env::temp_dir().join(format!("hadal-mcp-roots-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tmp).unwrap();
    let out = tmp.join("roots.json");
    let mut env = BTreeMap::new();
    env.insert("ROOTS_OUT".to_string(), out.to_string_lossy().to_string());
    let cfg = McpServerConfig {
        command: "python3".into(),
        args: vec![format!(
            "{}/tests/fixtures/mcp_roots.py",
            env!("CARGO_MANIFEST_DIR")
        )],
        env,
        roots: vec!["/tmp/workspace".into(), "file:///srv/data".into()],
        url: String::new(),
        auth_header: "authorization".into(),
        auth_prefix: "Bearer ".into(),
        auth_env: String::new(),
        enabled: true,
        timeout_secs: 10,
        ..Default::default()
    };
    let _client = McpClient::spawn("roots", &cfg).await.unwrap();
    let mut result = None;
    for _ in 0..40 {
        if let Ok(text) = std::fs::read_to_string(&out) {
            result = serde_json::from_str::<serde_json::Value>(&text).ok();
            if result.is_some() {
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let result = result.expect("server did not receive a roots/list response");
    assert_eq!(result["roots"].as_array().unwrap().len(), 2);
    assert_eq!(result["roots"][0]["uri"], "file:///tmp/workspace");
    assert_eq!(result["roots"][0]["name"], "workspace");
    assert_eq!(result["roots"][1]["uri"], "file:///srv/data");
    std::fs::remove_dir_all(tmp).ok();
}

fn echo_config() -> McpServerConfig {
    McpServerConfig {
        command: "python3".into(),
        args: vec![format!(
            "{}/tests/fixtures/mcp_echo.py",
            env!("CARGO_MANIFEST_DIR")
        )],
        env: BTreeMap::new(),
        roots: vec![],
        url: String::new(),
        auth_header: "authorization".into(),
        auth_prefix: "Bearer ".into(),
        auth_env: String::new(),
        enabled: true,
        timeout_secs: 20,
        ..Default::default()
    }
}

#[tokio::test]
async fn mcp_initialize_list_and_call() {
    let client = McpClient::spawn("echo", &echo_config()).await.unwrap();
    let specs = client.specs();
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].name, "mcp__echo__echo");
    assert!(specs[0].parameters["properties"]["text"].is_object());
    let out = client.call("echo", json!({"text":"hello"})).await.unwrap();
    assert!(!out.is_error);
    assert_eq!(out.content, "echo: hello");

    let resource = client.resource_spec().expect("resource tool");
    assert_eq!(resource.name, "mcp__echo__read_resource");
    assert_eq!(
        resource.parameters["properties"]["uri"]["enum"][0],
        "echo://readme"
    );
    let body = client.read_resource("echo://readme").await.unwrap();
    assert!(!body.is_error);
    assert_eq!(body.content, "resource body from fixture");

    let prompt = client.prompt_spec().expect("prompt tool");
    assert_eq!(prompt.name, "mcp__echo__get_prompt");
    assert_eq!(prompt.parameters["properties"]["name"]["enum"][0], "review");
    let rendered = client
        .get_prompt("review", json!({"code":"fn main() {}"}))
        .await
        .unwrap();
    assert!(!rendered.is_error);
    assert_eq!(
        rendered.content,
        "Review a snippet\n\n[user] Review this: fn main() {}"
    );
}

#[tokio::test]
async fn attach_all_records_broken_servers_and_keeps_the_rest() {
    let mut servers = BTreeMap::new();
    servers.insert("echo".to_string(), echo_config());
    servers.insert(
        "broken".to_string(),
        McpServerConfig {
            command: "/nonexistent/mcp-server".into(),
            args: vec![],
            env: BTreeMap::new(),
            roots: vec![],
            url: String::new(),
            auth_header: "authorization".into(),
            auth_prefix: "Bearer ".into(),
            auth_env: String::new(),
            enabled: true,
            timeout_secs: 5,
            ..Default::default()
        },
    );
    let registry = std::sync::Arc::new(ToolRegistry::new());
    attach_all(&registry, &servers).await;
    assert_eq!(registry.server_status("echo"), Some(ServerStatus::Ready(3)));
    assert!(matches!(
        registry.server_status("broken"),
        Some(ServerStatus::Failed(_))
    ));
    let names = registry.names();
    assert_eq!(names.len(), 3, "{names:?}");
    assert!(names.contains(&"mcp__echo__echo".to_string()), "{names:?}");
    assert!(
        names.contains(&"mcp__echo__read_resource".to_string()),
        "{names:?}"
    );
    assert!(
        names.contains(&"mcp__echo__get_prompt".to_string()),
        "{names:?}"
    );

    // Switching a server off takes its tools away without a restart.
    let off = McpServerConfig {
        enabled: false,
        ..echo_config()
    };
    attach(&registry, "echo", &off).await;
    assert!(registry.names().is_empty());
    assert!(registry.get("mcp__echo__echo").is_none());
}

#[tokio::test]
async fn a_server_removed_while_connecting_stays_removed() {
    let registry = std::sync::Arc::new(ToolRegistry::new());
    let connecting = attach(&registry, "echo", &echo_config());
    assert_eq!(
        registry.server_status("echo"),
        Some(ServerStatus::Connecting)
    );
    registry.remove_server("echo");
    connecting.await;
    assert_eq!(registry.server_status("echo"), None);
}
