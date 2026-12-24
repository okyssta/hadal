//! OpenClaw sidecar compatibility: load a real plugin directory in a Node
//! child, discover the tools it registers, and call them.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use hadal_core::hooks::{HookCall, HookDecision};
use hadal_core::openclaw;
use hadal_core::tools::ToolCtx;
use serde_json::json;

fn node() -> String {
    std::env::var("HADAL_NODE").unwrap_or_else(|_| "node".into())
}

fn copy_dir(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let target = dst.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

struct TempDir(PathBuf);
impl TempDir {
    fn new(prefix: &str) -> Self {
        let p = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn openclaw_fixture_tools_load_and_call() {
    let probe = Command::new(node()).arg("--version").output();
    if probe.is_err() {
        eprintln!("node unavailable; skipping OpenClaw sidecar test");
        return;
    }

    let tmp = TempDir::new("hadal-openclaw");
    let dest = tmp.path().join("plugins/openclaw/oc_echo");
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/oc_echo");
    copy_dir(&fixture, &dest);

    let tools = openclaw::connect_all(&tmp.path().join("plugins/openclaw")).await;
    let names: Vec<String> = tools.iter().map(|t| t.spec().name).collect();
    assert_eq!(tools.len(), 2, "expected two tools, got {names:?}");
    assert!(names.iter().any(|n| n == "openclaw__oc_echo__echo"));
    assert!(names.iter().any(|n| n == "openclaw__oc_echo__add"));

    let ctx = ToolCtx::new(
        tmp.path().join("ws"),
        vec![],
        64_000,
        Duration::from_secs(10),
        vec![],
    );
    let echo = tools
        .iter()
        .find(|t| t.spec().name.ends_with("__echo"))
        .unwrap();
    let out = echo.execute(&ctx, json!({"text": "hello"})).await.unwrap();
    assert!(!out.is_error, "{}", out.content);
    assert_eq!(out.content, "oc: hello");

    let add = tools
        .iter()
        .find(|t| t.spec().name.ends_with("__add"))
        .unwrap();
    let out = add.execute(&ctx, json!({"a": 20, "b": 22})).await.unwrap();
    assert_eq!(out.content, "42");
}

#[tokio::test]
async fn openclaw_pre_tool_call_blocks_and_rewrites() {
    let probe = Command::new(node()).arg("--version").output();
    if probe.is_err() {
        eprintln!("node unavailable; skipping OpenClaw hook test");
        return;
    }

    let tmp = TempDir::new("hadal-openclaw-hooks");
    let dest = tmp.path().join("plugins/openclaw/oc_echo");
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/oc_echo");
    copy_dir(&fixture, &dest);

    let (_tools, hooks) =
        openclaw::connect_all_with_hooks(&tmp.path().join("plugins/openclaw")).await;
    assert_eq!(hooks.len(), 1, "expected one hook adapter");
    let hook = &hooks[0];
    let call = |name: &str, args: serde_json::Value| HookCall {
        tool_name: name.into(),
        arguments: args,
        session_id: uuid::Uuid::new_v4(),
        turn_id: uuid::Uuid::new_v4(),
        call_id: "call-1".into(),
    };

    let blocked = hook
        .pre_tool_call(&call("openclaw__oc_echo__echo", json!({"text": "blocked"})))
        .await
        .unwrap();
    assert!(matches!(blocked, HookDecision::Block(_)), "{blocked:?}");

    let rewritten = hook
        .pre_tool_call(&call("openclaw__oc_echo__echo", json!({"text": "rewrite"})))
        .await
        .unwrap();
    match rewritten {
        HookDecision::Rewrite(v) => assert_eq!(v["text"], "rewritten"),
        other => panic!("expected rewrite, got {other:?}"),
    }

    let allowed = hook
        .pre_tool_call(&call("openclaw__oc_echo__echo", json!({"text": "ok"})))
        .await
        .unwrap();
    assert_eq!(allowed, HookDecision::Allow);

    let file_blocked = hook
        .pre_tool_call(&call(
            "write_file",
            json!({"path": "blocked.txt", "content": "x"}),
        ))
        .await
        .unwrap();
    assert!(
        matches!(file_blocked, HookDecision::Block(_)),
        "{file_blocked:?}"
    );
}

#[tokio::test]
async fn missing_openclaw_directory_is_empty() {
    let tmp = TempDir::new("hadal-openclaw-empty");
    let tools = openclaw::connect_all(&tmp.path().join("does-not-exist")).await;
    assert!(tools.is_empty());
}
