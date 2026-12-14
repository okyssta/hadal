# Testing

## Run

```bash
cargo test --workspace
cargo test --manifest-path apps/desktop-native/Cargo.toml
```

102 workspace tests plus one desktop test. Tests use local fixtures and loopback
servers only; none requires a provider key or external network.

## Web app and messaging end-to-end tests

Two dependency-free Node suites live in `apps/web/tests/`:

```bash
# Gateway already running on :8788 with mock provider
node apps/web/tests/web-e2e.mjs http://127.0.0.1:8788

# Self-contained: temp home + mock Telegram/Slack/Discord/WhatsApp APIs
node apps/web/tests/messaging-e2e.mjs
```

The web suite covers boot/provider list, streaming chat, tool approval and a
real file write, tool denial and its audit entry, regenerate, branch, provider
switching, all sidebar panels including the live Screen capture, session search,
artifact preview, live provider models, memory add/search, bot creation,
session rename/delete, cancellation of a slow turn, reload persistence, Markdown
export, and the mobile drawer; it fails on uncaught browser exceptions. With
`PAIR_CODE` set (see `auth-e2e.sh`), two extra tests first reject a wrong pairing
code, accept the printed one, and run the entire suite against a gateway with
`trust_loopback = false`, including token-authenticated artifact and bot calls;
the last test revokes the device, asserts its token now gets 401, reloads, and
asserts the pairing gate returns with the stored token cleared.
The messaging suite verifies generic webhook (missing secret rejected, signed
success), Telegram (success and bad secret), Slack (challenge,
signed message, thread_ts), Discord (PING, deferred `/ask`, inline `/ask`,
unknown command, session reuse), WhatsApp text and inbound media round-trips
through the agent. See `apps/web/tests/README.md`.

## What is covered

- Provider wire formats: all 51 catalog presets are constructed, sent to a local
  capture server, checked for path, auth header and body, and parsed from that
  provider's own SSE format (`tests/provider_contract.rs`).
- SSE decoding: multiline data, every byte split point of a multi-event UTF-8
  payload, and byte-at-a-time delivery.
- Agent loop: tool calls, multi-step turns, approval gates, persistence,
  idempotent turns, autolearn bounds and per-bot tool allowlists.
- Store: SQLite CRUD, FTS5 search, compaction, schema migration and allowed-tools
  storage.
- Gateway: pairing, hashed device tokens, auth rejection, WebSocket chat, REST
  prompts, turn status, bot CRUD, AG-UI events, Slack/Discord/WhatsApp signatures
  and channel session mapping.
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
directory, runs `hadal init`, starts `serve` on port 8799 with a throwaway
`HADAL_HOME`, and asserts `/api/health`, the embedded UI (`<title>Hadal`), the
manifest and the service worker all return 200. It also checks that the tarball
contains `hadal`, `hadal-desktop` and `hadal-android.apk`, then kills the server.
This catches packaging regressions that unit tests cannot see.

## What is not measured

- No line-coverage tool is installed; the plan's 80%/70% targets are not
  enforced by a gate yet.
- No 24-hour soak or multi-host load test runs in the default suite. The
  committed benchmark scripts under `bench/` produced the numbers in the report.
- No provider is exercised with real credentials; contract tests use local
  capture servers.
- No mobile client tests; the web app is a PWA.
