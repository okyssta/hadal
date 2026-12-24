# Durable turns

Every prompt accepted over REST or WebSocket is recorded in a SQLite turn ledger
before the agent runs. The ledger is the admission record, not a replay engine.

## States

| State | Meaning |
|---|---|
| `queued` | accepted, not yet claimed by a runner |
| `running` | claimed; the agent loop is executing |
| `done` | the turn returned successfully |
| `error` | the turn failed; `error` has the reason |
| `interrupted` | the process restarted before the turn finished |

A turn is claimed with an atomic `UPDATE ... WHERE status='queued'`, so two
concurrent deliveries with the same idempotency key cannot start two runs.

## Idempotency

`POST /api/sessions/{id}/prompt` accepts:

```json
{"text": "summarize the last commit", "idempotency_key": "client-uuid"}
```

Repeating the same key on the same session returns the original `turn_id` with
`accepted:false` and its current status. `GET /api/turns/{id}` returns the
record:

```json
{
  "id": "...",
  "session_id": "...",
  "text": "...",
  "status": "done",
  "idempotency_key": "client-uuid",
  "created_at": "...",
  "started_at": "...",
  "finished_at": "...",
  "error": null
}
```

The WebSocket prompt accepts the same optional `idempotency_key` field.

## Restart behavior

At startup, `new_state` marks every `queued` or `running` turn as `interrupted`
with `process restarted before this turn finished`. It does **not** replay the
prompt automatically. This is deliberate: a tool may have already run, and
replaying would duplicate side effects. The ledger makes the loss visible; a
client can retry with a new key after inspecting the transcript.

## Regenerate versus the ledger

Regenerate trims `messages` and `messages_fts` back to the last user turn, then
runs that text again through `Agent::run_turn_fresh` (the exact-match response
cache is bypassed). The `turns` ledger is not rewound and tool-audit rows are
kept, so `GET /api/turns/{id}` still shows the original attempt while the
transcript shows the replacement. It does not edit the user's text.

## Fork versus the ledger

A fork copies `messages` and `messages_fts` into a new session with fresh message
and tool-call IDs. It inherits provider/model, `system_extra` and the tool
allowlist, but starts with zero token totals and no `turns` or `tool_audit`
rows. The source session is unchanged. A fork may stop at a `message_id`; the
copy includes that message and everything before it.

## Limits

- Not exactly-once execution: a crash after a tool call but before `done` leaves
  an `interrupted` turn whose side effects may exist.
- The ledger records the prompt and status, not individual tool attempts.
- Channels and AG-UI currently call the agent directly, not through the ledger.
- No admission queue depth limit, priority, or scheduling yet.
