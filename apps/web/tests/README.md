# Web app end-to-end tests

Two dependency-free Node scripts drive the shipped UI and the messaging
gateways. They use Node's built-in `fetch`, `WebSocket`, `http` and `crypto`, so
there is no npm install.

## Prerequisites

- Node 26+
- Chromium at the path in `CHROME_BIN` (or the Playwright cache path)
- A release gateway on `http://127.0.0.1:8788` for the web suite:
  `HADAL_HOME=/root/hadal/testhome ./target/release/hadal serve`
- The mock provider on `127.0.0.1:9911` (`python3 tools/mock_openai.py`); the
  messaging suite starts it automatically if absent
- `tools.screen_enabled = true` and a valid `$DISPLAY` for the Screen panel test

## Web app suite

```bash
node apps/web/tests/web-e2e.mjs http://127.0.0.1:8788
```

Covers: boot and provider list, new chat streaming, tool approval and a real
`demo.txt` write, tool denial and its audit entry, regenerate (one user/one
answer), branch, provider switching to the Responses mock, every sidebar panel
including the live Screen image, session search, artifact preview, Settings
live-model list, memory add/search, bot creation, session rename/delete,
stopping a slow turn, reload persistence, Markdown export, and the mobile
drawer. It also fails on any uncaught browser exception.

## Pairing/auth run

`auth-e2e.sh` copies `testhome/config.toml` into a temporary home, sets
`trust_loopback = false`, starts a gateway with a fixed one-time pairing code,
and runs the full browser suite with `PAIR_CODE` set. That adds a test which
asserts a wrong code is rejected, the correct code stores a device token, an
unauthenticated `/api/sessions` call gets 401, and every later test still works
with the bearer token (including artifact reads and bot deletion). The final
test revokes the device from Settings, asserts the old token now gets 401, and
reloads to confirm the pairing gate returns with the token cleared from
localStorage.

## Messaging suite

```bash
node apps/web/tests/messaging-e2e.mjs
```

Starts a temporary gateway home, a mock Telegram/Slack/Discord/WhatsApp API and
the mock provider, then verifies the agent reply round-trip through:

- generic webhook (missing secret rejected, correct `x-hadal-secret` accepted,
  synchronous reply)
- Telegram `sendMessage` (long replies split at 4,096 chars), bad-secret
  rejection and duplicate `update_id` ignored
- Slack `url_verification`, signed message, `chat.postMessage`, `thread_ts`,
  long replies split at 3,900 chars, and duplicate `event_id` ignored
- Discord signed PING, deferred `/ask` edit, inline `/ask`, unknown command,
  per-channel session reuse, and long replies sent as webhook follow-ups
- WhatsApp text webhook + Graph `messages` send, duplicate message id ignored,
  long replies split at 4,096 chars, and inbound image download into the
  workspace `uploads/` directory

Discord signatures use a fresh Ed25519 key pair; Slack uses HMAC-SHA256 over the
raw body; no external service is contacted. Messaging configs accept `api_base`
so a proxy or mock can be used without code changes.
