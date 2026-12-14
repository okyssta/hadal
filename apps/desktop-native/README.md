# Hadal Desktop (native Rust)

A native client for a Hadal gateway. It is **egui**, not a webview: no Tauri, no
Electron, no HTTP server of its own. It speaks the same REST and WebSocket
protocol as the web app.

![Hadal Desktop](../../docs/desktop-native.png)

## Run

```bash
cargo run --manifest-path apps/desktop-native/Cargo.toml
```

Point it at a gateway (default `http://127.0.0.1:8788`) and either:

- enter the one-time pairing code, or
- leave it empty when connecting over loopback with `trust_loopback = true`.

After a successful pairing the device token and base URL are stored in
`$HADAL_HOME/desktop.json` (default `~/.hadal/desktop.json`, mode `0600`).

## What works

- pairing, session list, create chat, load transcript
- streaming assistant text over WebSocket
- tool rows with arguments and results
- approval window with Allow / Deny (REST `/api/approvals/{id}`)
- status line for connection and turn state
- Enter sends, Shift+Enter inserts a newline

Verified on Linux under Xvfb against the local gateway: the app connected,
loaded sessions, received a live `native desktop check` turn over WebSocket,
and displayed the reply. `cargo test --manifest-path apps/desktop-native/Cargo.toml`
passes.

## Limits

- No Markdown rendering; assistant text is shown as plain text.
- No file attachments, images, voice or drag-and-drop.
- No reconnect loop if the gateway restarts; press Refresh or reopen the app.
- No notifications or tray icon yet.
- Only Linux was exercised. egui is cross-platform, but macOS and Windows builds
  are untested here.
- The planned Tauri shell and GPUI experiments live in `apps/desktop/` and are
  not part of this client.
- This is a desktop client, not a mobile app. Mobile is the PWA today.
