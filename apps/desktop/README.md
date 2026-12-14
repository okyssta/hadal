# Desktop shell

Status: **Tauri packaging not built in Phase 0**. A working native Rust client now exists at `apps/desktop-native` (egui, no webview); the Tauri shell below remains the planned webview-based path and is not compiled here because this host lacks WebKitGTK development packages.

## Decision: Tauri 2 first, GPUI later (if ever)

The brief suggested GPUI. GPUI is a serious Rust UI framework (it powers Zed), but it is a **separate UI stack**:

- It renders its own widget tree; the shipped web UI cannot be reused.
- Its platform coverage is desktop-only. The same code cannot serve Android/iOS, so a GPUI client means maintaining two frontends.
- Linux packaging needs a working WebKit/GTK-free stack and a display server; this build host is headless, so a GPUI binary cannot be compiled and exercised here.
- Accessibility, IME and system integration are younger than the webview path.

Tauri 2 wraps the existing web UI in a Rust shell and targets macOS, Windows, Linux, Android and iOS. That keeps one UI, one protocol and one test suite. The Rust `hadal-client` crate (planned) will own gateway dialing, TLS, pairing and reconnect so every shell is thin.

A GPUI client remains a valid **second** client for users who want a native Zed-class UI. It is not the v1 path.

## Planned shell

```
apps/desktop/
  src-tauri/
    Cargo.toml          tauri = "2", tauri-plugin-notification, tauri-plugin-deep-link
    tauri.conf.json     devUrl http://127.0.0.1:8787, frontendDist ../../web
    src/main.rs         window, tray, global shortcut, deep links
  capabilities/         only the permissions the shell uses
```

Behavior:

- On first run, show a connect sheet: gateway URL + pairing code, or "this computer" (`http://127.0.0.1:8787`).
- Store the device token in the OS keychain, not in the webview's localStorage.
- Native notifications for `turn_finished` and `approval_request` when the window is unfocused.
- Deep link `hadal://pair?url=...&code=...` opens the connect sheet prefilled.
- Tray item shows gateway status and a "new chat" action.
- File drop uploads into the workspace and attaches paths to the prompt.
- Auto-update via signed Tauri bundles; the gateway is updated separately.

## Acceptance gate (M2)

- Signed builds for macOS (arm64/x64), Windows (x64) and Linux (x64/arm64).
- Connect to a remote gateway over TLS, pair, chat, approve, stream.
- 8-hour session with no RSS growth above 5% and no leaked child processes.
- Deep link and notification tests on each OS.
