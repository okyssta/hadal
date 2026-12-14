# Hadal Architecture

This document describes the code that exists today. Planned work is marked **planned** and lives in `PLAN.md`.

## Crate boundaries

| Crate | Responsibility | Depends on |
|---|---|---|
| `hadal-core` | Config, canonical messages, provider trait + wire formats, agent loop, tools, skills, memory trait, MCP client, events, response cache | nothing in the workspace |
| `hadal-store` | SQLite schema, `ConversationStore` + `MemoryAccess` implementations, device tokens, KV | `hadal-core` |
| `hadal-gateway` | axum router, auth/pairing extractor, approval broker, event bus, WS handler, static PWA | core, store |
| `hadal-cli` | `hadal` binary: config wiring, commands, terminal rendering, CLI approver | core, store, gateway |

The dependency direction is one-way. Core defines traits; store and gateway implement them. Core never imports axum or rusqlite.

## Turn loop (`crates/hadal-core/src/agent.rs`)

`Agent::run_turn(session_id, text, events)`:

1. Acquires a per-session `tokio::sync::Mutex` from a `HashMap<Uuid, Arc<Mutex<()>>>` so concurrent prompts serialize without blocking other sessions.
2. Loads the session and history. Resolves the provider from the session's stored route.
3. On the first user turn, derives a title, persists a system message (identity, workspace, date, memory block, skills index), then appends the user message. The system message is stored, not rebuilt, so the provider prefix stays byte-stable.
4. Calls `maybe_compress` when `estimate_tokens > context_window × compress_at`. It summarizes everything except the system message and the last 10 messages with a separate provider call, stores the summary as a system message alongside the original system prompt, and compacts. If the threshold is at or below the system prompt itself it skips compaction rather than summarizing every turn. This is the only prefix mutation.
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

- **OpenAI-compatible** (`openai.rs`): `/chat/completions`, `stream: true`, optional `stream_options.include_usage`, tool-call deltas accumulated by index, reasoning fields (`reasoning_content`, `reasoning`), non-SSE JSON fallback.
- **Anthropic** (`anthropic.rs`): `/v1/messages`, system block, tool_use/tool_result conversion, `input_json_delta` assembly, cache breakpoints on system + last tool when `cache_hint`.
- **Gemini** (`gemini.rs`): `streamGenerateContent?alt=sse`, `systemInstruction`, `functionCall`/`functionResponse`, usage metadata.

Shared:

- `sse.rs` decodes bytes, handles CRLF, comments, multi-line data and arbitrary chunk splits (unit-tested).
- `send_with_retry` retries only before a stream is consumed: 429/5xx and transport errors, three attempts, exponential backoff.
- `catalog.rs` holds 51 presets, including ChatGPT/Codex (`responses`) and Claude OAuth (`anthropic` bearer); any custom compatible endpoint is a config entry. Native Bedrock/Vertex and automatic OAuth refresh are **planned** (M7).
- Keys are read from `api_key_env` (or a literal `api_key` for local servers). Config stores env names.

## Tools (`crates/hadal-core/src/tools/`)

```rust
trait Tool {
    fn spec(&self) -> ToolSpec;
    fn mutating(&self) -> bool;
    fn is_mutating_call(&self, args: &Value) -> bool;
    async fn execute(&self, ctx: &ToolCtx, args: Value) -> Result<ToolOutput>;
}
```

Built-ins: `shell`, `read_file`, `write_file`, `list_dir`, `search_files`, `http_fetch`, `memory_search`, `memory_write`, `skill_list`, `skill_view`.

Path safety: lexical normalization then canonicalization of the longest existing prefix; the result must start with the workspace or an allowed root. This rejects `..` and symlink escapes.

Shell safety: `sh -c` in the workspace, output cap, timeout, process group, denylist, and a conservative read-only classifier (single command, no metacharacters, known program) so `ls`/`git status` do not trigger approval while `rm` does.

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
- `devices(id, name, token_hash UNIQUE, created_at, last_seen_at)`
- `kv(key, value)` — environment id, future settings
- `plugins(id, kind, command, enabled, created_at)` — reserved for sidecar hosts

`ConversationStore` is the core trait: create/get/list sessions, list/append messages, title, summary, usage, delete, compact. `MemoryAccess` is search/write/recent.

**Known debt (M1):** compaction deletes and reinserts messages (it now preserves the system prompt and summary). The target model is session → window → immutable events with a compaction fork, so history is never destroyed and a bad summary can be re-derived.

## Gateway (`crates/hadal-gateway/src/`)

- `lib.rs`: `AppState`, `EventBus` (per-session broadcast), auth extractor, pairing code/token helpers, router, static assets, `.well-known`.
- `api.rs`: REST handlers.
- `ws.rs`: WebSocket command loop, per-subscription forwarder task, 30 s ping, origin check.
- `broker.rs`: approval waiters + early decisions, 300 s timeout → deny.

Auth:

- Loopback is trusted only when `trust_loopback` is true and `ConnectInfo` is a loopback address.
- Otherwise `Authorization: Bearer <token>` or `?token=` for WS. Tokens are 32 random bytes hex; only SHA-256 hashes are stored.
- Pairing code is normalized (dashes/case ignored), compared directly (constant-time is **planned**), and exchanged for a token.
- WS `Origin`, when present, must match `Host`.

## Web app (`apps/web/`)

One HTML file with embedded CSS/JS; no build step, no framework. It stores the token in `localStorage`, probes `/api/sessions` so loopback works without pairing, renders streamed text via `textContent`, and renders tool calls as collapsed `<details>` blocks plus approval cards. PWA manifest + service worker make it installable; the service worker never caches `/api/` or `/ws`.

## CLI (`crates/hadal-cli/src/main.rs`)

`init`, `serve`, `chat`, `doctor`, `version`. `serve` wires config → provider registry → store → skills → tool registry (+ MCP) → agent → gateway. `chat` uses the same core with a terminal approver; `--yes` swaps in auto-approval.

## Performance choices

- Stable system prompt; memory/skills injected once per session, not per turn.
- Exact-match response cache keyed by model + full message list + tool schemas; only tool-free outcomes are cached.
- Streaming decoder works on bytes and decodes only complete events.
- HTTP client pools connections and enables HTTP/2.
- SQLite WAL, NORMAL sync, prepared statements, small transactions.
- Per-session locks instead of a global lock.
- Lazy MCP: child processes start at boot but tools are only called on demand.

## Known limitations (tracked)

- No durable admission queue; a prompt accepted during a crash is lost (M1).
- Compaction rewrites rows (M1).
- No credential pools/OAuth (M7).
- No channels (M4), AG-UI (M5), native desktop/mobile (M2/M6).
- `http_fetch` has no SSRF policy yet (M3).
- Approval code comparison is not constant-time (M3).
- Shell children inherit the gateway environment (M3).
