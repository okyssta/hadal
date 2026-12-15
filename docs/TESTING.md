# Testing

## Run

```bash
cargo test --workspace
```

The workspace contains only `hadal-core`, `hadal-store` and `hadal-cli`. Tests
use local fixtures and loopback mock servers only; none requires a provider key
or external network.

## What is covered

- Provider wire formats: every curated preset is constructed, sent to a local
  capture server, checked for path, auth header and body, and parsed from that
  provider's own SSE format (`tests/provider_contract.rs`).
- SSE decoding: multiline data, every byte split point of a multi-event UTF-8
  payload, and byte-at-a-time delivery.
- Agent loop: tool calls, multi-step turns, approval gates, persistence,
  idempotent turns, autolearn bounds and per-bot tool allowlists.
- Store: SQLite CRUD, FTS5 search, compaction, schema migration and allowed-tools
  storage.
- CLI: bot route resolution, orchestration synthesis prompts and self-update
  (version ordering, mock release feed, checksum mismatch rejection, in-place
  binary replacement), plus the packaged release smoke test.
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

These complement, not replace, the provider matrix. The manual runner fixes the
case count at 5,000 per test; change the `Config` in the test if you need more.

## Release smoke test

`scripts/smoke-release.sh [tarball]` unpacks the packaged release into a temp
directory and checks the binary works from a clean `HADAL_HOME`: `init`,
`version`, `providers --filter deepseek`, `doctor`, and `--help`. It also asserts
the removed `serve` command no longer appears. This catches packaging and CLI
regressions that unit tests cannot see.

## Optional TUI check

The TUI is exercised manually in a real terminal (for example tmux): bare
`hadal`, `/help`, `/connect` key save, `/models`, `/quit`. Automated tests do
not drive the terminal UI.

## What is not measured

- No line-coverage tool is installed; coverage targets are not enforced by a gate.
- No 24-hour soak or multi-host load test runs in the default suite.
- No provider is exercised with real credentials; contract tests use local
  capture servers.
