//! X11 screen tools for operator-provided desktops or virtual displays.
//!
//! These tools are opt-in (`tools.screen_enabled = true`) because clicking and
//! typing control the whole display. They require `$DISPLAY` and the system
//! `ffmpeg` + `tesseract` binaries. The XTest driver is a small Python helper
//! written to `<home>/runtime/` at startup.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::error::{HadalError, Result};
use crate::model::ToolSpec;
use crate::tools::{Tool, ToolCtx, ToolOutput, ToolRegistry};

#[derive(Clone)]
struct ScreenCtx {
    helper: PathBuf,
    geometry: String,
}

fn display() -> Result<String> {
    std::env::var("DISPLAY")
        .ok()
        .filter(|d| !d.trim().is_empty())
        .ok_or_else(|| HadalError::Tool("DISPLAY is not set".into()))
}

async fn run_helper(ctx: &ScreenCtx, request: Value) -> Result<String> {
    let _ = display()?;
    let mut child = Command::new("python3")
        .arg(&ctx.helper)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| HadalError::Tool(format!("start XTest helper: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(request.to_string().as_bytes())
            .await
            .map_err(|e| HadalError::Tool(format!("write XTest request: {e}")))?;
        stdin
            .shutdown()
            .await
            .map_err(|e| HadalError::Tool(format!("close XTest stdin: {e}")))?;
    }
    let out = tokio::time::timeout(Duration::from_secs(10), child.wait_with_output())
        .await
        .map_err(|_| HadalError::Tool("XTest helper timed out".into()))?
        .map_err(|e| HadalError::Tool(format!("wait for XTest helper: {e}")))?;
    if !out.status.success() {
        return Err(HadalError::Tool(format!(
            "XTest helper failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Capture the configured X11 display to `workspace/screens` and OCR it.
/// Blocking; callers should run it in `spawn_blocking` or a dedicated thread.
pub struct Capture {
    pub bytes: Vec<u8>,
    pub ocr: String,
    pub relative: String,
}

pub fn capture(workspace: &Path, geometry: &str) -> Result<Capture> {
    let display = display()?;
    let dir = workspace.join("screens");
    std::fs::create_dir_all(&dir)
        .map_err(|e| HadalError::Tool(format!("create screens dir: {e}")))?;
    let name = format!(
        "screen-{}.png",
        chrono::Utc::now().format("%Y%m%d-%H%M%S-%3f")
    );
    let path = dir.join(&name);
    let out = std::process::Command::new("ffmpeg")
        .args([
            "-loglevel",
            "error",
            "-y",
            "-f",
            "x11grab",
            "-video_size",
            geometry,
            "-i",
            &display,
            "-frames:v",
            "1",
        ])
        .arg(&path)
        .output()
        .map_err(|e| HadalError::Tool(format!("ffmpeg not available: {e}")))?;
    if !out.status.success() {
        return Err(HadalError::Tool(format!(
            "screen capture failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let bytes =
        std::fs::read(&path).map_err(|e| HadalError::Tool(format!("read screenshot: {e}")))?;
    let ocr = std::process::Command::new("tesseract")
        .arg(&path)
        .arg("stdout")
        .arg("--psm")
        .arg("11")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    Ok(Capture {
        bytes,
        ocr,
        relative: format!("screens/{name}"),
    })
}

pub struct ScreenCapture {
    ctx: Arc<ScreenCtx>,
}

#[async_trait]
impl Tool for ScreenCapture {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "screen_capture".into(),
            description: "Capture the configured X11 display to a PNG under workspace/screens and return OCR text. Requires tools.screen_enabled and $DISPLAY.".into(),
            parameters: json!({"type":"object","properties":{}}),
        }
    }

    async fn execute(&self, ctx: &ToolCtx, _args: Value) -> Result<ToolOutput> {
        let workspace = ctx.workspace.clone();
        let geometry = self.ctx.geometry.clone();
        let captured = tokio::time::timeout(
            Duration::from_secs(25),
            tokio::task::spawn_blocking(move || capture(&workspace, &geometry)),
        )
        .await
        .map_err(|_| HadalError::Tool("screen capture timed out".into()))?
        .map_err(|e| HadalError::Tool(format!("screen capture task: {e}")))??;
        let mut text = format!("screenshot: {}", captured.relative);
        if !captured.ocr.is_empty() {
            let cap = captured.ocr.chars().take(4000).collect::<String>();
            text.push_str("\nOCR:\n");
            text.push_str(&cap);
        }
        Ok(ToolOutput::ok(text))
    }
}

pub struct ScreenClick {
    ctx: Arc<ScreenCtx>,
}

#[async_trait]
impl Tool for ScreenClick {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "screen_click".into(),
            description: "Move the pointer and click on the configured X11 display.".into(),
            parameters: json!({
                "type":"object",
                "properties": {
                    "x": {"type":"integer"},
                    "y": {"type":"integer"},
                    "button": {"type":"integer","default":1}
                },
                "required":["x","y"]
            }),
        }
    }
    fn mutating(&self) -> bool {
        true
    }
    async fn execute(&self, _ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        let x = args["x"].as_i64().unwrap_or(0);
        let y = args["y"].as_i64().unwrap_or(0);
        let button = args["button"].as_u64().unwrap_or(1);
        run_helper(
            &self.ctx,
            json!({"cmd":"click","x":x,"y":y,"button":button}),
        )
        .await?;
        Ok(ToolOutput::ok(format!("clicked ({x},{y}) button {button}")))
    }
}

pub struct ScreenType {
    ctx: Arc<ScreenCtx>,
}

#[async_trait]
impl Tool for ScreenType {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "screen_type".into(),
            description: "Type text on the configured X11 display using XTest.".into(),
            parameters: json!({
                "type":"object",
                "properties": {"text":{"type":"string"}},
                "required":["text"]
            }),
        }
    }
    fn mutating(&self) -> bool {
        true
    }
    async fn execute(&self, _ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        let text = args["text"].as_str().unwrap_or_default();
        if text.is_empty() {
            return Ok(ToolOutput::err("text is required"));
        }
        run_helper(&self.ctx, json!({"cmd":"type","text":text})).await?;
        Ok(ToolOutput::ok(format!(
            "typed {} characters",
            text.chars().count()
        )))
    }
}

pub struct ScreenKey {
    ctx: Arc<ScreenCtx>,
}

#[async_trait]
impl Tool for ScreenKey {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "screen_key".into(),
            description: "Press one X11 keysym, e.g. Return, Tab, Escape, Left, F5.".into(),
            parameters: json!({
                "type":"object",
                "properties": {"name":{"type":"string"}},
                "required":["name"]
            }),
        }
    }
    fn mutating(&self) -> bool {
        true
    }
    async fn execute(&self, _ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        let name = args["name"].as_str().unwrap_or_default();
        if name.is_empty() {
            return Ok(ToolOutput::err("name is required"));
        }
        run_helper(&self.ctx, json!({"cmd":"key","name":name})).await?;
        Ok(ToolOutput::ok(format!("pressed {name}")))
    }
}

/// Install the helper and register the screen tools. Called only when
/// `tools.screen_enabled` is true.
pub fn register(mut registry: ToolRegistry, home: &Path, geometry: &str) -> Result<ToolRegistry> {
    let runtime = home.join("runtime");
    std::fs::create_dir_all(&runtime)?;
    let helper = runtime.join("xtest_helper.py");
    std::fs::write(&helper, include_str!("../../../../tools/xtest_helper.py"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700))?;
    }
    let ctx = Arc::new(ScreenCtx {
        helper,
        geometry: geometry.to_string(),
    });
    registry = registry
        .register(Arc::new(ScreenCapture { ctx: ctx.clone() }))
        .register(Arc::new(ScreenClick { ctx: ctx.clone() }))
        .register(Arc::new(ScreenType { ctx: ctx.clone() }))
        .register(Arc::new(ScreenKey { ctx }));
    Ok(registry)
}
