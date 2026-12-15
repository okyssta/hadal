# Tool audit trail

Every tool call the agent considers is appended to `tool_audit` in SQLite
(`$HADAL_HOME/hadal.db`):

| Field | Meaning |
| --- | --- |
| `tool`, `call_id` | tool name and provider call id |
| `session_id`, `turn_id` | which session and turn |
| `decision` | `allowed`, `denied`, `blocked`, `unknown` or `invalid` |
| `ok`, `duration_ms` | whether the tool returned an error, and how long it ran |
| `arguments` | redacted, capped (2,000 chars) JSON arguments |
| `created_at` | UTC timestamp |

`denied` covers both read-only mode and a human rejecting the approval prompt;
`blocked` is a plugin hook refusal; `unknown` is a tool outside the session's
allowlist or missing from the registry; `invalid` is unparseable arguments.

Arguments are recursively scrubbed before storage: object keys containing
`token`, `secret`, `password`, `api_key`, `apikey`, `authorization`, `cookie` or
`credential` become `[REDACTED]`. Unparseable arguments are stored as `null`
rather than raw text.

## Inspect it

Open the database with any SQLite client:

```bash
sqlite3 "$HADAL_HOME/hadal.db" \
  "select created_at, tool, decision, ok, duration_ms from tool_audit order by created_at desc limit 20"
```

This is a tool-call ledger, not a full request log: model prompts and
completions live in session messages, and tool *results* are not copied into the
audit table.

## Limits

- No standalone retention policy or pruning; the table grows with tool use.
  Deleting a session removes that session's audit rows in the same transaction
  as its messages.
- No per-tool aggregation, export or alerting yet.
- Redaction is key-based, not content-based: a secret pasted into a non-secret
  field such as `content` is stored as-is, capped at 2,000 characters.
- Audit writes are best-effort; a database failure logs a warning and does not
  fail the turn.
