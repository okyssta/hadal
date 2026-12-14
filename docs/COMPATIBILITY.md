# Plugin and Agent Compatibility

Hadal does not reimplement other agents. It speaks their extension contracts. This file states exactly what works today, what is partial, and what is planned.

## Matrix

| Surface | Today | Notes |
|---|---|---|
| **MCP tools (stdio)** | **Implemented, tested** | `initialize`, `tools/list`, `tools/call`; namespaced `mcp__server__tool`; one broken server is skipped |
| MCP Streamable HTTP | **Implemented, tested locally** | POST JSON-RPC, `Mcp-Session-Id`, JSON or SSE responses, static bearer/header token, optional OAuth refresh after a 401, resources and prompts. No OAuth discovery, PKCE, device login or SSRF filter. |
| **`SKILL.md` procedures** | **Implemented, tested** | Frontmatter `name`, `description`; body loaded on demand by `skill_view`; layout matches Hermes/Claude |
| Hermes skills | **Works** | Drop a skill directory into `~/.hadal/skills/<name>/SKILL.md` |
| OpenClaw skills / metadata packs | **Works** for skills | OpenClaw also ingests `.claude-plugin`/skills; Hadal reads the same `SKILL.md` shape |
| **Hermes plugins** (`plugin.yaml` + `register(ctx)`) | **Tools + lifecycle hooks** | Python sidecar exposes `hermes__<plugin>__<tool>` and runs `pre_tool_call`/`post_tool_call`/`transform_tool_result` for every tool, plus `on_session_start` on session creation and `on_session_end` before session deletion. Other hooks are reported, not activated. A real bundled `disk-cleanup` plugin loads with three hooks. |
| **OpenClaw plugins** (`openclaw.plugin.json` + `register(api)`) | **Basic tools + before/after hooks** | Node child loads the manifest, basic `registerTool`, and `before_tool_call`/`after_tool_call`; deep SDK imports, channels and providers are reported as unsupported |
| **AG-UI agents** (OpenBot) | **Implemented in both roles** | Hadal exposes `POST /api/agui` with signed assertions and consumes remote AG-UI agents as a tool. The server is a text/tool bridge, not full OpenBot compatibility: no client-supplied tools, state, interrupts or resume. It auto-approves its own tools, so it is trusted-operator only; remote client tools are outside Hadal's audit. |
| OpenMausBot | No plugin API | Patterns adopted: pairing-first trust, resumable events, bot-box isolation |
| **Providers** | **OpenAI-compatible + Anthropic + Gemini + Responses** | 51 presets, including ChatGPT/Codex and Claude OAuth subscription presets; any compatible endpoint by config; generic OAuth refresh after a 401. No Bedrock/Vertex or device login. |

## MCP: the universal bridge (shipped)

Any MCP server becomes a native tool:

```toml
[mcp.filesystem]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "/srv/data"]
timeout_secs = 60

[mcp.github]
command = "docker"
args = ["run", "-i", "--rm", "-e", "GITHUB_PERSONAL_ACCESS_TOKEN", "ghcr.io/github/github-mcp-server"]
env = { GITHUB_PERSONAL_ACCESS_TOKEN = "${GITHUB_TOKEN}" }
```

The model sees `mcp__filesystem__read_file`, `mcp__github__search_repositories`, and so on. Names are sanitized; collisions across servers are impossible because of the namespace.

Protocol details: newline-delimited JSON-RPC 2.0 over stdin/stdout, MCP protocol version `2024-11-05`, client name `hadal`. Server-initiated requests (sampling/roots) are answered `-32601 not supported`. A closed server fails pending calls immediately instead of hanging the turn.

Security: MCP servers are separate processes; they get only the env you declare plus the inherited environment (env allowlisting lands in M3). They are not sandboxed by Hadal yet; treat an MCP server as code you chose to run.

## Skills (shipped)

```markdown
---
name: deploy-vps
description: Deploy a Rust service behind Caddy with systemd.
---

# Deploy

1. Build a release binary.
...
```

`~/.hadal/skills/<name>/SKILL.md`. The session's system prompt gets a compact index (name + description); the model calls `skill_view` to load the body. Skills are instructions, not executable code, so they are safe by construction.

## Hermes plugin sidecar (shipped: tools)

Hermes plugins are Python packages with a `plugin.yaml` and a `register(ctx)` entry point. Hadal loads each plugin directory in its own Python child and exposes the tools it registers natively.

Install a plugin by copying or symlinking it into `~/.hadal/plugins/hermes/` (one directory per plugin), or point `HADAL_HERMES_PLUGINS` at a directory:

```bash
mkdir -p ~/.hadal/plugins/hermes
ln -s /path/to/my-plugin ~/.hadal/plugins/hermes/my-plugin
hadal serve
```

The model then sees `hermes__my_plugin__my_tool`. `/api/tools` reports the source as `hermes`; the web Tools panel groups it separately from core and MCP tools. A broken plugin is logged and skipped; it cannot keep the gateway offline.

What the host does today:

1. Reads `plugin.yaml` for name/version/description without importing for validation.
2. Spawns `python3` in a child process and calls `register(ctx)`.
3. Captures `register_tool(...)` with `name`, `toolset`, `schema`, `handler`, `description`, `check_fn`; tools whose `check_fn` returns false are omitted.
4. Answers tool calls over newline JSON; async handlers are awaited, exceptions become tool errors.
5. Runs `pre_tool_call` before every tool call — core, MCP or plugin — and `post_tool_call` after it. `pre_tool_call` may block or rewrite; a hook error blocks the call (fail closed). `transform_tool_result` may replace the model-facing result text. `on_session_start` runs after a session row is created; `on_session_end` runs before the row is deleted. Lifecycle hooks are best-effort and cannot veto creation/deletion. They do not run on process shutdown or idle expiry.

| Hermes `ctx` method | Today |
|---|---|
| `register_tool(...)` | **Works** — namespaced native tool |
| `register_hook("pre_tool_call", fn)` | **Works** — block, modify, or allow; failures block |
| `register_hook("post_tool_call", fn)` | **Works** — observes result; failures logged |
| `register_hook("transform_tool_result", fn)` | **Works** — a returned string replaces the model-facing result |
| `register_hook("on_session_start"/"on_session_end", fn)` | **Works on create/delete** — receives `session_id`; not called on process shutdown or idle expiry |
| other `register_hook(...)` | Discovered and logged; not activated |
| `register_cli_command(...)` | Ignored; Hadal owns its CLI |
| `register_memory_provider(...)` | Ignored; M4 |
| `register_platform(...)` | Ignored; channels M4 |
| `llm(...)`, `spawn_task(...)` | Not exposed |

Security: the plugin is native Python and runs with the gateway user's permissions. This is **not** a sandbox. Only install plugins you trust; the sandboxed host is M4 work. The tool host is a separate process, so a crash kills only that plugin, and tool output is capped by the agent's normal tool result handling.

Evidence: `crates/hadal-core/tests/hermes.rs` loads a fixture plugin, calls `echo` and `add`, blocks/rewrites calls through `pre_tool_call`, appends ` [transformed]` through `transform_tool_result`, and records `on_session_start`/`on_session_end` in a fixture log; a gateway test creates and deletes a session and asserts both lifecycle hooks fire exactly once. A live browser session asked the mock model to call `hermes__hermes_echo__echo` and got `echo: sidecar works`. A separate live turn attempted `write_file blocked.txt`; the plugin's `pre_tool_call` blocked it before approval, the tool card showed `ERROR`, and the file was not created. The real bundled `google_meet` plugin loads and reports its five tools as unavailable because its Playwright dependency is absent. The real bundled `disk-cleanup` 2.0.0 plugin also loads with three hooks (`pre_tool_call`, `post_tool_call`, `on_session_end`), zero tools; its cleanup hook now runs when a session is deleted, not at the end of every turn. Both are the same `check_fn`/hook behavior Hermes uses, not a silent success.

```json
{"type":"ready","plugin":"my_plugin","tools":[{"name":"echo","description":"...","parameters":{...}}],"hooks":["on_session_end"]}
{"id":1,"tool":"echo","arguments":{"text":"hi"}}
{"id":1,"ok":true,"output":"echo: hi"}
```

Handshake has a 15 s timeout; each call has 60 s. A hung or crashed plugin fails its pending call immediately instead of blocking the turn. The host script is written once to `<hadal-home>/runtime/hermes_plugin_host.py` (0600) so it is not exposed in the process list.

## OpenClaw plugin sidecar (shipped: basic tools)

An OpenClaw plugin is a directory with `openclaw.plugin.json` and `index.ts`/`index.js`. Hadal runs it in a Node child and captures the basic `registerTool` contract.

```bash
mkdir -p ~/.hadal/plugins/openclaw
ln -s /path/to/my-plugin ~/.hadal/plugins/openclaw/my-plugin
hadal serve
```

Tools appear as `openclaw__my_plugin__my_tool`; `/api/tools` reports the source as `openclaw`. The host:

1. Reads `openclaw.plugin.json` cold for id/name/version/description/contracts.
2. Registers a small `openclaw/plugin-sdk/plugin-entry` shim (`definePluginEntry`, `emptyPluginConfigSchema`) and resolves a source plugin's `./x.js` imports to `./x.ts`.
3. Calls `register(api)` and captures `api.registerTool` (direct tool, factory, or `contextVersion: 2` descriptor), `registerHook` names, and warnings.
4. Calls `tool.execute(toolCallId, args)` and normalizes text/content-array results.
5. Reports unsupported `registerChannel`, `registerProvider`, `registerService`, gateway methods, HTTP routes and deep SDK imports as warnings instead of pretending they work.
6. Runs `before_tool_call` for every tool: `block`, `blockReason` and `params` rewrites are honored; a hook error or `requireApproval` is treated as a block because the hook chain has no approval broker yet. `after_tool_call` observes the result.

Handshake has a 20 s timeout; calls have 60 s. The host script is written to `<hadal-home>/runtime/openclaw_plugin_host.mjs` (0600).

Limits, stated plainly: deep `openclaw/plugin-sdk/*` runtime imports, TypeBox (unless the plugin's own dependencies resolve), channels, providers, gateway RPC, node commands and UI surfaces are not available. A plugin that only needs the basic tool registration contract loads; a complex one reports why it did not.

Evidence: `crates/hadal-core/tests/openclaw.rs` loads a fixture using `definePluginEntry`, calls `echo` and `add`, and blocks/rewrites through `before_tool_call`; a live browser session asked the mock model to call `openclaw__oc_echo__echo`, and the answer was `oc: openclaw works`.

## AG-UI (shipped)

Hadal implements AG-UI 1.0 in both directions:

- **Server**: `POST /api/agui` accepts `RunAgentInput` (`threadId`, `runId`, `messages`, `context`, `forwardedProps`), streams `RUN_STARTED`, `TEXT_MESSAGE_*`, `TOOL_CALL_*`, `RUN_FINISHED`/`RUN_ERROR`. It is a text/tool bridge: Hadal uses its own tool registry and executes tools server-side. Client-supplied tools, `state`, `context`, `forwardedProps`, `MESSAGES_SNAPSHOT`, interrupts and resume are ignored.
- **Client**: a remote AG-UI endpoint is a Hadal tool (`agui_agent`). The request carries a signed run assertion (HMAC, 10-minute TTL) naming bot, actor, run, thread and initiator.

Security limits: the AG-UI server **auto-approves tools** for the remote operator; expose it only to trusted clients. The client role calls remote tools outside Hadal's approval and audit ledger. `/.well-known/hadal` advertises the capability, not a compatibility guarantee. Tested with local contract servers and curl, not with a live OpenBot/CopilotKit workspace.

## Provider compatibility

Wire formats implemented: OpenAI Chat Completions, Anthropic Messages, Google Gemini `streamGenerateContent`, and OpenAI Responses.

Presets: 51 entries, including OpenAI, Anthropic, Google, OpenRouter, Groq, DeepSeek, xAI, Mistral, Together, Fireworks, Perplexity, Cerebras, SambaNova, Nebius, Hyperbolic, GitHub Models, Ollama, LM Studio, vLLM, ChatGPT/Codex and Claude subscription routes. Additional OpenAI-compatible providers are a config entry, not a code change.

A generic wrapper refreshes an OAuth token after a 401 and retries once. Native adapters still missing: AWS Bedrock (SigV4), Vertex AI (service account), Azure OpenAI deployment routing (works today with a deployment-scoped base URL and `api-version` query), provider device login, and credential pools. OAuth refresh is verified against a mock token endpoint, not live ChatGPT/Claude accounts.

## What to tell a plugin author today

- If your integration is tools: ship an MCP server. It works now.
- If your integration is instructions: ship a `SKILL.md`. It works now.
- If you have a Hermes plugin: put it in `~/.hadal/plugins/hermes/`; its tools load today, and `pre_tool_call`/`post_tool_call` plus `on_session_start`/`on_session_end` are active.
- If you have an OpenClaw plugin: basic `registerTool` plus `before_tool_call`/`after_tool_call` work. Channels, providers, gateway RPC and deep SDK imports do not.
- If you have an AG-UI agent: both roles are available now; review the auto-approval and audit limits above.
