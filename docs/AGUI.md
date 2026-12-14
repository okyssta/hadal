# AG-UI server

Hadal exposes an AG-UI 1.0 endpoint at `POST /agui`. It accepts a
`RunAgentInput` and streams server-sent events:

```
RUN_STARTED
TEXT_MESSAGE_START
TEXT_MESSAGE_CONTENT ...
TEXT_MESSAGE_END
TOOL_CALL_START
TOOL_CALL_ARGS
TOOL_CALL_END
TOOL_CALL_RESULT
RUN_FINISHED
```

Tool events are emitted when Hadal executes a tool. AG-UI `tools` supplied by the
client are still ignored; Hadal's own registry runs the call and reports the
result.

`threadId` maps to one durable Hadal session in SQLite KV
(`agui:thread:<id>`), so repeated runs on the same thread share history.

## Enable

The endpoint is off unless a shared secret is set:

```bash
export HADAL_AGUI_SECRET=$(openssl rand -hex 24)
hadal serve
```

`GET /.well-known/hadal` then reports `"agui": true`.

```bash
curl -N http://127.0.0.1:8787/agui \
  -H 'content-type: application/json' \
  -H "x-hadal-agui-secret: $HADAL_AGUI_SECRET" \
  -d '{
    "threadId": "thread-1",
    "runId": "run-1",
    "messages": [{"role":"user","content":"hello"}]
  }'
```

## Security: this endpoint auto-approves tools

AG-UI has no standard approval card, so a run through this adapter uses
`AutoApprover`. A model can therefore run `shell` and write files without the
web approval prompt. Treat this endpoint as trusted-operator only:

- keep it behind a private network, Tailscale, or an authenticating proxy;
- rotate `HADAL_AGUI_SECRET`;
- run the gateway as a low-privilege user with a narrow workspace;
- do not expose it to the public internet with `trust_loopback` enabled.

A production deployment should replace this with an AG-UI interrupt/resume
adapter that maps approvals to protocol interrupts.

## What maps

| AG-UI | Hadal |
|---|---|
| `threadId` | durable session key `agui:thread:<id>` |
| last user message text | one `run_turn` prompt |
| `RUN_STARTED` / `RUN_FINISHED` | turn lifecycle |
| `TEXT_MESSAGE_*` | delta stream |
| `TOOL_CALL_*` | `AgentEvent::ToolCall` / `ToolResult` |
| `RUN_ERROR` | provider/turn error |

Content may be a string or an array of `{type:"text", text:"..."}` parts.

## Not implemented

- AG-UI `tools` are ignored: Hadal uses its own workspace tool registry and
  executes tools server-side. The result is reported as `TOOL_CALL_RESULT`, but a
  client cannot supply or execute a tool.
- `state`, `context`, `forwardedProps` and `MESSAGES_SNAPSHOT` are ignored.
- No interrupts, resume, shared state or client-side tools.
- The client role is a tool (`agui_agent`), not a full coworker: remote state,
  client tools and interrupts are not forwarded.

The endpoint is a server-side text and tool bridge, not full OpenBot component
compatibility. Client tools, state and interrupts remain M5 work.

## Client role: calling another AG-UI agent

Hadal can also be the client. Add one or more external agents to `config.toml`:

```toml
[[agui_agents]]
id = "planner"
name = "Planner"
url = "https://planner.example.com/agui"
auth_header = "authorization"
auth_prefix = "Bearer "
auth_env = "PLANNER_TOKEN"
timeout_secs = 120
```

When at least one agent is configured, the agent gets an `agui_agent` tool:

```json
{"agent": "planner", "prompt": "Make a migration plan"}
```

The tool sends a `RunAgentInput`, consumes the SSE stream, and returns the
remote assistant text plus the remote tool names it observed. The remote agent
executes its own tools; Hadal does not run or approve them. `agent` may be omitted
when only one external agent is configured. `auth_env` is empty for an
unauthenticated endpoint.

This is a tool-level bridge, not a full AG-UI coworker: remote state, client
tools and interrupts are not forwarded.
