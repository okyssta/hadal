# Changelog

All notable changes to Hadal are documented here.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Changed
- TUI-only release: the HTTP/WebSocket gateway, web/PWA client, native desktop
  client, Android/iOS shells, channels, orchestration and Docker deployment are
  removed. `hadal` and `hadal tui` open the same Ratatui UI.
- The splash uses pre-rendered half-block masks built from the reference
  pufferfish, with no runtime row-dropping or upscaling, plus a block-letter
  `hadal` fallback on short panes.
- `/backup` and `/doctor` now run inside the TUI; `/connect` stores provider keys
  in `HADAL_HOME/auth.json`.
- Fresh configs omit the legacy `server`, `channels` and `bots` tables; existing
  files still parse them, and no database tables were dropped.

### Fixed
- Shell commands that write or run programs (`find -delete`, `env <cmd>`,
  `git branch -D`, `./ls` and similar) no longer skip approval.
- The Shell and HTTP switches in `/settings` now turn `shell` and `http_fetch`
  off.
- Shell commands that print the environment or read outside the workspace now
  need approval, and `search_files` no longer reads through symlinks.
- Smart mode asks before `http_fetch` sends anything but GET or HEAD.
- A tool call interrupted by a crash or quit no longer breaks its session, and
  tool call ids are unique even when a provider repeats them.
- Stop (Esc / Ctrl+C) now ends a running tool and skips the remaining calls.
- A tool that crashes reports an error instead of hanging the turn.
- Compaction no longer separates a tool result from its call or drops the
  previous summary, and leaves thinking models room to write one.
- The response cache no longer replays tool calls, and tells apart providers,
  effort levels and attached images.
- Reasoning effort works on current Claude models (they rejected the thinking
  budget and `temperature`), and tool loops send signed thinking back.
- Gemini tool calls return their thought signatures, and tool schemas with
  `additionalProperties` are accepted.
- DeepSeek and Kimi get their reasoning back, so tool use works past the first
  step; servers that omit tool call indexes no longer merge calls.
- OpenAI reasoning models are no longer sent `temperature` or `max_tokens`.
- Long streams are no longer cut off after ten minutes, and the Gemini key stays
  out of request URLs.
- Anthropic conversations are prompt-cached, not just the system prompt.
- The `shell` tool works on Windows outside Git Bash, using Git's `sh`.
- A command that times out or is stopped takes its child processes with it, and
  endless output no longer fills memory.
- Long tool results keep their end, where errors usually are.
- `http_fetch` no longer crashes on large non-ASCII pages.
- `edit_file` and `apply_patch` work on files with Windows line endings.
- The transcript keeps line breaks and indentation; paragraphs, lists and code
  blocks no longer run together.
- Replies and tool results no longer appear twice after a turn, and errors that
  stop a turn are always shown.
- Tool calls read as `shell  echo hi` rather than JSON, results sit under them,
  and the approval box lays out the whole command or edit.
- `/help`, `/doctor` and `/providers` are no longer double spaced; the command
  palette is framed like the other dialogs; menus stay on one row per entry and
  dialogs clear the input box in small windows; the model picker no longer
  shows a blank entry for an endpoint with no model list.
- The release binary is about 11% smaller.
- Long streaming replies redraw about four times faster, at most 30 times a
  second.

## [0.1.0] - 2026-12-12

First public release. 🐡

### Added
- Ratatui TUI (`hadal` / `hadal tui`) with pufferfish splash, streaming,
  collapsible thinking/tool blocks, slash autocomplete, `/models` +
  `/connect` dialogs, Ctrl+P palette, live tokens/cache/TPS/context ring,
  and clickable approval modes (Smart / Full Access / Always Ask).
- Generated provider catalog: 313 providers / 3,544 models (models.dev),
  activated on demand by credentials in env vars or `~/.hadal/auth.json`.
- `hadal providers` listing, `hadal auth <provider>` (0600 store),
  live provider reload after `/connect`.
- One-line installers: `scripts/install.sh` (Linux/macOS) and
  `scripts/install.ps1` (Windows PowerShell); tag-driven
  `.github/workflows/release.yml` builds CLI binaries for
  Linux x86_64/ARM64, macOS Intel/Apple Silicon, Windows x86_64.
- Gateway (`hadal serve`): HTTP/WebSocket, web/PWA client, MCP host,
  skills, memory, orchestration, audit trail, session search/export/fork.

# Changelog

All notable changes are recorded here. Releases are built by GitHub Actions;
the `v0.1.0` tag is the first packaged release.

## v0.1.0 — first packaged release

### Added

- Rust agent daemon with provider streaming, tool calls, approval gates,
  per-session cancellation and automatic context compaction.
- SQLite WAL persistence: sessions, messages, usage, memory FTS5, device tokens,
  turn ledger and tool audit.
- REST + WebSocket gateway with pairing, hashed device tokens, origin checks,
  security headers and a one-time pairing-code rotation.
- Web app/PWA with streaming chat, approval cards, artifacts, knowledge,
  audit/profile panels, session search/export, attachments, automations and
  bot management.
- Pure-Rust egui desktop client with pairing, streaming, approvals, Stop,
  provider/model route picker, title filter, delete and reconnect.
- Android WebView shell, built as a signed sideload APK.
- MCP stdio/HTTP tools, resources, prompts and OAuth refresh; Hermes and
  OpenClaw plugin sidecars with tool hooks.
- Telegram, Slack, Discord, WhatsApp and generic webhook channels.
- Docker (prebuilt and multi-stage), systemd installer, Caddyfile and a
  fresh-release smoke test.

### Verification at release

- 113 workspace Rust tests, 1 desktop test, 18 web E2E tests (20 with pairing),
  13 messaging tests.
- Both Docker images built and health-checked.
- systemd install and Caddy HTTPS/WSS proxy exercised locally.

### Known limits

- Real provider credentials and public TLS are not part of CI.
- Android APK has not been run on a device or emulator.
- iOS is source-only; macOS/Windows desktop binaries are not built yet.
