# Testing

## Run

```bash
cargo test --workspace --locked
cargo build --release --locked -p hadal-cli
```

Tests use local fixtures and loopback servers only; none requires a provider key
or external network.

## What is covered

- Provider wire formats: all catalog presets are constructed, sent to a local
  capture server, checked for path, auth header and body, and parsed from that
  provider's own SSE format (`tests/provider_contract.rs`).
- SSE decoding: multiline data, every byte split point of a multi-event UTF-8
  payload, and byte-at-a-time delivery.
- Agent loop: tool calls, multi-step turns, approval gates, persistence,
  idempotent turns, autolearn bounds and per-bot tool allowlists.
- Store: SQLite CRUD, FTS5 search, compaction, schema migration and allowed-tools
  storage.
- TUI: splash masks at 80×24, 100×30, 120×40 and 200×60; the block wordmark
  fallback; centring; resize refits; and a pane-boundary check against the
  sidebar and editor using Ratatui's `TestBackend`.
- Plugins: MCP stdio and HTTP fixtures, Hermes sidecar tools/hooks, OpenClaw
  sidecar tools/hooks, and the AG-UI client against a local contract server.
- Tools: path sandbox, symlink escape, shell policy, output caps, screen capture
  and OCR under Xvfb.

## Generated adversarial inputs

Two property tests use `proptest` with a manual runner configured for 5,000
cases each, so every `cargo test --workspace` run generates 10,000 inputs:

| Test | Inputs | Invariant |
| --- | --- | --- |
| `generated_paths_never_escape_the_workspace` | 5,000 random relative paths from `[A-Za-z0-9_./ -]` | any path that resolves must stay under the workspace root |
| `generated_metacharacter_commands_are_never_read_only` | 5,000 commands containing a shell control character (`;`, `&`, pipe, redirect, backtick, `$`, newline) | the read-only classifier must never return true |

These complement, not replace, the provider matrix.

## Release smoke test

`scripts/smoke-release.sh [tarball]` unpacks the packaged release into a temp
directory, finds the `hadal` binary, runs `--version`, and checks the output.
This catches packaging regressions that unit tests cannot see.

## What is not measured

- No line-coverage tool is installed; coverage gates are not enforced.
- No 24-hour soak test runs in the default suite.
- No provider is exercised with real credentials; contract tests use local
  capture servers.
- TUI layout is checked with `TestBackend`; screenshots are manual, on Windows
  Terminal and Linux terminals.
