# Hadal Architecture

Hadal is a single Rust binary with a terminal UI and CLI. This document
describes the code that exists today.

## Crate boundaries

| Crate | Responsibility | Depends on |
|---|---|---|
| `hadal-core` | Config, canonical messages, provider trait + wire formats, agent loop, tools, skills, memory trait, MCP client, events, response cache | nothing in the workspace |
| `hadal-store` | SQLite schema, `ConversationStore` + `MemoryAccess` implementations, KV | `hadal-core` |
| `hadal-cli` | `hadal` binary: config wiring, commands, TUI, terminal rendering, CLI approver | core, store |

The dependency direction is one-way. Core defines traits; store implements
them. Core never imports rusqlite.

## Turn loop (`crates/hadal-core/src/agent.rs`)

`Agent::run_turn(session_id, text, events)`:

1. Acquires a per-session `tokio::sync::Mutex` from a `HashMap<Uuid, Arc<Mutex<()>>>` so concurrent prompts serialize without blocking other sessions.
2. Loads the session and history. Resolves the provider from the session's stored route.
3. On the first user turn, derives a title, persists a system message (identity, workspace, date, memory block, skills index), then appends the user message. The system message is stored, not rebuilt, so the provider prefix stays byte-stable.
4. Before every model call, compacts when the prompt is over `context_window × compress_at`, going by the provider's last token count plus an estimate of what was added since. It summarizes everything except the system message, the message being answered and the last 10 messages with a separate provider call, stores the summary as a system message alongside the original system prompt, and compacts. If the threshold is at or below the system prompt itself it skips compaction rather than summarizing every turn. This is the only prefix mutation.
5. Loops up to `max_steps`:
   - Builds `ChatRequest` (model, history, all tool specs, temperature, max tokens, `cache_hint`).
   - Checks the exact-match response cache. On a miss, streams through the provider; text deltas are forwarded to the broadcast bus while the provider assembles tool calls.
   - Persists the assistant message (content + tool calls) before executing tools, so a crash never loses the model's intent.
   - For each tool call: parse JSON arguments, emit `tool_call`, apply approval policy, execute, persist a `tool` message, emit `tool_result`.
   - Stops when the assistant returns no tool calls.
6. Emits `turn_finished` with accumulated usage, duration and steps.

### Invariants

- **Append-only prefix.** History grows; only compaction changes it.
- **Persist before act.** Assistant tool calls are written before tools run.
- **Every effect is an event.** Tool call/result, approval, usage and finish are on the bus.
- **No fabricated results.** The system prompt requires tool evidence; the UI renders tool output separately from model prose.
- **One writer per session.** The lock is held for the whole turn, including approvals.

### Error policy

Provider errors propagate as `HadalError::Provider` / `Upstream`; the turn emits `error` and returns. Tool errors become a `tool` message with `is_error` and are fed back to the model, so it can recover. A missing tool, invalid JSON arguments and approval denial are all tool results, not aborts.

## Providers (`crates/hadal-core/src/provider/`)

`Provider` is a narrow async trait:

```rust
async fn stream_chat(&self, req: ChatRequest, tx: Sender<ProviderEvent>) -> Result<ChatOutcome>;
```

- **OpenAI-compatible** (`openai.rs`): `/chat/completions`, `stream: true`, optional `stream_options.include_usage`, tool-call deltas accumulated by index, reasoning fields (`reasoning_content`, `reasoning`; sent back to DeepSeek and Kimi), non-SSE JSON fallback.
- **Anthropic** (`anthropic.rs`): `/v1/messages`, system block, tool_use/tool_result conversion, `input_json_delta` assembly, cache breakpoints on system, last tool and last message when `cache_hint`. Claude 4.6+ gets adaptive thinking with `output_config.effort`; older models get a thinking budget. Signed thinking blocks are replayed within the turn.
- **Gemini** (`gemini.rs`): `streamGenerateContent?alt=sse`, `systemInstruction`, `functionCall`/`functionResponse`, tool schemas in `parametersJsonSchema`, thought signatures replayed within the turn, usage metadata.
- **OpenAI Responses** (`responses.rs`): `/responses` streaming for ChatGPT/Codex subscription endpoints.

Shared:

- `sse.rs` decodes bytes, handles CRLF, comments, multi-line data and arbitrary chunk splits (unit-tested).
- `send_with_retry` retries only before a stream is consumed: 429/5xx and transport errors, three attempts, exponential backoff.
- `catalog.rs` and `catalog_data.rs` hold the generated provider catalog plus curated presets; any custom compatible endpoint is a config entry.
- Keys are read from `api_key_env`, `~/.hadal/auth.json`, a token file, or a literal `api_key` for local servers.

## Tools (`crates/hadal-core/src/tools/`)

```rust
trait Tool {
    fn spec(&self) -> ToolSpec;
    fn mutating(&self) -> bool;
    fn is_mutating_call(&self, args: &Value) -> bool;
    async fn execute(&self, ctx: &ToolCtx, args: Value) -> Result<ToolOutput>;
}
```

Built-ins: `shell`, `read_file`, `write_file`, `edit_file`, `apply_patch`,
`list_dir`, `search_files`, `http_fetch`, `web_search`, `memory_search`,
`memory_write`, `skill_list`, `skill_view`, screen tools, plus MCP, Hermes,
OpenClaw and AG-UI client tools when configured.

Path safety: lexical normalization then canonicalization of the longest existing prefix; the result must start with the workspace or an allowed root. This rejects `..` and symlink escapes.

Shell safety: `sh -c` in the workspace, output cap, timeout, process group, denylist, and a conservative read-only classifier (single command, no metacharacters, known program named without a path, no flag or argument that writes or runs something) so `ls`/`git status` do not trigger approval while `rm`, `find -delete` and `env rm` do. A read-only command also asks when it would dump the environment (`env`, `printenv`) or read outside the workspace and allowed roots. This is a check on the command text, not a sandbox. `tools.shell_enabled` and `tools.http_enabled` remove `shell` and `http_fetch` from the model's tool list.

`ToolCtx` carries workspace, roots, limits, HTTP client and optional memory/skills services. It is cloned per agent, cheap.

## MCP host (`crates/hadal-core/src/mcp.rs`)

- Spawns `command args` as a child with piped stdio; drains stderr to tracing.
- Streamable HTTP servers are connected over POST JSON-RPC, keeping the server's
  `Mcp-Session-Id` and accepting JSON or SSE responses.
- Newline-delimited JSON-RPC 2.0: `initialize` → `notifications/initialized` → `tools/list`.
- Background reader routes responses to `oneshot` waiters by id and answers server-initiated requests with "not supported".
- `tools/call` flattens text/image/resource content into a string and preserves `isError`.
- Tools are namespaced `mcp__<server>__<tool>`; names are sanitized to `[A-Za-z0-9_-]`.
- One broken server is logged and skipped; startup never fails because of a plugin.

## Persistence (`crates/hadal-store/src/lib.rs`)

SQLite, WAL, `synchronous=NORMAL`, foreign keys, 5 s busy timeout. All access goes through a `Mutex<Connection>` inside `spawn_blocking`; no guard crosses an await.

Tables:

- `sessions(id, title, provider, model, created_at, updated_at, summary, total_input_tokens, total_output_tokens)`
- `messages(seq, id, session_id, role, content, tool_calls JSON, tool_call_id, name, created_at)`
- `memories(id, content, tags JSON, created_at, updated_at)`
- `memories_fts(id UNINDEXED, content, tags)` — FTS5, porter/unicode61; LIKE fallback if FTS5 is unavailable
- `messages_fts(id, session_id, content)` — searchable transcript
- `kv(key, value)` — settings and future reservations
- `plugins(id, kind, command, enabled, created_at)` — reserved for sidecar hosts

`ConversationStore` is the core trait: create/get/list sessions, list/append messages, title, summary, usage, delete, compact. `MemoryAccess` is search/write/recent.

**Known debt:** compaction deletes and reinserts messages (it preserves the system prompt and summary). The target model is session → window → immutable events with a compaction fork, so history is never destroyed and a bad summary can be re-derived.

## CLI and TUI (`crates/hadal-cli/src/`)

- `main.rs`: `init`, `chat`, `tui`, `orchestrate`, `auth`, `backup`, `providers`, `doctor`, `update`, `version`. It wires config → provider registry → store → skills → tool registry (+ MCP, plugins) → agent. `chat` and `orchestrate` use a terminal approver; `--yes` swaps in auto-approval. Bare `hadal` opens the TUI.
- `update.rs`: `hadal update` / TUI `/update`. Polls the GitHub latest-release API (override with `HADAL_UPDATE_API`, optional `GITHUB_TOKEN`/`GH_TOKEN` for rate limits), selects the asset for the current platform, verifies the `.sha256` asset, unpacks tar.gz or zip in-process, and atomically swaps the executable. Startup checks are disabled with `HADAL_NO_UPDATE_CHECK=1`. The current process keeps running the old code until restarted.
- `tui.rs`: Ratatui interface with streaming, collapsible thinking/tool blocks, slash-command autocomplete, `/models`, `/connect`, `/goal`, `/thinking`, `/settings`, command palette, live cache/TPS/context bar and clickable approval modes. `tui/work.rs` words the moving line of a running turn and the one-line summary its steps fold into.

## Performance choices

- Stable system prompt; memory/skills injected once per session, not per turn.
- Exact-match response cache keyed by model + full message list + tool schemas; only tool-free outcomes are cached.
- Streaming decoder works on bytes and decodes only complete events.
- HTTP client pools connections and enables HTTP/2.
- SQLite WAL, NORMAL sync, prepared statements, small transactions.
- Per-session locks instead of a global lock.
- Lazy MCP: child processes start at boot but tools are only called on demand.

## Known limitations

- No durable admission queue; a prompt accepted during a crash is lost.
- Compaction rewrites rows.
- No credential pools or proactive OAuth refresh beyond one retry on 401.
- `http_fetch` has no SSRF policy yet.
- Shell children inherit the CLI environment.
