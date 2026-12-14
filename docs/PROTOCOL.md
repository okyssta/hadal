# Hadal Gateway Protocol (v0)

This is the protocol the shipped web app and CLI use. It is deliberately small and will gain a versioned JSON-RPC envelope in M3; v0 clients will keep working through a compatibility shim.

Base URL: `http(s)://<host>:<port>`. All request and response bodies are JSON unless noted.

## Authentication

Two paths:

1. **Loopback trust.** When `server.trust_loopback = true` and the TCP peer is loopback, requests are accepted without a token. This is for `hadal serve` on the same machine.
2. **Device token.** Otherwise send an `Authorization: Bearer` header carrying the device token. Browsers use the WebSocket subprotocol `hadal.auth.<token>`; the older `?token=` query form is still accepted. Tokens are issued by pairing and stored hashed.

Pairing:

```http
POST /api/pair
{"code": "ABCDE-12345", "name": "phone"}

200 {"token":"<64 hex>","device_id":"<uuid>","server":"host","version":"0.1.0"}
400 {"error":"pairing code is wrong or expired"}
```

The code is printed at startup. Dashes and case are ignored.

## REST

| Method | Path | Purpose |
|---|---|---|
| GET | `/api/health` | public liveness: status, version, uptime, whether pairing is required |
| GET | `/.well-known/hadal` | public identity: `environment_id`, server name, version, capabilities |
| POST | `/api/pair` | exchange a pairing code for a device token |
| GET | `/api/sessions` | list sessions, newest first |
| POST | `/api/sessions` | create `{title?, bot_id?, provider?, model?}`; a bot route wins over an explicit provider/model, otherwise the server default applies |
| GET | `/api/sessions/{id}` | `{session, messages}` |
| PATCH | `/api/sessions/{id}` | rename `{title}` (1–120 chars) and/or change the route `{provider, model}`; the next turn uses it |
| GET | `/api/sessions/{id}/export` | Markdown transcript download |
| DELETE | `/api/sessions/{id}` | delete a session and its messages |
| POST | `/api/sessions/{id}/prompt` | `{text, idempotency_key?}` → `202 {accepted:true, turn_id}`; events arrive on WS; the first prompt titles a generic session |
| POST | `/api/sessions/{id}/cancel` | ask the running turn to stop (cooperative) |
| POST | `/api/sessions/{id}/regenerate` | drop the last user turn and everything after it, then rerun it without the response cache |
| POST | `/api/sessions/{id}/fork` | `{message_id?, title?}` copy the transcript up to that message (or the end) into a new session with fresh IDs |
| GET | `/api/turns/{id}` | durable turn record and status |
| POST | `/api/approvals/{id}` | `{decision:"allow"|"deny"}` |
| GET | `/api/providers` | configured providers (no key values) + presets |
| GET | `/api/providers/{id}/models` | live model discovery; falls back to the configured static list with `source:"static"` |
| GET | `/api/bots` | bot profiles with effective provider/model |
| GET | `/api/stats` | uptime, RSS, session/message/token totals, provider and bot counts |
| GET | `/api/search?q=&limit=` | full-text message search across sessions |
| POST | `/api/attachments` | `{name,data(base64)}` → sanitized path under `uploads/` |
| GET | `/api/schedules` | list interval automations |
| POST | `/api/schedules` | `{name,prompt,every_secs,bot_id?,session_id?}` |
| POST | `/api/schedules/{id}/run` | run once now |
| POST | `/api/schedules/{id}/toggle` | `{enabled}` |
| DELETE | `/api/schedules/{id}` | delete an automation |
| GET | `/api/models` | flat model list |
| GET | `/api/memory?q=&limit=` | search memory (recent when `q` is empty) |
| POST | `/api/memory` | `{content,tags?}` |
| DELETE | `/api/memory/{id}` | delete a memory and its FTS row |
| PATCH | `/api/memory/{id}` | `{content,tags?}` edit content and keep FTS in sync |
| GET | `/api/artifacts` | workspace file listing |
| GET | `/api/artifacts/file?path=` | preview text up to 512 KiB |
| GET | `/api/artifacts/download?path=` | download bytes up to 50 MiB |
| GET | `/api/screen` | live PNG capture of the configured X11 display; 400 when screen tools are disabled |
| GET | `/api/audit?session=&limit=` | recent tool-call audit entries (redacted arguments) |
| GET | `/api/profiling` | newest 5,000 audit rows rolled up by tool: calls, errors, denied, avg/p95/max ms |
| GET | `/api/devices` | paired devices |
| DELETE | `/api/devices/{id}` | revoke a device |
| GET | `/api/config` | redacted effective config + health flags |

### Inbound channels (no device token)

| Method | Path | Purpose |
|---|---|---|
| POST | `/channels/webhook` | `{text, chat_id?}`; shared secret in `x-hadal-secret`; returns `{session_id, reply}` |
| POST | `/channels/telegram` | Telegram bot webhook; validates `X-Telegram-Bot-Api-Secret-Token`; maps `message.chat.id` to a session |
| POST | `/channels/slack` | Slack Events API; validates `X-Slack-Signature`; answers `url_verification`; maps channel to a session |
| POST | `/channels/discord` | Discord Interactions; validates Ed25519 signature; answers PING; `/ask` maps channel to a session |
| GET | `/channels/whatsapp` | Meta webhook verification; checks `hub.verify_token`; returns `hub.challenge` |
| POST | `/channels/whatsapp` | Meta Cloud API; validates `X-Hub-Signature-256`; maps sender number to a session |
| POST | `/agui` | AG-UI 1.0 `RunAgentInput`; SSE `RUN_STARTED` / `TEXT_MESSAGE_*` / `RUN_FINISHED`; requires `x-hadal-agui-secret` |

Channels are disabled unless enabled under `[channels.*]`; a configured secret
env that is missing fails closed with `503`. See `docs/CHANNELS.md`. AG-UI is
off unless `HADAL_AGUI_SECRET` is set and auto-approves tools; see `docs/AGUI.md`.

Errors: `{"error":"..."}` with 400 (bad input), 401 (unpaired/bad token), 403 (denied), 404 (missing session), 429/5xx (upstream).

## WebSocket

`GET /ws` with the `hadal-v1` subprotocol plus `hadal.auth.<token>` (browsers), or `Authorization: Bearer <token>` (native clients). The legacy `?token=` query form is still accepted. Token is optional on trusted loopback. Upgrade requires `Origin` to match `Host` when `Origin` is present.

Server → client on connect:

```json
{"type":"hello","server":"box","version":"0.1.0"}
```

Client commands:

```json
{"type":"subscribe","session_id":"<uuid>"}
{"type":"prompt","session_id":"<uuid>","text":"..."}
{"type":"approval","approval_id":"<uuid>","decision":"allow"|"deny"}
{"type":"ping"}
```

Server acknowledgements:

```json
{"type":"subscribed","session_id":"<uuid>"}
{"type":"pong"}
{"type":"error","message":"..."}
{"type":"lagged","skipped":12}
```

## Agent events

Every event has a `type`. `turn_id` groups one user prompt. All fields below are exact.

```json
{"type":"turn_started","turn_id":"...","session_id":"..."}
{"type":"delta","turn_id":"...","text":"Hel"}
{"type":"reasoning","turn_id":"...","text":"..."}
{"type":"tool_call","turn_id":"...","call_id":"call_1","name":"shell","arguments":{"command":"ls"}}
{"type":"tool_result","turn_id":"...","call_id":"call_1","name":"shell","output":"exit_code: 0\n...","is_error":false,"duration_ms":12}
{"type":"approval_request","turn_id":"...","approval_id":"...","call_id":"call_1","name":"write_file","arguments":{"path":"a.txt","content":"x"},"reason":"tool 'write_file' can change files or system state"}
{"type":"usage","turn_id":"...","usage":{"input_tokens":42,"output_tokens":7,"cached_tokens":0}}
{"type":"turn_finished","turn_id":"...","message_id":"...","finish_reason":"stop","usage":{...},"duration_ms":1234,"steps":2}
{"type":"error","turn_id":"...","message":"..."}
{"type":"title","session_id":"...","title":"Fix the gateway"}
```

Ordering guarantees for one turn: `turn_started` → zero or more deltas/tool events → `usage` (per model step) → `turn_finished` or `error`. Tool results always follow their `tool_call`. A client that reconnects loses deltas emitted while disconnected; persistent history is fetched with `GET /api/sessions/{id}`.

## Approval flow

1. Agent emits `approval_request` and waits.
2. Client sends `approval` (WS) or `POST /api/approvals/{id}`.
3. Broker resolves the waiter; a decision that arrives before the waiter is registered is stored and consumed immediately.
4. No decision within 300 s → deny.
5. Denial becomes a tool result (`is_error: true`), so the model can choose another path.

## Versioning

`version` is the server's crate version. `environment_id` is stable per data directory; clients may pin it and refuse a different server reusing the same hostname. Breaking protocol changes will bump `/api/health`'s advertised protocol field in M3; v0 will remain available for at least one minor release.
