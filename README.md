<div align="center">

# 🐡 Hadal

**The fastest coding-agent harness. Any subscription. Any model.**

One lean Rust binary. 313 providers. 3,544 models. A pufferfish for a mascot.

[![CI](https://github.com/okyssta/hadal/actions/workflows/ci.yml/badge.svg)](https://github.com/okyssta/hadal/actions/workflows/ci.yml)
[![Release](https://github.com/okyssta/hadal/actions/workflows/release.yml/badge.svg)](https://github.com/okyssta/hadal/actions/workflows/release.yml)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

[Install](#install) · [Quick start](#quick-start) · [Providers](#providers--any-subscription-any-model) · [Why it's fast](#why-its-fast) · [Docs](docs/)

</div>

> **Why "Hadal"?** Hadal is the hadalpelagic zone — the deepest part of the ocean, below 6,000 m, named after Hades. No agent harness lives deeper in your stack than the one that runs your agents. Ours is a pufferfish: small, light, and it inflates when it needs to.

## Install

One line per platform. Binaries are built by CI for every release — Linux (x86_64 + ARM64), macOS (Apple Silicon + Intel), Windows (x86_64).

**Linux / macOS**
```bash
curl -fsSL https://raw.githubusercontent.com/okyssta/hadal/main/scripts/install.sh | sh
```

**Windows (PowerShell)**
```powershell
irm https://raw.githubusercontent.com/okyssta/hadal/main/scripts/install.ps1 | iex
```

The installer downloads the latest GitHub release for your OS/architecture, verifies its SHA-256, and puts `hadal` on your `PATH`. Prefer building from source?

```bash
git clone https://github.com/okyssta/hadal.git
cd hadal && cargo build --release
```

## Quick start

```bash
hadal                  # bare `hadal` opens the TUI
hadal auth deepseek    # store a key once (~/.hadal/auth.json, 0600)
hadal providers        # every known provider; ● = ready
hadal doctor           # check config, keys, database, workspace
hadal update           # install the latest release in place (also /update in the TUI)
```

The TUI checks for a newer release at startup and shows an update notice and a
status-bar badge; `/update` installs it, and `/update check` only checks.
Set `HADAL_NO_UPDATE_CHECK=1` to skip the startup check.

Inside the TUI: `/models` model picker · `/connect` add a provider key · `/goal` session goal · `/thinking` toggle reasoning blocks · `/update` install updates · Ctrl+P command palette · click the approval dropdown (Smart / Full Access / Always Ask).

Headless / one-shot:
```bash
hadal chat --provider commandcode --model deepseek/deepseek-v4.1-flash --query "fix the flaky test"
hadal orchestrate --prompt "review the open PR" --synthesize
```

## Providers — any subscription, any model

Hadal ships a **generated catalog of 313 providers and 3,544 models** (from [models.dev](https://models.dev), the same catalog OpenCode uses), covering OpenCode's, CommandCode's, and Pi's provider sets in one registry. Providers activate **on demand** the moment you have credentials — no config editing:

```bash
hadal auth groq                    # one key, stored once, 0600
hadal tui --provider groq          # immediately usable
hadal providers --filter deepseek  # browse everything
```

Credential resolution (everywhere): environment variable → `~/.hadal/auth.json` → token file → inline config. Wire formats: OpenAI-compatible chat completions, Anthropic Messages, Google Gemini, OpenAI Responses (ChatGPT/Codex subscriptions), plus 51 curated presets (OAuth refresh, local Ollama/vLLM/LM Studio, …). Switch live in the TUI with `/models` and `/providers` — no restart.

## Why it's fast

Speed in an agent harness is mostly *wasted tokens and wasted turns*. Hadal attacks both, by design:

- **A ~2k-token system prompt** — among the leanest of any mainstream harness (compare ~20k for feature-heavy agents). Every turn starts cheaper, and the prefix stays stable so provider prompt caches hit.
- **Append-only conversation prefix** — history is never rewritten mid-session except at explicit compaction, keeping cache hits high turn after turn.
- **Exact-match response cache** — identical requests (retries, reparted steps) return instantly with zero tokens.
- **Live telemetry in the TUI** — tokens in/out, cache-hit %, tok/s, and a context ring (used / window / compress-at %) so you can *see* waste the moment it happens.
- **Lean single binary** — one statics-linked Rust binary, no runtime, no GC pauses. Cold start to an interactive TUI is sub-second.
- **Harness-fit, not model size** — following the lesson of Hugging Face's harness-adapter research (same frozen model: +25 points and ~60% fewer tool calls from harness fit alone) and IBM's CUGA harness-config work (19% → 52.8% multihop success from config alone), Hadal keeps the tool surface tight, routes by quota, and lets you swap models per task without losing sessions.

> Honest claim: "fastest" here means fastest *loop* — fewest tokens and turns per solved task for a given model — not a universal benchmark crown. Benchmarks vary by model and task; measure on your own workload with `hadal chat` usage output and the built-in `/stats`.

## Features

- **TUI** (`hadal tui` / bare `hadal`) — Ratatui interface with streaming, collapsible thinking/tool blocks, slash-command autocomplete, model/provider/connect dialogs, command palette, live TPS + cache + context ring, clickable approval modes (Smart / Full Access / Always Ask)
- **CLI** — `hadal chat`, `hadal orchestrate`, `hadal auth`, `hadal providers`, `hadal doctor`, `hadal backup`, `hadal update`
- **Self-update** — `hadal update` (or `/update` in the TUI) checks the latest GitHub release, verifies its SHA-256 checksum, and replaces the binary in place; the TUI notifies you when a newer version exists
- **Tools** — shell, read/write/edit files, patch, search, HTTP fetch, web search, memory, skills (`SKILL.md` compatible), screen control (opt-in)
- **MCP host** — stdio + Streamable HTTP servers exposed as `mcp__<server>__<tool>`; Hermes and OpenClaw plugin sidecars
- **Memory & skills** — SQLite (WAL + FTS5), durable facts, autolearn, skill registry
- **Orchestration** — `hadal orchestrate` runs bot profiles concurrently with optional coordinator synthesis
- **Approvals & audit** — per-tool approval gates, full tool audit trail in SQLite, session export/search/fork/regenerate, durable turn ledger

## Project layout

| Path | What |
|---|---|
| `crates/hadal-core` | Agent loop, providers (313-provider catalog), tools, skills, MCP |
| `crates/hadal-store` | SQLite persistence |
| `crates/hadal-cli` | `hadal` binary: TUI, chat, orchestrate, auth, providers, doctor, update |
| `tools/gen_catalog.py` | Regenerates the provider catalog from models.dev |
| `scripts/` | `install.sh` / `install.ps1` (one-line), `package.sh` (release tarballs) |
| `docs/` | Architecture, providers, MCP, orchestration, backups, release process |

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Tests: `cargo test`. Catalog refresh: `python3 tools/gen_catalog.py`.

## License

Apache-2.0 — see [LICENSE](LICENSE).

---

<div align="center">🐡 <i>hadal.run — small fish, deep water, fast loop.</i></div>
