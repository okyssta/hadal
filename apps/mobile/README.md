# Mobile

Status: **PWA shipped** (installable from the gateway), native shells planned for M6.

## Today

Open the gateway in Safari (iOS) or Chrome (Android). Use the sidebar **install** button (plus icon) for platform-specific instructions, or the browser menu:

- Chrome / Edge: **Menu → Install Hadal**
- Safari: **Share → Add to Home Screen**
- Firefox: **Menu → Install**

The same button intercepts `beforeinstallprompt` and invokes the browser's native install prompt when one is available. The UI shows an **Offline** pill when the WebSocket drops or the OS reports no network, and clears it when both recover.

- runs standalone (`display: standalone`),
- keeps the device token in `localStorage`,
- reconnects the WebSocket with backoff,
- uses the same pairing code as the desktop web app,
- serves the shell from a service worker while never caching `/api/` or `/ws`.

This is enough to run Hadal from a phone against a VPS or a home machine on Tailscale. It is not a native app: no background push, camera, screen capture or device node yet.

## Planned native path (M6)

Tauri 2 mobile wraps the same web UI and adds a Rust `hadal-client` crate for:

- Keychain/Keystore token storage,
- certificate pinning and Tailscale-friendly networking,
- push notifications for approvals and turn completion,
- QR pairing (address + one-time credential + optional desktop public key),
- device nodes: camera, screen, notifications, location — each a separately approved capability.

Pairing rules:

- LAN cleartext is allowed for chat only; credentials and secret handoff require HTTPS or Tailscale.
- The QR carries a high-entropy one-time credential, never the typed 12-character code.
- Every device is listed and revocable; revocation closes its sockets.

## Why not a separate React Native app

The gateway protocol is transport-agnostic and the UI is already responsive. A second UI framework doubles the surface without adding capability. Native code is reserved for what the webview cannot do: background push and device sensors.
