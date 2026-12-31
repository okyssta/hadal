<div align="center">

# 🐡 Hadal

**The fastest coding-agent harness. Any subscription. Any model.**

One lean Rust binary. 313 providers. 3,544 models. A pufferfish for a mascot.

[![CI](https://github.com/okyssta/hadal/actions/workflows/ci.yml/badge.svg)](https://github.com/okyssta/hadal/actions/workflows/ci.yml)
[![Release](https://github.com/okyssta/hadal/actions/workflows/release.yml/badge.svg)](https://github.com/okyssta/hadal/actions/workflows/release.yml)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

[Install](#install) · [Quick start](#quick-start) · [Providers](#providers--any-subscription-any-model) · [Why it's fast](#why-its-fast) · [Docs](docs/)

</div>

> **Why "Hadal"?** Hadal is the hadalpelagic zone, the deepest part of the ocean, below 6,000 m, named after Hades. Ours is a pufferfish: small, light, and it inflates when it needs to.

## Install

One line per platform. Binaries are built by CI for every release: Linux (x86_64 + ARM64), macOS (Apple Silicon + Intel), Windows (x86_64).

**Linux / macOS**
```bash
curl -fsSL https://www.hadal.run/install.sh | sh
```

**Windows (PowerShell)**
```powershell
irm https://www.hadal.run/install.ps1 | iex
```

The installer downloads the latest GitHub release for your OS/architecture, verifies its SHA-256, and puts `hadal` on your `PATH`. On Windows the `shell` tool needs `sh`, which [Git for Windows](https://git-scm.com/download/win) provides.

Prefer building from source?

```bash
git clone https://github.com/okyssta/hadal.git
cd hadal && cargo build --release
```

## Quick start

```bash
hadal                  # bare `hadal` opens the TUI and creates ~/.hadal on first run
hadal auth deepseek    # store a key once (~/.hadal/auth.json, 0600)
hadal providers        # every known provider; ● = ready
hadal doctor           # check config, keys, database, workspace
hadal update           # install the latest release in place (also /update in the TUI)
```

The TUI checks for a newer release at startup and shows a notice; `/update`
installs it, and `/update check` only checks. Set `HADAL_NO_UPDATE_CHECK=1` to
skip the startup check.

Inside the TUI:

- `/connect` adds a provider key (stored in `~/.hadal/auth.json`, 0600), signs in with ChatGPT or OpenRouter, or uses your Claude Code login
- `/delegate` picks the models subagents may run on
- `/providers` opens the provider picker, `/models` switches model
- `/goal` sets a session goal, `/thinking` toggles reasoning blocks
- `/backup` writes a SQLite snapshot, `/doctor` checks config, keys and database
- `/mcp` adds and manages MCP servers
- `/update` installs the latest release
- While the model works, a line under the chat shows what it is doing; click a `+` line to open the steps and `-` to close them
- The up arrow brings back earlier messages; Alt+Enter starts a new line
- `/dir <path>` sets the folder a chat works in; an `AGENTS.md` there (or above it, up to the top of the repository) is read when the chat starts
- Ctrl+P opens the command palette; click the approval dropdown to switch Smart / Full Access / Always Ask

## Providers: any subscription, any model

Hadal ships a **generated catalog of 313 providers and 3,544 models** (from [models.dev](https://models.dev), the same catalog OpenCode uses), covering OpenCode's, CommandCode's, and Pi's provider sets in one registry. Providers activate **on demand** the moment you have credentials, with no config editing.

Credential resolution: environment variable → `~/.hadal/auth.json` → token file → inline config. Wire formats: OpenAI-compatible chat completions, Anthropic Messages, Google Gemini, OpenAI Responses (ChatGPT/Codex subscriptions), plus 53 curated presets (OAuth refresh, local Ollama/vLLM/LM Studio, …). Switch live in the TUI with `/models` and `/providers`, no restart.

Without the TUI:

```bash
hadal chat --provider commandcode --model deepseek/deepseek-v4.1-flash --query "fix the flaky test"
hadal orchestrate --prompt "review the open PR" --synthesize
```

## Why it's fast

Speed in an agent harness is mostly *wasted tokens and wasted turns*. Hadal attacks both, by design:

- **A ~2k-token system prompt**, among the leanest of any mainstream harness. Every turn starts cheaper, and the prefix stays stable so provider prompt caches hit.
- **Append-only conversation prefix**: history is never rewritten mid-session except at explicit compaction, keeping cache hits high turn after turn.
- **Exact-match response cache**: identical requests (retries, repeated steps) return instantly with zero tokens.
- **Live telemetry in the TUI**: tok/s and cache-hit % over the last 10 calls, and a context bar (used / window / compact-at %), so you can *see* waste the moment it happens.
- **Lean single binary**: one statically linked Rust binary, no runtime, no GC pauses. Cold start to an interactive TUI is sub-second.

> Honest claim: "fastest" here means fastest *loop*, fewest tokens and turns per solved task for a given model, not a universal benchmark crown. Benchmarks vary by model and task; measure on your own workload.

## Features

- **TUI** (bare `hadal`): Ratatui interface with streaming, collapsible thinking/tool blocks, slash-command autocomplete, model/provider/connect dialogs, command palette, live TPS + cache + context bar, clickable approval modes, and a pufferfish splash that scales cleanly from 80×24 to wide terminals
- **CLI**: `hadal chat`, `orchestrate`, `auth`, `providers`, `doctor`, `backup`, `update`
- **Self-update**: checks the latest GitHub release, verifies its SHA-256 checksum, and replaces the binary in place
- **Tools**: shell, read/write/edit files, patch, search, HTTP fetch, web search, memory, skills (`SKILL.md` compatible), screen control (opt-in)
- **Subagents**: `delegate` runs independent tasks in parallel, each on the model you route it to ([docs](docs/PROVIDERS.md#subagents-and-model-routes))
- **MCP host**: stdio + Streamable HTTP servers exposed as `mcp__<server>__<tool>`; Hermes and OpenClaw plugin sidecars
- **Memory & skills**: SQLite (WAL + FTS5), durable facts, autolearn, skill registry
- **Approvals & audit**: per-tool approval gates, full tool audit trail in SQLite, session search/fork/regenerate, durable turn ledger

## Project layout

| Path | What |
|---|---|
| `crates/hadal-core` | Agent loop, providers (313-provider catalog), tools, skills, MCP |
| `crates/hadal-store` | SQLite persistence |
| `crates/hadal-cli` | `hadal` binary: TUI and CLI commands |
| `tools/gen_catalog.py` | Regenerates the provider catalog from models.dev |
| `scripts/` | `install.sh` / `install.ps1` (one-line), `package.sh` (release tarballs) |
| `docs/` | Architecture, providers, MCP, orchestration, backups, testing, release process |

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Tests: `cargo test --workspace`. Catalog refresh: `python3 tools/gen_catalog.py`.

## License

Apache-2.0, see [LICENSE](LICENSE).

---

<div align="center">🐡 <i>small fish, deep water, fast loop.</i></div>
