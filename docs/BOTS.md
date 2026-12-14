# Bots

A bot is a named profile over the same agent loop. It carries a description,
an optional provider/model route, and instructions appended to the global system
prompt. Bots are seeded from `config.toml` on first start, then stored in the
gateway's SQLite KV registry and managed through the API. A bot session is a
normal session, so it uses the same tools, approvals, memory and event stream.

```toml
[[bots]]
id = "writer"
name = "Writer"
emoji = "✍️"
description = "Turns rough notes into tight, human prose."
system_extra = "You are Writer. Produce tight, concrete prose. Cut filler and adverbs. Never invent facts."
provider = ""          # empty = agent.default_model
model = ""             # empty = provider default
allowed_tools = []     # empty = every tool; otherwise only these names
```

`hadal init` writes one `general` bot. `GET /api/bots` returns the profiles with
their effective provider/model. `POST /api/sessions` accepts `{"bot_id":"writer"}`
and creates the session with:

- the bot's provider/model route;
- a title like `Writer chat` when none is supplied;
- `system_extra` persisted on the session and appended under `Bot profile:` in
  the system message.

The web app lists bots above sessions; clicking one opens a new bot session. The
`+` button in the Bots header creates a profile through `POST /api/bots`.

## Runtime CRUD

The first gateway start copies `[[bots]]` into SQLite KV key `bots`. After that,
the KV registry is authoritative.

```http
POST   /api/bots         {id, name, emoji, description, system_extra, provider, model}
DELETE /api/bots/{id}
```

`POST` upserts by id, so re-posting an existing id edits it. Ids are 1–32 chars,
letters/digits/`-`/`_`; names are 1–80; `system_extra` is capped at 8 000 bytes.
The response is the stored bot. Deleting a bot does not delete its sessions.

Because the KV registry wins, editing `[[bots]]` in `config.toml` after the first
start has no effect unless the `bots` KV entry is removed or updated through the
API. This is deliberate: runtime edits and file edits must not silently fight.

## Limits

Bots are configuration profiles, not sandboxed sub-agents: they share the
gateway process, tool registry and workspace unless you run a separate gateway.
Per-bot memory namespaces and bot-to-bot delegation are M4 work. The sidebar can
create, edit and delete profiles; deleting a bot leaves its sessions and messages
in place.

## Tool allowlists

`allowed_tools` is enforced twice: the agent only advertises those tool specs to
the model, and a tool call outside the list is rejected before execution and
returned as an error result. Empty means every tool.

```toml
allowed_tools = ["list_dir", "read_file", "search_files"]
```

This is a capability boundary for the model, not a sandbox. A tool that is
allowed still runs with the gateway's process privileges and workspace roots.
