# OpenMausBot → Hadal: architecture brief

`milind-soni/OpenMausBot` @ `bcad12d` (2026-11-08), v0.1.149, Apache-2.0. TypeScript strict, React 19 + Vite + Tailwind, Electron, Node ≥24, `node:sqlite`; no Rust.

## 1. Product shape and layout

A messaging app whose contacts are agents. Each bot has a model, `SOUL.md`, workspace, memory, skills, Composio apps, optionally a computer. Bots form rooms, departments and Chief-of-Staff teams, and delegate to each other.

- `server/` — harness: HTTP API, SSE, scheduler, drivers, computers. `server/index.ts` is 15,636 lines.
- `src/` — React shell; server-backed store, one reducer, no client transports.
- `electron/` — shells, embedded harness, CUA host, companion lifecycle, updater.
- `shared/` — `wire.ts` (`ServerFrame`), `runtime-events.ts`, `approval-mode.ts`, `pairing-code.ts`.
- `companion/` — phone/desktop-client sidecar; `relay/` — WS splice relay (`omb-relay.v1`).
- `connector/` — outbound-only VPS agent: enrolls with Cloud Admin, runs signed jobs, yamux-tunnels HTTP home.

Only `"."`, `apps/docs` and `cloudflare/control-plane` are pnpm workspace packages; `server/`, `shared/`, `companion/`, `relay/` and `connector/` are built by root scripts. In Rust, make every crate a real member.

## 2. Gateway/server

Two processes. The renderer sends typed HTTP commands and folds one SSE stream; it owns no other transport. Harness `127.0.0.1:8799`, webhooks `:8800`, companion `:8810` (devices) / `:8811` (loopback control) / `:8812` (hosted gateway), Electron relay `:8798`. Chat is not on WebSockets; they carry only viewers, browser streams, shared-computer links and the relay.

`GET /api/events` is `text/event-stream` with `x-accel-buffering: no`. Connect writes:

```ts
{ kind: "hello", cursor: `${STREAM_ID}:${lastSeq}`, resumed }
```

(`server/index.ts:14858`). `Last-Event-ID` beats `?since=`; a cursor past the in-memory replay buffer gets `resumed:false` and the client hydrates. Routing is hand-rolled: 79 `if (method === …)` branches and 77 literal `path === "/api/…"` comparisons in `server/index.ts`, with 98 non-test modules under `server/routes/` spliced in.

**Auth is three boundaries.** Loopback is the owner, *except a browser*: `Sec-Fetch-Site`/`Sec-Fetch-Dest`, or a WS `Origin`, forces a session even from `127.0.0.1`. A paired session is an `HttpOnly` cookie (30 d, renewed to 180 d) or bearer, scoped `admin` or `phone` (chat + approvals). `/api/internal/*` accepts only per-turn capability tokens. `EventSource` can't set headers, so native clients mint a 5-minute ticket: `POST /api/auth/stream-ticket` → `GET /api/events?ticket=…`.

**Pairing.** 12 symbols from `23456789ABCDEFGHJKLMNPQRSTUVWXYZ` (~60 bits), shown `7KQ2-M9XD-H4TP`; QR carries an `omb_pair_…` 43-char credential instead (`shared/pairing-code.ts`). One use, 10 min default (24 h with `--ttl`); five wrong codes per address per five minutes locks it. `GET /.well-known/openmausbot/environment` is public: `environmentId`, label, version, capabilities; saved connections pin the id so a reused hostname is refused.

**Self-hosting:** six ways in — `--public-url` (user TLS proxy), `--domain` (pinned Caddy + Let's Encrypt), `--tailscale`, `--lan` (drops non-private peers; plain HTTP only there), `--tunnel` (reserved `c-….openmausbot.com`, always proxied, never owner), SSH tunnel — or Compose with Caddy in the server netns. `serve` with no way in mints no code. Shared hosts set `OMB_LOOPBACK_TRUST=service`, reducing session-less loopback to reads, send, stop, decline and `/api/internal/*`; docs admit a bot shell can still post into a thread and, with shared Full access, obtain Full-access work.

## 3. Agent runtime

`server/drivers/` has ~121 non-test modules for 20+ engines: Claude Code, Codex, Grok Build, the ACP family and API-model drivers. Each adapts stream-JSON, JSON-RPC or ACP to one `RuntimeEvent` union (`shared/runtime-events.ts`): session, turn, content, item, request, wait and error events.

`server/harness/registry.ts` turns configs into `ProviderInstance`s; a broken driver becomes a `ShadowInstance` ("unavailable") rather than crashing the fleet. `server/harness/bus.ts` fans in, merges deltas at 50 ms, caps the queue at 4,096 events / 32 MB, and tees every event to per-thread NDJSON (`EVENTS_DIR`).

**Models:** per-bot/thread `ModelSelection { instanceId, model, effort?, variant? }`; `config.json` holds `instances`, `defaultModelSelection`, keys. Keys are write-only and hot-reload; the server's own `ANTHROPIC_API_KEY` is ignored (`OMB_ANTHROPIC_API_KEY` is explicit).

**Approvals** are provider-native modes (`shared/approval-mode.ts`): `ask < edits < auto < full`, plus Codex `custom`; `DEFAULT_APPROVAL_MODE = "full"`. Drivers declare supported modes; delegation computes `level = max(own, inherited)` and caps it by engine capability. An optional safety floor blocks `rm -rf /`, `mkfs`, `dd of=/dev/sda`, fork bombs — but not on Windows or against an engine's own no-ask mode.

**MCP:** global `mcpServers` in `config.json` (stdio; `type:"http"` Streamable HTTP or `"sse"`; write-only headers/env). Per-bot allowlist; reserved names (`computer`, `agents`, `composio`, `browser`, `phone`, `ogb`) can't be shadowed. URL servers use OAuth 2.1 + PKCE; tokens live in `~/.openmausbot/mcp-oauth.json`. Big results are held server-side behind a `query_result` JMESPath tool.

**Computers:** cloud (Boat or own "box"), Local VM (`shared`/`per-bot`/`pool`), host via CUA, browser. Best piece: the Cloud **bot box** (`server/bot-box/`): every turn's engine, shell, MCP servers and helpers run in one unprivileged bubblewrap sandbox with mount/PID/net namespaces; only the working folder, bot folder, permission socket, hook token and named MCP/prompt files are bound back. `egress-gate.ts` proxies at `127.0.0.1:3128`, resolves names itself, and connects only to public addresses. `harness-gate.ts` lets the box reach only `/api/internal/*`, answering `403` itself. `broker.ts` replaces provider keys with per-process `omb_t0_…` tokens bound to bot+conversation (24 h max, revoked on exit), pointing base URLs at `127.0.0.1:18080/b/<token>/<provider>`; the broker injects the real key and fixes the upstream. A boot self-check runs a hostile probe and reports `{ box, checks }`; `--mutate` must fail exactly the checks it guards.

## 4. Channels, notifications, routines

Entities: `Bot`, `Task`/thread, `Group` (room), section, `Routine`, `AppTrigger`. Room responders: lead, mentions, everyone, goal-run, or **Auto (Jev)** — a fast decision model scores each unmentioned message against bot name/title/description plus recent room lines; ≥0.6 wins, else the lead answers.

Bot-to-bot work is a job runtime (`server/runtime/`, `DATA_DIR/runtime.db`). One `Assignment`: ids, `origin` (`person|routine|outside`), requester, assignee, `mode` (`work|consult|notify`), `reply` (`resume|poll|none`), status, outcome, level, executions, evidence. Lifecycle: `queued → running → completed|failed|cancelled`, with `waiting → resume → running` for children and `needs_input → running` for the person. Three budgets per root (`requests`, `executions`, `wakes`), three clocks, one wake lane (`inbox`). A cut turn with no outward action reruns once; one that already sent/posted/paid ends `failed(interrupted)` and never reruns. Every delegated turn opens with a harness-written `[From <who> · <what> · <authority>]`; model text imitating it is escaped. Invariants I1–I10 run after every scenario.

**Notifications** are harness-owned; each carries `botId` + exact `threadId`, and tapping must switch both. `notification_log` persists them; desktop suppresses when focused; iOS shows live/replayed only, no closed-app push.

**Proactive routines** are the best product idea. A routine may declare `checks: ["calendar","mail","runs"]` — plain code over one connected-apps session, before any model turn. Nothing new → no turn, no run, just "checked at"; the cursor advances only when the answer is kept; items dedupe by id. `access: "read-and-draft"` refuses every tool request outright and allows only conversation reads, Gmail/Calendar reads and one draft per thread, with no browser/computer/memory/skills. `deliver: "brief"` makes the routine answer `{"quiet": true}` or item ids; an unreadable answer fails the run.

## 5. Memory and persistence

`~/.openmausbot/` (0700):

- `messages.db` (`server/message-db.ts`, WAL, 0600): `messages(thread_id, id, at, role, kind, text, json, PRIMARY KEY(thread_id,id))`, time index, partial indexes for work/cards/failed calls; plus `thread_state`, `chat_followups`, `command_receipts`, `notification_log`, FTS5 `messages_fts`. `kind` drives rendering (`activity`, `digest`, `secret`, `signin`, `connector`).
- `store.ts` (2,307 lines) and `runtime.db`: bots, tasks, groups, settings, souls, skills, assignments, append-only `assignment_events`, `inbox`; atomic writes and one transaction per state change.
- `config.json` (~40 top-level keys; secrets write-only, env wins), `usage/`, `decisions/`, `admin-activity/`, `attachments/` (512 MB cap), `workspaces/<botId>/`, `task-workspaces/<bot>/<thread>`, `memory-journal/<botId>.ndjson`.

**Memory is plain markdown, not a vector DB.** `MEMORY.md` loads every turn: first 200 lines or 24 KB (`server/workspace.ts`: `MEMORY_MAX_LINES = 200`, `MEMORY_MAX_BYTES = 24_000`). Long notes in `memory/<topic>.md` with frontmatter `title`/`description`/`aliases`. Overflow moves whole dated entries to `memory/archive.md` before the write; one entry ≤1,000 chars / 20 lines. Conventions: `· until YYYY-MM-DD`, `~~old fact~~ · superseded …`; credentials are redacted to `«redacted N chars»`.

Recall runs before a turn: the user message (≥8 chars) keyword-searches topic files plus, in a 1:1 chat, the bot's other conversations; ≤4 notes + 4 passages (6,000 chars) go **into the user message, not the system prompt**, because the prompt's changing half is re-sent whole and breaks provider caching. Capture runs after 2 min quiet or 6 turns: a cheap model call reads the turns beside `MEMORY.md`; personal facts need a quoted basis. Nightly tidy archives expired entries, drops exact duplicates, strikes contradictions. Every change is journaled with hashes and prior text for undo; panel edits use `expectedHash` and 409 on conflict.

## 6. Mobile/companion

**No Expo, no React Native.** Clients are native Swift/Android, and **the mobile source is not in this snapshot**: docs reference `ios/Tests/…`, but `git ls-tree HEAD` has no `ios/` or `android/` (verified). In-repo mobile architecture is `companion/` + `relay/`: iPhone → LAN/Tailscale or Cloudflare tunnel → sidecar `:8810` → harness `:8799`.

`companion/src/routes.ts` is a **default-deny allowlist**: a new harness route is unreachable until deliberately added. `proxy.ts` forwards HTTP/SSE and scrubs fields. `devices.ts` owns pairing/token state in `devices.json`; `mdns.ts` advertises Bonjour; `control.ts` is loopback-only and needs a per-launch token, so a page served from `:8811` cannot pair or change access.

Pairing: QR encodes address + one-time code + (for credentials) the desktop's P-256 public key. The phone confirms computer name and transport, stores its per-device bearer in Keychain; manual address / 6-digit code / Bonjour are fallbacks. LAN is cleartext and refused for credential submission; hosted HTTPS or Tailscale is required for HPKE-wrapped cards.

The phone gets purpose-built endpoints, never the admin API: read fleet/rooms/transcripts, send, interrupt, approve/answer, mark read, create a basic bot, screenshot/join a Local VM under a device-scoped lease. General `PATCH`, credentials, pairing, webhooks, routines, connectors and computer lifecycle are refused. Resume uses `<streamId>:<seq>` plus `hello` gap replay. `relay/` is the NAT path (`/v1/host`, `/v1/host/data`, `/v1/phone`); admission is SHA-256 of a per-host secret, and an unadmitted phone and absent host both return `4404`, so pairing cannot probe which computers are online.

## 7. What Hadal should copy, and avoid

**Copy**
1. Canonical event union + per-thread NDJSON + resumable SSE; clients stay dumb and bugs replay from logs.
2. Pairing-first, passwordless trust: short code, high-entropy QR credential, `/.well-known` identity, scoped sessions, revocation.
3. Per-turn capability tokens, so bots never hold the owner's key.
4. Bot box: namespaces + egress policy + harness route gate + credential broker, with a mutation-tested self-check.
5. Provider-native approvals with declared capabilities and `level = max(own, inherited)`, stored on the assignment.
6. The `Assignment` job runtime: one lifecycle, budgets, clocks, wake lane, restart policy, typed refusals, invariants.
7. Markdown memory: load budget, archive-before-write, external journal, hash-checked edits, recall in the user message.
8. Proactive routines: pre-model `checks`, `{"quiet":true}`, read-and-draft, one edited-in-place brief.

**Avoid**
1. The 15,636-line god-router; use domain `axum` routers and typed state.
2. Provider quirk sprawl (121 driver modules); start with 3–4 engines behind a narrow trait.
3. Config sprawl (~40 keys, dozens of `OMB_*` overrides); validated sections, one precedence rule.
4. Accumulate-then-consolidate — the runtime contract replaced "two delegation systems, six wake lanes, a dozen clocks and ten trust wordings". Design the job model first.
5. Default Full access; hosted workspaces correctly default to Ask. Make safety the default.
6. Residuals: service-trust loopback lets a bot shell post into threads; server-user files are readable by bots; the safety floor is a denylist; replay is in memory; mobile source is absent; proactivity dies with the host.
