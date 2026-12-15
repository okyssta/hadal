# Bots

A bot is a named profile over the same agent loop. It carries a description,
an optional provider/model route, and instructions appended to the global system
prompt. Bots are defined in `config.toml` and used by `hadal orchestrate` to run
the same prompt through several profiles concurrently.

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

`hadal init` writes one `general` bot and adds it to `config.toml`.

## Route resolution

| `provider` | `model` | Result |
|---|---|---|
| empty | empty | global `agent.default_model` |
| empty | set | global provider + this model |
| set | empty | that provider's `default_model` |
| set | set | exactly that pair |

## Tool allowlists

`allowed_tools` is enforced twice: the agent only advertises those tool specs to
the model, and a tool call outside the list is rejected before execution and
returned as an error result. Empty means every tool.

```toml
allowed_tools = ["list_dir", "read_file", "search_files"]
```

This is a capability boundary for the model, not a sandbox. An allowed tool
still runs with the CLI's process privileges and workspace roots.

## Limits

Bots are configuration profiles, not sandboxed sub-agents: they share the Hadal
process, tool registry and workspace. Per-bot memory namespaces and bot-to-bot
delegation are future work. See [ORCHESTRATION.md](ORCHESTRATION.md).
