# Changelog

All notable changes to Hadal are documented here.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added
- While a turn runs, a moving line under the chat says what the model is doing,
  how long it has taken and how to stop it.
- `AGENTS.md` (or `CLAUDE.md`) is read with a chat's first message, from the working
  directory up to the top of its repository. `/status` lists the files.
- `search_files` takes regular expressions (`regex`) and file patterns (`glob`,
  alone to list files), skips what git ignores, shortens very long lines, and
  says when there are more results.
- The up arrow brings back earlier messages from any chat, and moves between the
  lines of a long one. PgUp, PgDn, the wheel and Ctrl+arrows scroll.

### Changed
- The steps of a turn (reasoning, tool calls and results) fold into one line,
  such as `+ Read 3 files, ran cargo test`. Click it to open them, and again to
  close.
- Sending a message scrolls to the bottom of the chat.
- A message may take 50 steps instead of 16. The limit is in `/settings`, and it
  and the command timeout apply without a restart. A config file that already
  says `max_steps` keeps its value.
- Settings that did nothing are gone (Theme, Contrast, Restore tabs, Multiline
  paste confirmation, Key hints, Log level). Animations, Show unread and Enter
  to send now work.

### Fixed
- Pasting several lines sent each one as its own message. They now stay in the
  message box, which shows them on separate lines and scrolls with the cursor.
  Alt+Enter and Ctrl+J also start a new line.
- A message sent while another was being answered could not be stopped and
  looked idle. It now waits under the working line until its turn begins.
- A turn that reaches the step limit or the model's output limit says so instead
  of "done".
- A command that times out keeps the output it had printed, and a program left
  running in the background no longer holds up the command that started it.
- `/help` opens at its first line.

## [0.3.1] - 2026-12-27

### Changed
- `search_files` reads files in parallel, stops with the turn, and gives up
  after 30 seconds with what it has found.
- Moving the mouse redraws the screen only when it changes a highlight.
- The branch in the status bar is read from `.git` instead of starting `git`
  every five seconds.
- The context is also compacted between the steps of a long reply, not only when
  a message is sent. The message being answered is always kept.

### Fixed
- The last lines of a reply could be hidden below the screen.

## [0.3.0] - 2026-12-24

### Added
- Replies are shown formatted: headings, bold, lists, tables and code blocks.
- The status bar shows tok/s and cache hit rate over the last 10 calls, and a
  context bar with a card on hover.
- Each chat tab has a `×` to close it.
- A `/mcp` screen to add, edit and remove MCP servers without a config file.
  Changes apply without a restart, and `npx` works on Windows.
- MCP servers connect in the background, so a slow one no longer delays startup.
- Sign in with a ChatGPT plan or OpenRouter from `/connect` or `hadal auth`,
  and use your own Claude Code login through the `claude-code` provider.
- Model lists are fetched live from each provider, newest first.
- `delegate` and `switch_model` tools, with a `/delegate` screen to set model
  routes by picking.

### Changed
- The token arrows are gone from the status bar; `/status` still has the totals.
- The effort and approval menus are smaller.
- The splash uses pre-rendered half-block masks built from the reference
  pufferfish, with no runtime row-dropping or upscaling, plus a block-letter
  `hadal` fallback on short panes.
- `hadal auth` keeps the other saved accounts and makes the new key active.
- The CLI approval prompt shows the whole tool call instead of cutting it off.

### Fixed
- ChatGPT replies failed with "expected value at line 1 column 1".
- The context figure added up every call instead of showing the current one,
  and used the configured window over the model's own.
- The tab strip counted tabs as hidden when they were on screen.
- Custom endpoints added in the app were saved disabled, so none of their models
  showed up after the next look at the picker.
- A base URL without `http://` is accepted, and models are fetched as soon as it
  is entered.
- Log warnings no longer print over the TUI; they go to `~/.hadal/hadal.log`.
- `hadal update` names the running version, not the release's, when the build is
  newer, and clears out the old binaries it could not delete on Windows.
- Updating still works when GitHub's API rate limit is used up.
- The terminal UI gains session tabs, a `/settings` panel, several accounts per
  provider, custom endpoints, image attachments, reasoning effort and `/dir`.
- `/backup` and `/doctor` run inside the TUI.
- Shell commands that write or run programs (`find -delete`, `env <cmd>`,
  `git branch -D`, `./ls` and similar) no longer skip approval.
- The Shell and HTTP switches in `/settings` now turn `shell` and `http_fetch`
  off, in the CLI too.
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

## [0.2.0] - 2026-12-15

### Added
- Self-update: `hadal update` checks the latest GitHub release, verifies its
  published SHA-256 checksum, extracts the platform archive, and atomically
  replaces the executable. `hadal update --check` only reports, and `--force`
  reinstalls the latest release.
- The TUI checks for a newer release at startup in the background and shows a
  notice plus a status-bar badge. `/update` installs the update and `/update
  check` only checks. Set `HADAL_NO_UPDATE_CHECK=1` to disable startup checks.

### Changed
- Hadal now ships as a terminal UI and CLI only. Removed the gateway server,
  embedded web/PWA app, native desktop client, Android/iOS shells, messaging
  channels, Docker images, systemd installer and their tests and documentation.
- Removed the `hadal serve` command and the gateway crate; the CLI talks to the
  agent core directly.
- Configuration no longer carries server or channel sections.

### Fixed
- `HADAL_HOME` governs the credential store, workspace, TUI status bar and
  database paths.
- `/connect` saves keys under the provider id and shows real preset model counts.
- `providers` and `doctor` mark only providers with usable credentials.
- `--provider` works for catalog-only providers and fails fast when the named
  provider is missing instead of routing to `ai-gateway`.
- Release tarball stage directories are `0755` regardless of the builder umask.
## [0.1.0] - 2026-12-12

First public release. 🐡

### Added
- Ratatui TUI (`hadal` / `hadal tui`) with pufferfish splash, streaming,
  collapsible thinking/tool blocks, slash autocomplete, `/models` and
  `/connect` dialogs, Ctrl+P palette, live tokens/cache/TPS/context ring,
  and clickable approval modes (Smart / Full Access / Always Ask).
- Generated provider catalog: 313 providers / 3,544 models (models.dev),
  activated on demand by credentials in env vars or `~/.hadal/auth.json`.
- `hadal providers` listing, `hadal auth <provider>` (0600 credential store),
  and live provider reload after `/connect`.
- One-line installers: `scripts/install.sh` (Linux/macOS) and
  `scripts/install.ps1` (Windows PowerShell). The tag-driven
  `.github/workflows/release.yml` builds CLI archives for Linux x86_64/ARM64,
  macOS Intel/Apple Silicon and Windows x86_64, with published SHA-256 files.
- Agent loop with provider streaming, tool calls, approval gates,
  per-session cancellation and automatic context compaction.
- SQLite WAL persistence: sessions, messages, usage, memory FTS5, tool audit.
- MCP stdio/HTTP tools, resources, prompts and OAuth refresh; Hermes and
  OpenClaw plugin sidecars with tool hooks.
- `hadal chat`, `hadal orchestrate`, `hadal backup`, `hadal doctor`.

### Verification
- All workspace Rust tests run with local fixtures and loopback servers only;
  none requires a provider key or external network.
- Provider wire formats are covered for every curated preset, plus 10,000
  generated adversarial inputs per run.
- The packaged release is exercised by `scripts/smoke-release.sh`.

### Known limits
- Real provider credentials are not exercised in CI by design.
- Desktop, web, mobile and gateway surfaces were removed in the TUI/CLI cut.
