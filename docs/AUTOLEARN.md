# Autolearn

Hadal can distill durable facts from conversations into long-term memory
without an explicit `memory_write` call.

```toml
[agent]
autolearn = true
learn_every_turns = 6
```

With `learn_every_turns = 6`, the agent runs one extraction pass after every
sixth user turn in a session. `1` runs after every turn; `0` disables the pass.

## What happens

After the turn finishes, a background task sends the last 12 non-system messages
to the session's provider with a fixed extraction prompt. The model may return up
to three lines:

```
FACT: The user prefers concise reports with numbered priorities.
FACT: Hadal runs on a 2 vCPU ARM host.
```

Each fact is trimmed to 500 characters and written to memory with tags
`auto`, `learned` and `session:<id>`. No fact is written when the model returns
`NONE` or prose without `FACT:` lines.

The extraction runs in its own task, never blocks the reply, and a failure is
logged. It uses the same model and provider route as the turn, so it costs one
extra provider call per learning interval.

## Where the facts appear

Memory is injected at **session start**, so a fact learned in one session is
available to later sessions, not to the turn that produced it. Search it with
the `memory_search` tool, in the TUI, or directly in SQLite.

## Limits

- This is memory extraction, not model training and not skill generation.
- There is no human review queue; facts are written directly. Use
  `autolearn = false` where that is unacceptable.
- Duplicate facts across learning passes are not deduplicated yet.
- The transcript is sent to the configured provider, and memory is stored as
  plaintext in the SQLite database. Treat both with the same care as chat
  history.
- A short-lived `hadal chat --query` or `hadal orchestrate` process can exit
  before the background extraction task finishes; interactive TUI sessions are
  long-lived and do not have this problem.
