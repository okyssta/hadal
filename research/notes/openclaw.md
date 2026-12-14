# OpenClaw → Hadal: Technical Architecture Brief

Repo: `/root/hadal/research/repos/openclaw`, version `2026.11.1`. Shallow clone, ~1.1 GB. All facts below read from source unless marked **[unverified]**.

## 1. Monorepo, gateway, session/agent runtime

pnpm workspace (`pnpm-workspace.yaml`): root `.`, `ui`, `packages/*`, `extensions/*`, `examples/*`. **25 packages**, **185 plugin dirs** under `extensions/`, 6 apps.

- `src/` — core (TypeScript ESM): `channels/`, `gateway/`, `plugins/`, `sessions/`, `state/`, `memory/`, `media/`, `routing/`, `auto-reply/`, `node-host/`, `pairing/`, `secrets/`, `acp/`.
- `packages/` — contract packages with hard boundaries: `gateway-protocol`, `gateway-client`, `plugin-sdk`, `plugin-package-contract`, `agent-core`, `llm-core`, `media-core`, `model-catalog-core`, `session-url-contract`, `retry`, `net-policy`.
- `extensions/*` — every channel, provider, memory engine and tool ships as a plugin (`telegram`, `discord`, `slack`, `whatsapp`, `openai`, `memory-core`).
- `ui/` — Control UI, **SolidJS** (not React), Vite.
- `apps/` — `macos` (SwiftPM), `ios`, `android`, `linux` (Tauri), `shared/OpenClawKit`.
- `crates/` — already Rust: `openclaw-gateway-client`, `openclaw-node-host`, `openclaw-iroh-node` (napi-rs). Direct precedent for Hadal's client/node crates.

**Control plane.** One long-lived Gateway owns every messaging surface and binds `127.0.0.1:18789`, JSON over WebSocket (`docs/concepts/architecture.md`):

```
{type:"req", id, method, params} → {type:"res", id, ok, payload|error}
{type:"event", event, payload, seq?, stateVersion?}
```

First frame must be `connect`; the server sends `connect.challenge` (nonce + ts) first. `hello-ok` carries `protocol`, `server`, `features.methods/events`, `snapshot`, `auth{role,scopes,deviceToken}`, `policy{maxPayload:26214400, tickIntervalMs:15000, attachments}`. Protocol **v4**, N-1 node window (`docs/gateway/protocol/*`).

The RPC surface is one append-only policy table, `src/gateway/methods/core-descriptors.ts` — **547 rows** of `[name, handlerFamily, scope, since, flags]`:

```ts
["channels.status", "channels", "operator.read", "<=2026.7"],
["config.apply", "config", "operator.admin", "<=2026.7", CONTROL_PLANE_WRITE],
```

`core-method-policy.ts` fails startup if any registered handler lacks a descriptor. Scopes are a closed set of 11 (`src/gateway/operator-scopes.ts`): `operator.{admin,read,write,cron,sessions.read,sessions.write,approvals,questions,pairing,talk,talk.secrets}`.

**Sessions.** Inbound messages route to `agent:<agentId>:<channel>:<peerKind>:<peerId>[:thread:<id>]` (`src/routing/resolve-route.ts`, `buildAgentSessionKey`). DMs share a session per sender; groups/rooms isolate; cron gets a fresh session per run. Route precedence is an ordered enum ending `binding.peer.wildcard → binding.guild+roles → binding.guild → binding.team → binding.account → binding.channel → default`.

**Agent loop** (`docs/concepts/agent-loop.md`, `packages/agent-core/src/agent-loop.ts`): the `agent` RPC persists session metadata and returns `{runId, acceptedAt}` immediately; `runEmbeddedAgent` reserves the per-session turn, resolves model+auth, and streams `assistant|tool|lifecycle`; `agent.wait` resolves the outcome. Turns serialize by *physical session identity* before global capacity admission, with a durable `activeWriterRunId` claim fenced into every transcript commit. Queue modes `steer|followup|collect|interrupt`.

## 2. Channel adapters

34 catalogued channels (`docs/channels/index.md`): A2A, Buzz, ClickClack, Discord, Feishu, Google Chat, iMessage, IRC, LINE, Matrix, Mattermost, MS Teams, Nextcloud Talk, Nostr, QQ, Raft, Reef, Signal, Slack, SMS, Synology Chat, Telegram, Tlon, Twitch, WebChat, WeChat, WeCom, WhatsApp, X, Yuanbao, Zalo, Zalo ClawBot, Zalo Personal, plus Voice Call. Implementations live in `extensions/<id>/`; core owns only the shared `message` tool and dispatch.

**Adapter interface** — `src/channels/plugins/types.plugin.ts`. Everything is an optional sub-adapter:

```ts
export type ChannelPlugin<ResolvedAccount = any, Probe = unknown, Audit = unknown> =
  Omit<ChannelSetupPlugin, "config"> & {
    config: ChannelConfigAdapter<ResolvedAccount>;   // required
    pairing?; security?; groups?; mentions?; outbound?; status?;
    gateway?; auth?; lifecycle?; secrets?; allowlist?; doctor?;
    threading?; streaming?; messaging?; directory?; resolver?;
    actions?; heartbeat?; agentTools?; agentPrompt?;
  };
```

Required at registration (`src/plugins/registry-registrars-network.ts`): non-empty `capabilities.chatTypes`, plus `config.listAccountIds` and `config.resolveAccount`. Everything else degrades: "`createChatChannelPlugin` defaults omitted capabilities to direct messages."

**Adding a channel** = a package with `package.json#openclaw.{extensions,setupEntry,channel}` + `openclaw.plugin.json` carrying `channels:["acme-chat"]` and a `channelConfigs` schema, then `register(api){ api.registerChannel({plugin}) }`. Bundled plugins use `defineBundledChannelEntry` (`extensions/telegram/index.ts`), a lazy proxy of `{plugin, secrets, runtime, accountInspect}` specifiers — nothing loads until the channel activates.

**Normalization.** Plugins never hand core platform objects. They produce a `MsgContext` (`src/auto-reply/templating.ts`): `Body`/`BodyForAgent`/`CommandBody`/`BodyForCommands`, `From`/`To`, `AccountId`, `MessageSid`, `ReplyToId`, `RootMessageId`, `InboundEventKind: "user_request" | "room_event"` (`src/channels/inbound-event/kind.ts`). Access control is a separate resolver: `runtime.channel.inbound.ingress.resolve({channelId, accountId, identity, subject, conversation, event, policy, allowFrom, route,…})` derives allowlists, pairing entries, route/command gates and mention activation, returning a result core accepts exactly once (`docs/plugins/sdk-channel-ingress.md`). Plugins are told never to precompute effective allowlists.

**Media.** `ChannelInboundMediaInput` = `{path|url, contentType, fileName, kind, durationMs, width, height, transcribed, messageId}` (`src/channels/inbound-event/media.ts`). Core normalizes to `InboundMediaFacts`, probes ≤8 files at concurrency 2 within 3 s. MIME lives in `packages/media-core/src/mime.ts` (1 MiB sniff prefix). Text-only surfaces get `formatMediaPlaceholderText()`. Outbound is structured: `MessageReceipt{primaryPlatformMessageId, platformMessageIds[], parts[], editToken?, deleteToken?}` — multi-part sends stay one logical operation.

## 3. Plugin system

**Manifest** `openclaw.plugin.json`, required in the plugin root, read *without executing code*, 256 KiB cap (`src/plugins/manifest.ts`).

```json
{ "id": "voice-call",
  "configSchema": {"type":"object","additionalProperties":false,"properties":{}} }
```

Rich manifests add `channels`, `providers`, `contracts` (static ownership: `{tools:["memory_search"]}`), `activation{onStartup}`, `cliCommands`, `channelConfigs`, `setup`, `providerAuthChoices`, `modelCatalog`, `mcpServers`, `skills`, `themes`, `uiHints`, `categories`, `legacyPluginIds` (`PluginManifest`, `src/plugins/manifest-types.ts`). The manifest must answer *everything cold* — validation, UI schema, ownership, activation planning — so the runtime stays optional.

**Load pipeline** (`docs/plugins/architecture.md`): discovery → enablement → runtime registration into a central registry → surface consumption. One `PluginCache` → immutable `PluginMetadataSnapshot` → `PluginLookUpTable` with the startup plan. Reload builds a generation, drains the old (60 s in-flight budget), publishes, and retains unchanged instances without re-registering.

**Hooks.** Typed `api.on(name, handler, {priority, matcher, timeoutMs, registrationId})`. Five families (`docs/plugins/hooks/reference.md`): prompt/loop (`before_model_resolve`, `agent_turn_prepare`, `before_prompt_build`, `before_agent_run` gate, `before_agent_reply` claim, `before_agent_finalize`, `agent_end`); tools (`before_tool_call` rewrite/block/approve, `after_tool_call`, `tool_result_persist`); messages (`before_channel_ingress`, `inbound_claim`, `message_sending`, `reply_payload_sending`, `message_sent`, `before_dispatch`, `reply_dispatch`); session (`session_start/end`, `before/after_compaction`); gateway (`gateway_start/stop`, `cron_changed`, `before_install`). Each hook declares a timeout and a failure policy (block vs log-and-skip) — that table is the contract.

**Extension points:** `api.register{Channel, Provider, CliBackend, Tool, GatewayMethod, HttpRoute, Service, NodeHostCommand, SessionCatalog, MigrationProvider, StorageProvider}`, plus inference/media registrars (`EmbeddingProvider`, `SpeechProvider`, `RealtimeVoiceProvider`, `ImageGenerationProvider`, …). CLI commands register lazily via `registerCli(..., {descriptors})`.

**Sandboxing/permissions.** Native plugins run **in-process and are not sandboxed** — "a malicious native plugin is equivalent to arbitrary code execution inside the OpenClaw process." Containment is policy: `plugins.{enabled,allow,deny,load.paths,slots{memory,contextEngine}}` (`src/config/zod-schema.root-shape.ts`); `plugins.entries.<id>.hooks.allowConversationAccess:true` gates conversation-reading hooks for non-bundled plugins; `allowPromptModification:false` blocks prompt rewriting; capability consent at install (`--accept-capabilities`); `plugin.approval.*` for per-call approval. `plugins.allow` permits *ids*, not provenance.

**Bundle compatibility:** also ingests Agent Plugins (`plugin.json`), Codex (`.codex-plugin/`), Claude (`.claude-plugin/`) and Cursor layouts as metadata packs — skills only, no code execution.

## 4. Providers, auth, failover

Config is JSON5 at `~/.openclaw/openclaw.json` (`OPENCLAW_CONFIG_PATH` overrides). Root siblings hold infrastructure/cross-agent defaults; `agents.defaults` holds agent-loop behavior; `agents.entries.*` overrides either.

```ts
models: { providers: { <id>: { baseUrl, apiKey?: SecretInput, headers?, models: [...] } } }
agents.defaults.model: { primary: "anthropic/claude-...", fallbacks: [...] }
```

Refs are `provider/model`; aliases live in `agents.defaults.models`. Provider plugins declare `auth: ProviderAuthMethod[]`, `catalog`, `staticCatalog`, `envVars` and `agentRuntime` separately — provider ≠ model ≠ runtime (`docs/concepts/agent-runtimes.md`).

**Auth/OAuth** (`docs/concepts/oauth.md`): PKCE via `openclaw models auth login --provider <id>`. Credentials live per agent in SQLite, not JSON: shared `~/.openclaw/state/openclaw.sqlite`, agent-local `~/.openclaw/agents/<agentId>/agent/openclaw-agent.sqlite`, tables `auth_profile_store` / `auth_profile_state`. The store is deliberately a **token sink** — one owner of the refresh token, because providers rotate refresh tokens and invalidate the prior one when two clients race. Profiles are `provider:name`.

**Failover** (`docs/concepts/model-failover.md`): (1) bounded same-model recovery for rate limits/transient 5xx, transcript preserved; (2) auth-profile rotation inside the provider (cooldowns, last-good, usage rows); (3) `agents.defaults.model.fallbacks` in order. Unknown/retired model ⇒ skip credential rotation, go straight to fallback. TPM exhaustion gets a process-local admission gate per (endpoint, account, model), interactive turns first, 100–250 ms jitter, expiring 1 min after the last retry floor. Local worker saturation and transcript-write conflicts explicitly do *not* trigger fallback.

## 5. Companion apps and nodes

A **node** is a peripheral, not a gateway: same WS server, `role:"node"`, declaring `caps`, `commands`, `permissions`. It never receives channel traffic.

- `apps/macos` (SwiftPM menu-bar app; runs the node-host runtime in-process; adds `canvas.*` panel, camera, screen, computer-use), `apps/ios` (Xcode; iOS/watchOS, camera/location/talk/HealthKit), `apps/android` (Gradle; camera/screen/SMS), `apps/linux` (Tauri).
- **Windows Hub** — separate repo (`openclaw/openclaw-windows-node`), WinUI, shipped independently with an app-owned WSL gateway (`docs/platforms/windows.md`). Not in this tree.
- Commands: `camera.snap|clip`, `screen.snapshot|record`, `computer.act`, `location.get`, `device.*`, `notifications.*`, `system.run|run.prepare|which|execApprovals.*`, `talk.*`, `voicewake.*`, `canvas.*`.
- Canvas hosts widget documents at `/__openclaw__/canvas/`; voice uses `talk.session.*` / `talk.client.*` over WebRTC under `operator.talk`.

**Pairing is two-layer, both on the device record in SQLite** (`docs/gateway/pairing.md`): device pairing gates `connect` (5-minute pending expiry, refreshed on retry; approval issues a durable device token), and node capability approval (`node.pair.*`) gates the declared command surface (pending requests do not expire, survive restarts, never grant access by themselves).

Proof of possession signs `connect.challenge.nonce`. Canonical payload (`packages/gateway-client/src/device-auth.ts`), compared byte-for-byte:

```
v3|<deviceId>|<clientId>|<clientMode>|<role>|<scopes csv>|<signedAtMs>|<token>|<nonce>|<platform>|<deviceFamily>
```

v3 binds lowercased `platform` and `deviceFamily`, so a paired record cannot be replayed from different hardware metadata. Loopback may auto-approve; LAN/tailnet always need explicit approval; gateway `auth.token|password|trusted-proxy|tailscale|none` applies to every connection. One-paste enrollment is `oc-pair://<setup-code>`: endpoint + 10-minute single-use bootstrap token + optional TLS pin.

## 6. Persistence, memory, credentials

Two SQLite databases by default, or PostgreSQL 16–18 for five store families (`state`, `agent`, `workboard`, `logbook`, `team-reports`) — `docs/gateway/postgresql.md`. `package.json` declares `state: 39`, `agent: 41`.

Key tables (generated DDL, `src/state/postgres-schema.generated/runtime.ts`): `session_nodes` (session-key index), `session_windows` (`reason ∈ initial|reset|rollover|fork|rewind|switch|recovery|compaction`), `transcript_events` (zstd JSON, navigation index, 4 MiB/event cap), `session_transcript_active_events` (context-eligible projection), `conversations` (unique on channel+account+kind+peer+parent+thread), `channel_ingress_events` (durable queue with claim_token/attempts), `delivery_queue_entries`, `session_pending_inputs` (per-session idempotency key), `channel_pairing_requests`, `device_pairing_pending|paired`, `audit_events`, `memory_index_*`.

The split that matters: **session key → `session_nodes`; window → `session_windows`; immutable events → `transcript_events` plus a mutable active projection.** Compaction/reset forks a window instead of rewriting history. Retrofitting this later is brutal.

**Memory** (`docs/concepts/memory-architecture.md`) is a plugin (`extensions/memory-core`) over plain files + one SQLite index. Tiers: Instructions (`AGENTS.md`, human-only) → Curated core (`MEMORY.md`, `USER.md`, consolidation-only writes) → Episodic (`memory/YYYY-MM-DD.md`, transcripts) → Prospective (standing intents, cron) → Review (`DREAMS.md`). Rows carry provenance: `origin ∈ owner|agent|untrusted|system`, session kind, observed timestamp, supersession key. Episodic→curated promotion is gated structurally, not by content scanning. Recall is two-lane: lane 1 deterministic, zero model calls; lane 2 escalates. Every reply-path memory step has a timeout or fallback.

**Credentials** are SecretRefs (`{source:"env"|"file"|"exec"|"store", provider, id}`), resolved at egress into sentinels so the agent never holds the value; `openclaw secrets audit --check` hunts plaintext residue. Storage locations (`docs/concepts/storage-locations.md`) use `OCSTOR1` (scrypt master key, AES-256-GCM per object), an `openclaw-storage.json` root marker, and an `owner.json` device claim stopping two hosts sharing a backup namespace.

## 7. What to copy, what to avoid

**Copy**
- One append-only method table with a mandatory descriptor per handler; scope, `since`, throttling and availability in that row.
- Manifest-first metadata so validation, schema and UI never execute plugin code.
- Lazy bundled channel entries — 185 plugins at near-zero idle cost.
- Adapter-as-bag-of-optional-traits, 3 required fields; core owns the `message` tool, session-key grammar and dispatch.
- Access control as a separate resolver (`ingress.resolve`) rather than per-channel allowlist code.
- Session / window / immutable-event split with a writer-claim fence on every commit.
- v3 signed-payload string comparison for device auth: trivial in Rust, hard to get wrong, binds metadata.
- Two-layer pairing (device admission ≠ capability grant) with different expiry semantics.
- Structured `MessageReceipt` with per-part IDs and edit/delete tokens.

**Avoid**
- **In-process, unsandboxed plugins.** Arbitrary code execution is the price of native capability depth here. Keep native plugins first-party, run third-party ones out-of-process (WASM or sidecar), or make the trust boundary explicit in install UX.
- Allowlisting by *id* without provenance (`plugins.allow` does not verify source). Ship a digest/registry-identity check.
- Config sprawl: ~30 top-level sections plus a `ConfigAuthoringOverrides` escape hatch; zod schema, TS types and docs are three drifting sources of truth.
- Documentation-as-architecture: `docs/plugins/architecture.md` is 1,116 lines of cache/preparation/worker detail — load-bearing, but a sign the implementation outgrew the concept.
- Runtime revival of retired credential files; the `auth-profiles.json` migration ladder is a permanent tax.
- Per-platform node command allowlists with platform-specific permission strings. Define the command ABI once.

**Unverified / not inspected**: exact `hello-ok.snapshot` contents; the `PluginRuntime` surface; macOS/iOS/Android source beyond layout; whether all 185 `extensions/` dirs ship (several are fixtures, e.g. `qa-channel`, `test-support`); PostgreSQL concurrency (docs assert single-writer only).
