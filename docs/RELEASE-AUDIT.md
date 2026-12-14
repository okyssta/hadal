# Release audit — Hadal 0.1.0

This is a status audit, not a claim that the original brief is finished. It
separates what was demonstrated on the reference host from what is source-only,
unverified or not built.

- Release: `v0.1.0`
- Reference host: 2 vCPU aarch64 Oracle VM, 11.9 GB RAM, no GPU, Linux 6.17
- Workspace tests: 91 green (`cargo test --workspace`), plus 1 native-desktop test
- Additional generated inputs: 5,000 sandbox paths and 5,000 shell-metacharacter
  commands per run (property tests), not 10,000 handwritten tests
- License: Apache-2.0

## Demonstrated

| Area | Evidence |
| --- | --- |
| Agent loop | Streaming, multi-step tool calls, approvals, cancellation, regeneration, per-session locking; mock-provider integration tests and live browser runs |
| Providers | 51 presets; OpenAI Chat Completions, Anthropic Messages, Gemini and OpenAI Responses wire formats; contract test builds/sends/parses all 51 against local capture servers |
| Provider auth | `api_key_env` / `api_key_file` at `0600`; generic 401-triggered OAuth refresh against a mock token endpoint; no live subscription endpoint exercised |
| MCP | stdio and Streamable HTTP tools, resources, prompts, roots, env/file auth and 401-triggered OAuth refresh; local fixtures |
| Hermes plugins | Python sidecar, manifest discovery, tools, `pre_tool_call`/`post_tool_call`/`transform_tool_result`, `on_session_start`/`on_session_end` on session create/delete (fixture-verified); live echo/block demos; bundled `disk-cleanup` 2.0.0 loads with 3 hooks, and its `on_session_end` is wired to session deletion, not turn end |
| OpenClaw plugins | Node sidecar, manifest discovery, tools, tool factories, `before_tool_call`/`after_tool_call`; fixture and live echo demo |
| Gateway | Pairing with hashed device tokens and single-use rotation, REST + WebSocket, event bus, auth rejection, idempotent durable turns, backup |
| Web app E2E | 18 browser tests (20 with `PAIR_CODE`): boot, streaming, approval/deny, file write, regenerate, branch, provider switch, panels, search, artifact, live models, memory, bot create, rename/delete, cancellation, reload, export, mobile; pairing rejects a bad code and issues a device token on a `trust_loopback=false` gateway; revoking the device clears the token and re-gates the UI |
| Messaging E2E | 13 local round-trips: webhook (bad + good secret), Telegram (incl. long split), Slack (incl. long split), Discord (deferred + inline + continuity + long follow-ups), WhatsApp text/media (incl. long split) |
| Desktop | Pure-Rust egui client (no webview), pairing, sessions, WebSocket streaming, approvals, Stop, provider/model route picker for new and open chats, sidebar title filter, sidebar context-menu delete, websocket-close recovery, first-prompt titling; live connect, a sent `desktop e2e hello` turn with streamed reply, a `make a file` turn where the approval card was allowed and the `write_file` tool result rendered, a one-time-code pairing on a `trust_loopback=false` gateway that stored a `0600` device token and ran a token-authenticated turn, auto-creation/selection of a session on a fresh gateway, a slow turn cancelled with the status `Stopped`, a new chat created on `mockresponses/mock-responses`, an open session PATCHed to that route (`Route updated`), a chat deleted with status `Chat deleted`, a title filter that narrowed 100 sessions to the `soak-*` matches, a chat retitled to `desktop title two` after its first prompt, and recovery after a gateway kill/restart by reselecting the chat; Linux only |
| Android | Java WebView shell APK, `dev.hadal.app`, minSdk 26, targetSdk 35, v2+v3 signed, 53 KB; static checks only |
| iOS | SwiftUI WKWebView source project; source-only, never compiled |
| Messaging | Webhook, Telegram, Slack (raw-body HMAC), Discord (Ed25519), WhatsApp Cloud inbound text and media download; signed mock/live-loopback tests |
| Bots and orchestration | SQLite bot registry, system prompts, routes, tool allowlists, parallel `hadal orchestrate`, optional synthesis turn |
| Memory | FTS5 memory CRUD, search, edit, delete, opt-in bounded autolearn |
| Screen | Opt-in X11 capture/OCR/click/type/key tools under Xvfb; screen actions remain per-call approved |
| Packaging | Linux x86_64/aarch64 tarballs with SHA-256, systemd unit, Caddyfile, Dockerfile/compose (both prebuilt and source images built and run at this tree); `scripts/smoke-release.sh` re-extracts a tarball, runs `init`/`serve`, and checks health/UI/manifest/service worker |
| Performance | 14.2 ms spawn-to-healthy median on a clean home (warm FS cache); 5,075 req/s with 20.4 ms p95; 1,200 post-fallback soak turns, warm tail slope −0.00001 MB/turn, 25 FDs |

## Not built or not verified

- **Full original brief is not complete.** It asks for platform parity across
  desktop, Android, Apple, deep plugin ecosystems and a 10,000-test matrix. This
  release is a working Phase 0, not that finished product.
- **iOS is source-only.** No macOS, Xcode or iOS SDK on the reference host.
- **Android APK has never run.** No device, emulator image or KVM; WebView,
  document picker and downloads are untested at runtime.
- **Tauri/GPUI desktop is not built.** WebKitGTK development packages are absent;
  the shipped desktop client is egui. GPUI remains a design option, not code.
- **OpenClaw deep SDK is unsupported.** Services, channels, providers, gateway
  methods, node commands, TypeBox and deep runtime modules are not bridged.
- **Hermes advanced surfaces are unsupported.** CLI commands, platform
  registration, memory providers, `llm()` and `spawn_task()` are not mapped.
- **MCP OAuth is manual.** No discovery, protected-resource metadata, dynamic
  registration, PKCE, device flow or browser callback; no proactive refresh.
- **Provider OAuth is static plus 401 refresh.** No live ChatGPT/Claude login,
  device flow or background expiry management.
- Messaging configs accept `api_base` for Slack, Telegram, Discord and WhatsApp. `apps/web/tests/messaging-e2e.mjs` checks signed Discord `/ask`, Slack challenge/messages, Telegram and WhatsApp against local mocks; real workspaces are still untested.
- **AG-UI is partial.** Server text/tool events and a client tool exist; client
  tools, state, interrupts and full OpenBot/CopilotKit coworker behaviour are not
  implemented. The AG-UI server auto-approves tools and is trusted-operator only.
- **Durability is an admission ledger, not exactly-once execution.** A crash can
  leave a side effect without a `done` turn; interrupted turns are marked, not
  replayed.
- **Profiling is a bounded rollup, not tracing.** `GET /api/profiling` aggregates
  the newest 5,000 tool-audit rows; there is no per-turn trace, time-series
  histogram or OpenTelemetry export.
- **Session window/compaction is basic.** No token-budget-aware rolling summary
  or provider prompt-cache management beyond an append-only prefix.
- **No 10,000-test matrix.** 113 workspace tests plus 10,000 generated adversarial
  inputs and three 2×800-turn soaks is the current evidence.
- **`install.sh` was exercised under real systemd in a privileged Ubuntu 24.04
  container.** It created the `hadal` user, `/var/lib/hadal` (0750), config/env
  (0640) and the unit; `systemctl enable --now hadal` left the service
  `active (running)` (systemd 255) and `/api/health` returned 200. The installer
  now creates `/var/lib/hadal/.hadal/workspace`, matching the unit's `HOME` and
  `workspace = "~/.hadal/workspace"`. A Caddy internal-TLS proxy on `:8443`
  forwarded an HTTPS health check and an authenticated WSS subscribe, with a
  single HSTS header; a public domain with a Let's Encrypt certificate remains
  unverified.
- **Both Docker paths are built at the current commit.** The prebuilt image is
  `sha256:539bc987...`; the default multi-stage source build is
  `hadal:source` `sha256:8ef91dae...`. Both run as uid 10001 with `/data`, and
  `/api/health` plus `hadal version` were checked. On this host, builds need
  `--network=host` because the daemon has no bridge; that is a sandbox
  constraint, not an image requirement.
- **Plugins are not sandboxed.** A Hermes or OpenClaw plugin runs with the
  gateway user's privileges.

## What would unblock the next stage

1. A macOS host with Xcode to compile and sign the iOS shell.
2. An Android device with USB debugging, or a KVM-capable emulator host, to run
   the APK and test WebView, keyboard and downloads.
3. A decision on the desktop target: keep egui, or invest in Tauri/GPUI and its
   platform packaging.
4. A scoped list of OpenClaw/Hermes plugin APIs that must work, since bridging
   every deep SDK surface is a separate project with security implications.
5. A disposable VPS for an end-to-end `install.sh` + Caddy + TLS run.

Until those exist, claims about “Hermes-level”, “all plugins”, “iOS app” and
“10,000 tests” would be overstated. The artifact is usable now for a local or
VPS gateway, web/PWA client, Linux desktop client and inbound messaging; the
unverified surfaces are labelled above.
