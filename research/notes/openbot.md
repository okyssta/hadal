# OpenBot (CopilotKit) — architecture brief for Hadal

Repo: `/root/hadal/research/repos/openbot` @ `0aecb2b` (2026-11-07), MIT, version `0.3.3`.
CopilotKit Intelligence (threads, memory, realtime gateway) is separate and not MIT.

## 1. Product shape, workspaces, runtime, tenancy

A self-hostable "workspace for AI coworkers". A Bot is a durable profile (name, title, role, owner,
visibility) plus a runtime identity — a built-in agent or an **AG-UI HTTP endpoint** — with a private
computer (Chromium + shell + `/workspace`), reached through channels. `README.md:5`.

Bun workspaces (`package.json`):

```json
"workspaces": ["app", "server", "worker", "shared", "toolkit", "extension"]
```

Also in-tree: 15 `agent-*` services, `agent-computer`, `desktop/` (Tauri), `mobile/` (Expo), the Helm
chart, and the Recorder extension.

Source mode: `scripts/start.sh` runs compose, then host `server` (3001), `worker`, `app` (3010).
Production: one image on 3001 with `EMBEDDED_POSTGRES=on`, no supervisor and no worker
(`docs/deployment.md:8-20`); routines then need an external cron running `bun scripts/fire-routines.ts`.

Tenancy is **one tenant per deployment**, not multi-tenant SaaS (`examples/fintech/brand.yaml`):

```yaml
tenant:
  id: openbot
  product_name: OpenBot
```

`deployment_packages.tenant_id` is `unique()` (`server/src/db/schema/core.ts:263`). Isolation is
per-person compute (the supervisor gives each person a container) and per-channel membership
(`channel_memberships`), not tenant-scoped rows. Multi-replica safety is a Postgres queue, not a
coordinator: `work_items` claimed with `select … for update skip locked` under DB-clock leases
(`server/src/work/queue.ts`). Threads and memory live in Intelligence, mapped by
`intelligence_channel_mappings`.

## 2. Agent integration

The server *is* a CopilotKit runtime: `createCopilotHonoHandler` with basePath `/api/copilotkit`,
mounted at the root (`server/src/app.ts:1491`). Every Bot resolves to an
`AbstractAgent`; remote ones are `new HttpAgent({ url, agentId, headers?, fetch? })`
(`server/src/copilot.ts:1775`).

Wire format is AG-UI 1.0. Request: `POST` JSON `RunAgentInput`
`{threadId, runId, messages, tools, context, forwardedProps, state?}`. Response: SSE of `BaseEvent`
through `EventEncoder`. `agent-bot/src/index.ts` is the minimal implementation:

```
RUN_STARTED → TEXT_MESSAGE_START → TEXT_MESSAGE_CONTENT* → TEXT_MESSAGE_END
→ (TOOL_CALL_START → TOOL_CALL_ARGS → TOOL_CALL_END)* → RUN_FINISHED | RUN_ERROR
```

**The tool loop runs on the client.** `agent-bot/src/index.ts:20-23`: "When this emits a tool call it
ends the run; the surface executes the tool, appends the result, and starts a new run with the fuller
conversation." `agent-langgraph` does the same with a real graph.

An external agent becomes a coworker via `/bots`, `agents.yaml` (`type: remote-ag-ui`, `endpoint`),
or `POST /api/agents`. Endpoints get the *browser navigation* target check: cloud metadata always
refused, private hosts only when named exactly in `AGENT_ENDPOINT_ALLOWED_HOSTS`, re-checked on
redirect (`server/src/agents/endpoint.ts`). Before an endpoint sees a run the deployment injects the
standing-role system message, a "holdings" message, model/date guidance, the Bot's granted tools
into `input.tools`, and `forwardedProps.openbotRun` — an HMAC assertion naming bot, actor, run,
thread, initiator and handoff depth, 10-minute TTL (`server/src/agents/callback-token.ts`). An
endpoint with its own loop calls tools back at `POST /api/agent-tools/call`
(`x-openbot-agent-token`, body `{name, args, run}`); the two are checked against each other, so a
token cannot spend another Bot's grants.

Channels: one conversation, one coworker, exactly one Intelligence thread; group chats get a thread
per Bot (`group_bot_threads`) plus a shared `group_messages` transcript. Live roster events ride
`/api/channels/events` over Postgres `LISTEN/NOTIFY`, an optimisation and never a source of truth
(`server/src/channels/events.ts`).

Interrupts, the part worth copying (`toolkit/src/headless-tools.ts:255`): a suspended tool emits
CUSTOM `name: "openbot.headless.waiting"`, then the terminal event carries
`outcome: { type: "interrupt", interrupts: [{ id, toolCallId, reason: "human_input", message,
metadata: { openbotWaiting } }] }`. OpenTag (Slack/Teams) inverts the direction: it calls OpenBot as *its* AG-UI agent at
`/api/delivery/webhooks/opentag/agent`, using CUSTOM `on_interrupt` with `__opentag_interrupt_id__`.

## 3. The computer

`agent-computer` is a separate service (4100, `COMPUTER_TOKEN`, only `/health` open, loopback-bound)
owning one Chromium with a persistent profile and one `/workspace` per Bot. `supervisor` (4500)
creates/stops/resets containers and holds the Docker socket.

`server/src/computer/schema.ts` defines `COMPUTER_TOOLS` — `computer_navigate`, `_screenshot`,
`_read`, `_snapshot`, `_click`, `_type`, `_key`, `_scroll`, `_read_file`, `_download_file`,
`_write_file`, `_list_files` — plus `computer_run_command`, `_request_help`, `_request_secret`,
`_request_sign_in`. `COMPUTER_ACTING_TOOLS` is the governed subset.

`computer_snapshot` returns `{snapshotId, url, title, elements: [{ref, role, name, value?, type?}]}`
— an accessibility tree, not pixels. Refs are opaque and valid only for their `snapshotId`: "A page
that re-rendered between the snapshot and the click has moved its controls, and the failure mode
without this check is not an error, it is clicking the wrong button." (`schema.ts:149-153`)

Gateway order is the design (`server/src/computer/gateway.ts:1-30`): resolve the ref from the
**server-held** snapshot → evaluate policy → write the audit row → only then call the computer →
second row if a forwarded action fails. "A gateway that decides on a label supplied by the model is
theatre: 'never click Submit' is evaded by sending `{ref: "e13", name: "Continue"}`."

Policy is CEL (`cel-js`), `{mode: "dry-run" | "enforce", deny: string[], allow: string[]}`: deny
before allow, missing policy permits nothing, a broken rule refuses. Approvals are a softer second
layer (`server/src/approvals/policy.ts`): built-in safety (money, credentials, delete, send, share,
publish always ask) → strictest matching rule (`allow | pre_approved | ask | hand_off`) →
auto-review (a model call that fails closed) → the "ask before changes" toggle. Requests are durable
(`approval_requests`), resumed by a server sweep. While a person holds the wheel
(`computer.control_taken`) Bot actions are **refused, not queued**; secrets are typed into the page
by the computer itself; the trail records only their length.

Audit: append-only `audit_events(actor_user_id, initiator_kind, initiator_id, event_type,
target_type, target_id, payload jsonb, created_at)` with filters as indexes.
`initiator_kind ∈ person|deployment|routine|responsibility|memory|handoff` makes "what ran on
someone's authority while they were away" a query `actor_id` alone cannot answer. Payloads are
redacted by key deny-list (`server/src/audit.ts:15-40`). "Teach a Bot" recording is separate: a
Chrome extension with its own bearer streams a demonstrated trajectory into the person's Learning
space (`server/src/recorder/`), never into the audit trail.

## 4. Model and provider configuration

`shared/model-providers.json` is the one spec read by both `shared/model-providers.ts` and
`shared/model_providers.py`: per provider `{label, key_variable, base_url_variable, default_model}`
plus per-Bot defaults. `PROVIDER_IDS = ["openai", "anthropic", "google"]`. Keys never appear in the
file; `BOT_PROVIDER`/`BOT_MODEL` beat it, and a mismatched row stops startup.

`OPENAI_BASE_URL` / `ANTHROPIC_BASE_URL` / `GOOGLE_GENERATIVE_AI_BASE_URL` point at any compatible
gateway. The model list is read from the provider's `/v1/models`, refreshed every six hours, never
per message; a rejected model triggers an early refresh (`server/src/model-catalogue.ts:1-25`).

Credentials: `credentials(id, kind, provider, encrypted_value, key_id, metadata, revoked_at)` with a
partial unique index over live rows. Envelope is AES-GCM `{version: 1, iv, ciphertext}` under
`KEY_ENCRYPTION_KEY` (base64 32 bytes, 12-byte IV, `server/src/credentials.ts:167`). Write-only
through `/admin/credentials`, never returned by an API, redacted from audit. Desktop Google/xAI
sign-in lives in a 0600 file, proxied by `/api/model-provider/v1/chat/completions` behind a local
bearer.

## 5. Frontend, component protocol, auth

React 19 + Vite + TanStack Router/Query + Tailwind 4 + shadcn/Base UI + CopilotKit `react-core` 1.85
(v2 hooks); ~96 route files under `app/src/routes/`. Runtime URL: `runtimeUrl="/api/copilotkit"`
(`app/src/lib/copilot/provider.tsx:45`).

"Components instead of prose" is **frontend tools**, two sources under one governance path:
1. compiled: `app/src/components/gallery/*.tsx` exporting `GALLERY` — 15 components, chiefly
  `showTable`, `showBarChart|Pie|Line|Area`, `showRecord`, `showMetrics`, `askApproval`, `askChoice`;
2. sandboxed: HTML/CSS/JS authored in `/admin/playground`, draft → publish, drawn in an isolated
  frame. Publishing writes a `components` row, so grants are identical.

Every call is re-checked server-side before it draws: `POST /api/components/:name/decision`, then
`POST /api/components/:name/call`. `server/src/components/functions.ts:6-14`: "A component fetches
its own data because a component drawn from the model's arguments alone means every number on screen
is a number a model produced. For a chart of revenue that is a hallucination with axes." Data
functions (`botActivity`, `recentRefusals`) need a separate per-component grant and clamp arguments
server-side.

The browser declares what it can draw as `forwardedProps.copilotkit.ui` (~100 KB); the runtime turns
that into a `render_ui` tool (A2UI 1.0) plus a guide, and OpenBot strips the envelope before dialling
a remote agent (`server/src/copilot.ts:1839`). The prompt says (`shared/bot-prompt.ts:247`): "When an
answer has structure, answer with a component from your tools rather than in prose… Draw a component
once, when you have the result it shows."

Auth: Better Auth on the same Postgres. Google/Microsoft/Okta from env; SAML/OIDC registered at
runtime and routed by email domain. The SSO plugin stores provider secrets as plaintext JSON, so
OpenBot wraps the storage adapter to encrypt them, and reads/removes providers through its own admin
routes. `requireUser`/`requireAdmin` Hono guards. Single-user mode needs `OPENBOT_SINGLE_USER=true`
**and** a non-publicly-routable address, or startup refuses.

## 6. What Hadal should implement, and what to leave

Implement:
1. **AG-UI 1.0 over HTTP+SSE in both roles** — consume `RunAgentInput`/emit `BaseEvent`, and serve it
  so an OpenTag-style front can call Hadal.
2. **Client-side tool loop** — end the run on tool calls, accept `TOOL_CALL_RESULT` next run.
3. **Signed run assertion** in `forwardedProps` plus a callback endpoint with two credentials (agent
  identity ≠ run identity); it keeps the audit trail unforgeable.
4. **The interrupt shape** (`RUN_FINISHED.outcome.interrupts` plus a CUSTOM waiting event), so any
  AG-UI client can render a pending decision.
5. **Component registry as tools**, with a server-side `decision` check and per-component data grants.
6. **MCP + one grant table + skills-as-instructions**: a skill declares tool refs, the per-run offer
  is `granted ∩ declared`; narrowing must fail *open* while grants fail *closed*.
7. **Tenant package YAML** (brand/agents/channels/model/knowledge/skills) validated at startup.
8. **Durable work queue** — `FOR UPDATE SKIP LOCKED`, DB-clock leases, idempotency key carrying the
  scheduled instant, so "fire again" is an insert conflict rather than a duplicate run.

Do not copy:
- **The hosted thread/memory dependency.** Intelligence owns conversations, memory and the realtime
  gateway — a licensing and availability seam. Put both behind a store trait.
- **The 3,134-line `server/src/copilot.ts`**: a middleware pile (role, holdings, tool limit, tool
  search, skills, memory, approvals, telemetry) whose ordering lives only in comments.
- **The browser as owner of the component catalog** — the 100 KB envelope, the strip-before-dial
  wrapper and hook-order registration all follow from the catalog living in React.
- **`remote_mastra`** as a second transport, and mixed AG-UI versions (server `1.0.2`,
  `agent-langgraph` `0.0.57`; *unverified* whether the event shapes differ).
- **Shared-computer mode as isolation.** `docs/deployment.md:58`: shared files and shared session
  between Bots is "not fine as a boundary between tenants".
- **Governance columns that decide nothing** — `channels.allowed_groups` and `users.groups` are read
  by no access path (`docs/architecture.md:180-184`).

Unverified: the AG-UI version skew; Intelligence internals, outside this repo.