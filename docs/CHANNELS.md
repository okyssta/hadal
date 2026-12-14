# Channels

Hadal can accept turns from outside the web app. A channel maps a remote chat
id to one durable Hadal session, so the conversation survives restarts and shows
up in the normal session list.

Five channels ship in Phase 0:

- **Generic webhook** — `POST /channels/webhook` with JSON.
- **Telegram** — `POST /channels/telegram`, the bot webhook endpoint.
- **Slack** — `POST /channels/slack`, Slack Events API with request signatures.
- **Discord** — `POST /channels/discord`, Interactions endpoint with Ed25519 signatures.
- **WhatsApp** — `GET/POST /channels/whatsapp`, Meta Cloud API webhook.

All are outside the device-token API surface and authenticate with a secret
read from the environment. A missing secret configuration fails closed with
`503`; a wrong secret is `401`.

## Generic webhook

```toml
[channels.webhook]
enabled = true
secret_env = "HADAL_WEBHOOK_SECRET"
```

```bash
export HADAL_WEBHOOK_SECRET=change-me
curl -s http://127.0.0.1:8787/channels/webhook \
  -H "x-hadal-secret: change-me" \
  -H 'content-type: application/json' \
  -d '{"text":"summarize the workspace","chat_id":"cron-1"}'
```

Response:

```json
{"session_id":"...","reply":"..."}
```

The same `chat_id` always resumes the same session. Omit it to use `default`.
The call waits for the turn to finish and returns the final assistant text, so a
script can consume the answer directly.

`secret_env = ""` disables the shared-secret check; use that only on a loopback
listener you trust.

## Telegram

1. Create a bot with BotFather and export its token:

```bash
export TELEGRAM_BOT_TOKEN=123456:...
export TELEGRAM_WEBHOOK_SECRET=$(openssl rand -hex 24)
```

2. Enable the channel:

```toml
[channels.telegram]
enabled = true
token_env = "TELEGRAM_BOT_TOKEN"
secret_env = "TELEGRAM_WEBHOOK_SECRET"
allowed_chat_ids = []   # empty = any chat; otherwise e.g. ["123456789"]
```

3. Expose the gateway over HTTPS (Caddy example in `deploy/Caddyfile`) and
   register the webhook. `secret_token` must equal `TELEGRAM_WEBHOOK_SECRET`.

```bash
curl -s "https://api.telegram.org/bot${TELEGRAM_BOT_TOKEN}/setWebhook" \
  -H 'content-type: application/json' \
  -d "{\"url\":\"https://hadal.example.com/channels/telegram\",
       \"secret_token\":\"${TELEGRAM_WEBHOOK_SECRET}\"}"
```

The handler accepts text messages only, ignores other update types, dedupes on
`update_id` (the most recent 2,048 ids per process), and runs the turn before
replying. A retried update returns `{"ok":true,"duplicate":true}` without
running a second turn. The reply is sent with `sendMessage`; the bot token is
never logged. If `TELEGRAM_BOT_TOKEN` is missing, the turn still runs and the
response reports `"sent": false`.

Both `setWebhook` calls and the gateway must use the same secret. Telegram sends
it as `X-Telegram-Bot-Api-Secret-Token`.

## Slack

Create a Slack app with Event Subscriptions pointing at
`https://hadal.example.com/channels/slack`, subscribe to `message.channels`
(and `message.groups` for private channels), and install it to the workspace.

```bash
export SLACK_BOT_TOKEN=xoxb-...
export SLACK_SIGNING_SECRET=...
```

```toml
[channels.slack]
enabled = true
bot_token_env = "SLACK_BOT_TOKEN"
signing_secret_env = "SLACK_SIGNING_SECRET"
allowed_channels = []   # empty = every channel the bot is invited to
```

The handler verifies `X-Slack-Signature` over the raw body with
`v0:<timestamp>:<body>` and rejects a timestamp older than five minutes. It
answers Slack's `url_verification` challenge, ignores bot and non-message
events, maps the channel id to one Hadal session, and posts the reply with
`chat.postMessage` (threaded when `thread_ts` is present). The turn runs in the
background so Slack's three-second webhook deadline is respected.

## Discord

Create a Discord application, set its **Interactions Endpoint URL** to
`https://hadal.example.com/channels/discord`, and register a global slash command
named `ask` with a required string option `prompt`.

```bash
export DISCORD_PUBLIC_KEY=...   # Application → General Information → Public Key
```

```toml
[channels.discord]
enabled = true
public_key_env = "DISCORD_PUBLIC_KEY"
allowed_channels = []   # empty = every channel
```

The handler verifies `X-Signature-Ed25519` over `X-Signature-Timestamp` + the raw
body, answers Discord's `PING` with `{"type":1}`, and runs `/ask` as one durable
session per channel. It returns a deferred response (`type 5`) immediately, then
edits the original interaction response through the interaction token, so a slow
model does not miss Discord's three-second deadline.

Without an `application_id`/interaction token, the handler answers inline with a
`type 4` message — this is the local/testing path.

Limits: slash commands only (no gateway message events), no buttons/modals, no
attachments or media, and no per-user session identity.

## WhatsApp

Create a Meta app with the WhatsApp product, set the callback URL to
`https://hadal.example.com/channels/whatsapp`, and subscribe to `messages`.

```bash
export WHATSAPP_VERIFY_TOKEN=...
export WHATSAPP_APP_SECRET=...
export WHATSAPP_ACCESS_TOKEN=...
```

```toml
[channels.whatsapp]
enabled = true
verify_token_env = "WHATSAPP_VERIFY_TOKEN"
app_secret_env = "WHATSAPP_APP_SECRET"
access_token_env = "WHATSAPP_ACCESS_TOKEN"
phone_number_id = "1234567890"   # used to send replies; empty skips outbound
allowed_numbers = []             # empty = every sender
```

`GET /channels/whatsapp` answers Meta's `hub.challenge` only when
`hub.verify_token` matches. `POST /channels/whatsapp` verifies
`X-Hub-Signature-256` over the raw body with HMAC-SHA256, maps the sender's
number to one durable session (`whatsapp:<number>`), runs the turn in the
background, and replies through `POST {api_base}/{phone_number_id}/messages`.

Inbound `image`, `document`, `audio`, `video` and `sticker` messages are
resolved through `GET {api_base}/{media_id}`, downloaded with the same bearer
token, capped at 20 MiB, and written to `uploads/wa-<uuid>-<name>` with mode
`0600`. The prompt becomes `[WhatsApp image] uploads/…` plus the caption, so the
agent can read text documents with `read_file`; binary media is stored but not
interpreted or transcribed.

Limits: no outbound media, templates, reactions, read receipts or
delivery-status handling. Inbound message ids are deduped in a bounded 2,048-id
cache, so a retry immediately after a restart can still run twice.
Images/audio/video are not converted to model content blocks, OCRed or
transcribed. The 24-hour customer-service window is enforced by Meta, not Hadal.

## Session mapping

The mapping is stored in SQLite KV:

```
channel:<channel>:<chat_id> -> <session uuid>
```

If the mapped session was deleted, the next message creates a new one. Channel
sessions use the agent's default provider/model at creation time, exactly like a
session created in the web app.

## Long replies

Telegram and WhatsApp outbound text is split at 4,096 UTF-8 characters, Slack at
3,900, and Discord at 2,000. For a deferred Discord interaction, the first chunk
edits the original response and the remaining chunks are posted as webhook
follow-ups. The local inline Discord path has no interaction token, so it still
truncates at 2,000 rather than sending follow-ups.

## Not yet implemented

- Telegram media, buttons, edits and reply threading.
- Per-chat model selection and per-chat approval policy.
- Slack, Discord, WhatsApp, email and Matrix adapters.
- Outbound push for proactive messages.

Telegram `update_id`, Slack `event_id` and WhatsApp message ids are deduped in a
bounded in-memory cache; the cache is not persisted, so a retry spanning a restart
can run twice.

These are M4 work; the channel ABI is intentionally small so adapters can be
added without touching the agent loop.
