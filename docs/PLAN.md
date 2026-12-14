# Hadal — Master Plan

Status: Phase 0 implemented and verified. Phases 1–8 planned.
Last updated: 2026-11-08.
Author: Hadal project.

---

## 1. Goal

Build the best general-purpose agent runtime: one fast, local-first daemon that

1. runs on a laptop, a VPS or a container,
2. is driven by a web app, a desktop shell and mobile clients over one protocol,
3. uses any model provider without core changes,
4. executes real tools under explicit approval and audit,
5. learns through durable memory and skills,
6. can load the plugin ecosystems that already exist (MCP first, then Hermes and OpenClaw sidecars, and AG-UI agents),
7. and stays fast: low idle cost, stable prompt prefixes, bounded memory, predictable streaming.

Non-goals for v1: a hosted multi-tenant SaaS, a model training stack, a marketplace, a browser IDE, or a replacement for provider dashboards.

---

## 2. What the reference systems actually are

All four were cloned and read. Briefs with file paths and interface excerpts are in `research/notes/`.

| Project | Stack | Size / shape | What to take | What not to copy |
|---|---|---|---|---|
| **Hermes Agent** (NousResearch, MIT) | Python, 10,943 `.py` files, Electron desktop, many gateways | Agent core split across ~25 phase modules; 42 provider profiles; 26 platform adapters; skills + plugins + MCP; SQLite state with FTS | Prompt caching as a hard invariant; declarative provider profiles; failure taxonomy; progressive tool disclosure; skills index; durable admission; append-only transcript with display/API content split | 60-keyword constructors, process-global mutable state, facade/sibling sprawl, retrofit profile multiplexing |
| **OpenClaw** (MIT) | TypeScript monorepo, 25 packages, 185 plugin dirs, 34 channels, Rust gateway-client/node crates, Tauri Linux app, native macOS/iOS/Android | One gateway owns every channel; JSON-over-WS protocol v4; manifest-first plugins; session/window/event split | Append-only method policy table; manifest-first metadata; adapter-as-optional-traits; separate ingress resolver; two-layer pairing; structured receipts | Unsandboxed in-process native plugins; allowlist by id without provenance; config sprawl; documentation-as-architecture |
| **OpenMausBot** (Apache-2.0) | TypeScript, React + Electron + Node, ~121 driver modules, native mobile clients (source not in snapshot) | Messaging app whose contacts are agents; SSE-first harness; bot box sandbox; routines | Canonical event union + resumable SSE; pairing-first trust; per-turn capability tokens; bot-box isolation (namespaces, egress gate, credential broker); assignment job runtime; markdown memory with load budget; proactive routines | 15.6k-line god router; provider quirk sprawl; default "full" access; accumulate-then-consolidate job model |
| **OpenBot** (CopilotKit, MIT) | TypeScript/Bun, Postgres, React, Tauri desktop, Expo mobile | Workspace for AI coworkers; AG-UI 1.0; browser computer per bot; component protocol | AG-UI in both roles; client-side tool loop; signed run assertions; interrupt shape; component registry as tools with server-side checks | Hosted memory dependency; 3.1k-line middleware pile; browser-owned component catalog; shared computer as a tenant boundary |

The common shape: a long-lived gateway, a narrow agent loop, capability at the edges, append-only history, and explicit approval. Hadal adopts that shape and drops the parts each project itself flags as debt.

---

## 3. Thesis

**Speed is an architecture property, not a language claim.** Rust removes GC pauses and gives predictable latency, but the large wins are:

- stable system prompt and append-only prefix → provider prompt-cache hits;
- one tool array, progressively disclosed when it grows;
- streaming pass-through with no per-token JSON re-encode;
- SQLite WAL + small prepared statements on a blocking pool;
- no per-turn process spawn for the agent core;
- lazy plugins: nothing loads until a tool is called.

**Compatibility is a protocol problem, not a rewrite.** Hadal does not port other agents' code. It speaks their contracts:

- **MCP** for tools (Hermes, OpenClaw, MausBot and Claude all support it);
- **`SKILL.md`** for procedures (same frontmatter contract);
- **sidecar hosts** that load a Hermes Python plugin or an OpenClaw TypeScript plugin out-of-process and translate its registrations into Hadal tools/hooks;
- **AG-UI 1.0** as an inbound and outbound agent transport for OpenBot-style coworkers.

**Safety is explicit.** Third-party native code never runs inside the gateway process. Approvals are per-call and auditable. Secrets stay in the environment; the model sees tool results, not keys.

---

## 4. Architecture

```
┌────────────────────────────────────────────────────────────────────┐
│ Clients                                                            │
│  Web/PWA (shipped)   Tauri desktop (M2)   iOS/Android (M6)         │
│  CLI (shipped)       AG-UI clients (M5)   messaging channels (M4)  │
└───────────────────────────────┬────────────────────────────────────┘
                                │ HTTP + WebSocket (JSON events)
┌───────────────────────────────▼────────────────────────────────────┐
│ hadal-gateway (axum)                                               │
│  pairing · device tokens · origin checks · approvals · static PWA  │
│  REST: sessions, prompt, memory, providers, devices                │
│  WS: subscribe, prompt, approval, streamed AgentEvent              │
└───────────────────────────────┬────────────────────────────────────┘
                                │
┌───────────────────────────────▼────────────────────────────────────┐
│ hadal-core                                                         │
│  Agent loop ── Provider trait ── OpenAI / Anthropic / Gemini       │
│      │            retries · SSE · tool-call assembly · usage       │
│      ├── ToolRegistry ── builtins · MCP tools · sidecar tools      │
│      ├── Approval policy (ask / auto / deny)                       │
│      ├── Skills (SKILL.md) · Memory (trait)                        │
│      └── Response cache · context compaction                       │
└───────────────────────────────┬────────────────────────────────────┘
                                │
┌───────────────────────────────▼────────────────────────────────────┐
│ hadal-store (SQLite WAL)                                           │
│  sessions · messages · usage · devices · memories (FTS5) · kv      │
└────────────────────────────────────────────────────────────────────┘
```

### Data flow of one turn

1. Client sends `prompt` over WS (or `POST /api/sessions/{id}/prompt`).
2. Gateway checks session + auth, takes the session bus, spawns `Agent::run_turn`.
3. Agent takes the per-session lock, loads history, appends the user message.
4. On the first turn it persists a system message containing identity, workspace, date, memory context and the skills index. That message never changes for the session, preserving the provider prefix.
5. If the prompt exceeds `context_window × compress_at`, the agent summarizes older turns with the same provider and stores a compaction summary. This is the only sanctioned prefix change.
6. The provider streams text and assembles tool calls.
7. Each tool call is emitted as an event; mutating calls wait on the approval broker. Results are persisted and fed back.
8. The loop ends when the model returns no tool calls, `max_steps` is hit, or the turn fails.
9. `TurnFinished` carries usage, duration and step count.

---

## 5. Roadmap

Each phase has an acceptance gate. A phase is done only when its gate runs in CI and the artifacts are in the repo.

### M0 — Foundation (done)

Deliverables: Rust workspace, provider abstraction with four wire formats (OpenAI Chat Completions, Anthropic Messages, Gemini, OpenAI Responses), agent loop, tools, SQLite store, MCP host, gateway, web/PWA, CLI, docs, tests.

Gate:
- `cargo test --workspace` green;
- live browser chat against a mock provider;
- approval round-trip writes a real file;
- MCP fixture call returns its result;
- no warnings except one known lint (tracked).

### M1 — Durable state and admission

- Session/window/event split: `session_windows` (`initial|reset|fork|compaction`), immutable `transcript_events`, active projection. Compaction forks a window instead of deleting rows.
- `content` vs `api_content` split for display-only transforms.
- Durable inbound queue with idempotency keys, claim tokens and restart recovery; queue modes `followup|steer|interrupt`.
- Turn leases with a writer-run fence on every commit.
- Gate: kill -9 the gateway mid-turn; restart; queued prompt runs exactly once; transcript is intact; fuzz test replays 10k random event sequences.

### M2 — Desktop and polish

- **Shipped:** `apps/desktop-native`, a pure-Rust egui client with pairing, sessions, WebSocket streaming, tool rows and approvals. Verified on Linux under Xvfb; no webview, no Tauri dependency.
- **Planned:** Tauri 2 shell around the web app for macOS, Windows, Linux; one Rust `hadal-client` crate for gateway dialing; tray, notifications, file drop, deep links (`hadal://pair?code=...`).
- Decision record on GPUI: not v1. GPUI is Zed's framework, macOS-first, Linux support needs a modern Wayland/X11 stack and has weaker accessibility/IME coverage; it would fork the UI and block mobile. Revisit only for a native power-user client after M2 ship data.
- Gate: signed builds for three OSes; 8-hour session with no RSS growth > 5%; desktop connects to a remote gateway over TLS.

### M3 — Gateway hardening

- JSON-RPC envelope with method descriptors (one table, mandatory entry), scopes, per-method rate limits, protocol version + N-1 compatibility.
- Two-layer pairing: device admission (short-lived) separate from capability grants (durable).
- Signed challenge (`v1|device|client|role|scopes|time|nonce|platform`) with Ed25519; replay window.
- Resumable event stream (`stream_id:seq`, replay buffer + hydrate-on-gap).
- Gate: protocol fuzzer (10k malformed frames) finds no panic; replay test kills the socket at every 10th event and resumes without loss/duplication.

### M4 — Channels, routines and sidecar plugins

- Channel adapter trait: `connect`, `send`, `receipt`, optional threading/media/mentions. Start with Telegram, Discord, Slack, Email, WebChat; add WhatsApp/Signal/Matrix after.
- Ingress resolver separate from adapters: allowlists, pairing, mention policy, route selection.
- Durable assignment/job runtime: budgets (requests/executions/wakes), clocks, wake lane, restart policy.
- Proactive routines with pre-model `checks`, `{"quiet":true}`, read-and-draft mode.
- Hermes sidecar: **tools + pre/post hooks shipped** — Python child loads `plugin.yaml` + `register(ctx)`, maps `register_tool`, and runs `pre_tool_call` (block/modify, fail closed) and `post_tool_call` for every tool; other hooks remain M4 work.
- OpenClaw sidecar: **basic tools + before/after hooks shipped** — Node child reads `openclaw.plugin.json`, calls `register(api)`, maps `registerTool`, and runs `before_tool_call` (block/rewrite, fail closed) and `after_tool_call` for every tool; deep SDK imports, channels and providers remain M4/M7.
- Generic webhook + Telegram + Slack + Discord + WhatsApp: **shipped** — `/channels/webhook`, `/channels/telegram`, `/channels/slack`, `/channels/discord` and `/channels/whatsapp` map a chat id to one durable session. Slack verifies HMAC; Discord verifies Ed25519 and defers `/ask`; WhatsApp verifies `X-Hub-Signature-256` and answers the Meta challenge. Media, templates, dedupe and status receipts remain.
- Bot profiles: **shipped, runtime CRUD + tool allowlists + edit/delete UI** — `[[bots]]` seeds SQLite KV `bots`; `GET/POST /api/bots` and `DELETE /api/bots/{id}` manage profiles, `allowed_tools` filters specs and blocks calls, and the sidebar edits and deletes them. `hadal orchestrate` runs every selected bot concurrently and `--synthesize` adds one coordinator turn. Bot-to-bot delegation remains.
- Runtime profile: **shipped** — `GET /api/stats` reports uptime, RSS, session/message/token totals, providers and bots; Settings renders it. Per-tool histograms and trace export remain M8.
- Autolearn: **shipped opt-in** — after every N user turns, a background pass extracts up to three durable facts and writes them to memory tagged `auto`/`learned`/`session:<id>`. No review queue, dedupe or skill generation yet.
- AG-UI server: **text and tool bridge shipped** — `POST /agui` streams `RUN_STARTED`/`TEXT_MESSAGE_*`/`TOOL_CALL_*`/`RUN_FINISHED`, maps `threadId` to a durable session, is off unless `HADAL_AGUI_SECRET` is set, and auto-approves tools. Client-supplied tools, state, interrupts and component rendering remain M5.
- AG-UI client: **tool bridge shipped** — `[[agui_agents]]` entries add an `agui_agent` tool that calls an external AG-UI agent and returns its text; remote tools run remotely. Full coworker state/interrupts remain M5.
- Screen tools: **shipped opt-in** — X11 capture + OCR, click, type and keysym tools behind `tools.screen_enabled`; verified on Xvfb. Vision interpretation, Wayland/native capture and a remote desktop stream remain.
- Durable turn ledger: **shipped** — REST and WS prompts persist `queued`/`running`/`done`/`error`/`interrupted` with optional idempotency keys and `GET /api/turns/{id}`. Interrupted turns are marked, not replayed; exactly-once tool effects remain M1/M3.
- Gate: load 10 real plugins from each ecosystem; a matrix test records supported/ignored surfaces; a hostile plugin cannot read the gateway's env or files outside its sandbox.

### M5 — AG-UI and components

- Server role: `POST /api/agui` accepts `RunAgentInput`, emits `RUN_STARTED`, text/tool events, `RUN_FINISHED|RUN_ERROR`; client-side tool loop supported.
- Client role: add a remote AG-UI agent as a coworker/tool; signed run assertion with 10-minute TTL.
- Interrupt shape (`outcome.interrupts` + custom waiting event) so any AG-UI client can render approvals.
- Component registry: server-checked `decision` then `call`, per-component data grants. Components may render only server-supplied data.
- Gate: OpenBot's minimal `agent-bot` runs against Hadal; Hadal runs as an AG-UI coworker in an OpenBot deployment; both recordings match event-for-event.

### M6 — Mobile and device nodes

- PWA is the shipped mobile path now (installable, standalone, service worker).
- Native shells via Tauri 2 mobile sharing the web UI; then native device nodes for camera/screen/notifications/location.
- Pairing QR: address + one-time credential (+ desktop public key for secret handoff). LAN cleartext refused for credentials.
- Gate: pair iOS and Android over LAN and Tailscale; 30-minute screen-off session survives backgrounding; revoked device cannot reconnect.

### M7 — Provider depth

- 51 presets shipped, including ChatGPT/Codex (`responses`), Claude subscription (`anthropic` + bearer), OpenCode, CommandCode, coding plans and gateways. Subscription presets accept static OAuth tokens today.
- Credential pools (fill-first/round-robin/least-used), cooldowns, single-owner refresh-token store, encrypted at rest.
- OAuth device/PKCE flows for the providers that need them; Bedrock SigV4; Vertex service accounts; Azure deployment routing.
- Model catalog refresh (6 h), context-window and capability table, aux model for compaction/titles.
- Failover taxonomy (auth, billing, rate limit, overloaded, timeout, context overflow, model missing, policy, format) with per-class recovery.
- Gate: 51-provider conformance table; recorded fixtures for each wire format; failover chaos test (429 → rotate → fallback) preserves the transcript.

### M8 — Scale, observability and release

- OpenTelemetry traces/metrics; per-turn `turn_id` through provider, tools and store.
- Load test: 1k concurrent WS clients, 100 sessions, p95 event latency < 50 ms on 2 vCPU for non-model work.
- Soak: 24 h, 10k turns, RSS slope < 1 MB/h; SQLite size bounded by retention; zero fd leaks.
- Security: threat model, dependency audit, secret scanning, sandbox escape tests, signed releases, SBOM.
- Docs: read-and-check PDF per phase, reproducible commands, raw results.

---

## 6. Test strategy

The "10,000 tests" goal is met by generated coverage, not by 10k handwritten cases. Five layers:

1. **Unit** (Rust `#[test]`): parsing, message conversion, path policy, token estimation, cache keys, FTS query sanitization. Target 300+.
2. **Contract fixtures**: recorded provider streams (OpenAI, Anthropic, Gemini) replayed through the SSE decoder; every provider preset gets a request-shape assertion. Target 42 providers × 8 cases = 336.
3. **Integration**: real axum listener, real SQLite, real WS, mock provider; tool loop, approval, pairing, reconnect, compaction. Target 100+.
4. **Property/fuzz**: SSE chunk boundaries (every split of a known stream), protocol frames (10k mutations), path traversal corpus, JSON tool arguments, header injection. `proptest` + `cargo-fuzz`.
5. **Soak/load/leak**: 24 h turn generator, RSS/fd/SQLite sampling, concurrent clients, restart injection. One run per release, results committed.

Gates: no test may depend on external network; fixtures are checked in; a failing provider fixture blocks release. Coverage target 80% line for core/store, 70% gateway.

Current evidence (Phase 0): 102 workspace tests green (`cargo test --workspace`) plus one native-desktop test, including 10,000 generated adversarial inputs per run (5,000 sandbox paths, 5,000 shell metacharacter commands), a contract test that builds, sends and parses all 51 provider presets against local capture servers, an external AG-UI client contract test, an HTTP MCP contract test, a signed Discord PING test, a bot allowlist enforcement test, and a WhatsApp challenge/text/signature test, plus a live browser run covering pairing/loopback, streaming, tool call, approval and file write, bot creation through the sidebar, a live Responses-API tool round-trip, a live webhook channel round-trip, a live Slack challenge, a live AG-UI stream, a live three-bot `orchestrate` run with a tool-free synthesis turn, a live autolearn run that persisted two facts to memory, a live native desktop turn over WebSocket, a bot session opened from the sidebar, an Xvfb screen capture/OCR/click run, and idempotent REST turns.

---

## 7. Performance plan

Targets on the 2-vCPU aarch64 reference host (no GPU):

| Metric | Target | Method |
|---|---|---|
| Gateway overhead per request (non-model) | p95 < 5 ms | release build, 10k health/session reads |
| Event fan-out latency | p95 < 20 ms | WS client timestamps vs server `TurnStarted` |
| Agent loop overhead per provider chunk | < 1 ms | mock provider emitting 10k chunks |
| Idle RSS | < 40 MB | 1 session, no clients |
| 100-turn RSS growth | < 10 MB | soak, sampled |
| Cold start to listening | < 150 ms | release binary, empty DB |
| Prompt cache hit rate (Anthropic) | > 80% of input tokens on turns 2+ | provider usage `cache_read_input_tokens` |
| Tool-array cost | < 2k tokens for 20 tools | progressive disclosure when > 24 tools |

Techniques already in place: HTTP/2 pooled clients, streaming SSE decoder with byte buffering, SQLite WAL/NORMAL, `spawn_blocking` DB, per-session locks, exact-match response cache, stable system prompt, Anthropic cache breakpoints. Planned: progressive tool disclosure, zero-copy event encoding, `simd-json` only if profiling proves it, connection reuse for WS fan-out, jemalloc/mimalloc comparison.

Benchmarks are run on release builds and committed with hardware details; debug numbers are not reported.

---

## 8. Security model

- **Trust boundaries**: loopback browser vs paired device vs public origin. Loopback is trusted only when `server.trust_loopback` is true; a non-loopback bind forces pairing.
- **Pairing**: 10-symbol code from an unambiguous alphabet, constant-time compare, hashed device tokens, revocation, 8 failed attempts per client per minute, and code rotation after every successful pair. M3 adds signed challenges.
- **Approvals**: `ask` is the default. Mutating tools wait; read-only shell commands are classified conservatively (no metacharacters). `deny` makes a session read-only. Approval decisions are events, not model text.
- **Filesystem**: tool paths are lexically normalized and canonicalized against the workspace + allowed roots; symlink escapes rejected.
- **Shell**: denied-command list, timeout, output cap, process group; secrets are inherited today — M3 moves to a filtered env and a secret broker.
- **Plugins**: MCP servers are child processes with explicit env; third-party Hermes/OpenClaw plugins will run out-of-process, never in the gateway.
- **Network**: WS Origin must match Host; no CORS; API requires JSON content type. MCP HTTP URLs are operator-configured and trusted; M3 adds SSRF policy for `http_fetch`.
- **Secrets**: API keys from env/.env only; config holds env var names, never values; `/api/providers` reports presence, not the key.

Open risks tracked in `docs/PLAN.md` §11: prompt injection through tool results, approval fatigue, SSRF, plugin supply chain, LAN cleartext.

---

## 9. Licensing and provenance

Hadal is Apache-2.0. The reference repos are MIT (Hermes, OpenClaw, OpenBot) and Apache-2.0 (OpenMausBot). No source code is copied; the briefs record interfaces and design ideas. Any future code reuse must carry its license and NOTICE. The `research/repos/` clones are excluded from the Hadal repository and are not redistributed.

---

## 10. Repository conventions

- One Rust crate per boundary; no crate reaches into another's internals.
- Provider and tool behavior is data or a trait implementation, never a branch in the agent loop.
- Every external effect emits an event and is persisted before the next model call.
- Errors are typed; user-visible messages say what failed and what to do.
- Docs state implemented / scaffolded / planned explicitly. A plan is never presented as shipped.

---

## 11. Open questions

1. **Desktop shell**: Tauri 2 is the plan; validate WebKitGTK performance on low-end Linux before committing. GPUI stays a research spike.
2. **Mobile**: Tauri mobile vs native shells; device-node capabilities may force native for camera/screen.
3. **Compaction**: summarize in-place vs fork a new window. M1 implements fork; measure prompt-cache impact.
4. **Memory**: SQLite FTS + markdown journal is enough for v1; vector recall only if evals show a gap.
5. **Plugin ABI**: sidecar JSON is simple but chatty; measure per-call overhead before adding a shared-memory transport.
6. **Multi-user**: one owner per deployment for v1. If added, scoping must be designed up front, not retrofitted.
