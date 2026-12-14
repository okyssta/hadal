# Orchestration

`hadal orchestrate` runs one prompt through several bot profiles at the same
time, each in its own durable session, and prints the answers grouped by bot.

```bash
hadal orchestrate -p "Review this migration plan for risks" --yes
hadal orchestrate -p "Draft a launch note" --bot writer --bot reviewer --yes
hadal orchestrate -p "Review the plan" --bot writer --bot reviewer --synthesize --yes
```

- With no `--bot`, every `[[bots]]` entry in `config.toml` runs.
- `--bot` is repeatable; an unknown id fails before any provider call.
- `--yes` uses auto-approval. Without it, mutating tools use the normal terminal
  approval prompt, which is awkward when several turns run concurrently.
- `--synthesize` adds one coordinator turn after the bots finish. The coordinator
  uses the default route, receives the task and every successful answer, and
  writes a single consolidated response in a session titled
  `orchestrate · synthesis`. It is instructed to keep disagreements visible and
  not to invent consensus. The coordinator is tool-free: no tools are advertised
  and any tool call is rejected, so text in a bot answer cannot trigger a write.
- Each bot gets its own session titled `orchestrate · <bot name>`, so the runs
  appear in the web sidebar and keep their history like any other session.

## Route resolution

A bot may inherit the global route or override part of it.

| `provider` | `model` | Result |
|---|---|---|
| empty | empty | global `agent.default_model` |
| empty | set | global provider + this model |
| set | empty | that provider's `default_model` |
| set | set | exactly that pair |

`system_extra` is persisted on the session and appended to the system prompt, the
same way sidebar bot sessions work.

## What this is not

This is parallel fan-out plus one optional synthesis turn, not a debate or a
planner. The bots do not see each other's answers; the coordinator sees their
final text only, not their tool traces. There is no ranking, voting or automatic
memory write, and the synthesis is one provider call rather than an iterative
critic loop. A model cannot yet call another bot as a tool; that is bot-to-bot
delegation and remains future work.

The value is a fast panel: one prompt, several system prompts or models, all
answers in one place, with every run auditable as a normal session.
