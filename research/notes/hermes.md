# Hermes Agent → Hadal: Architecture Brief

Source: shallow clone at `/root/hadal/research/repos/hermes-agent` (~3.8M lines; `apps/` and `hermes_cli/` dominate). Claims cite the file read; unverified items listed at the end.

## 1. Agent core

`run_agent.py:214` `AIAgent(ClientLifecycleMixin, StreamDeliveryMixin, …)` is a facade over 14 mixins; `__init__` takes ~60 kwargs and forwards `locals()` to `agent/agent_init.py::init_agent`. Surface: `chat(message) -> str`, `run_conversation(user_message, system_message=None, conversation_history=None, task_id=None) -> {final_response, messages}`.

**Turn loop.** `run_conversation` takes a turn lease (`agent/turn_facade_lease.py`), then `agent/conversation_loop.py::_run_conversation_turn` loops while `api_call_count < max_iterations` and `iteration_budget.remaining > 0` (or one `_budget_grace_call`), running phases in order: `begin_iteration` → `prepare_iteration` → `assemble_api_request` → `run_preflight_gate` → `_run_api_retry_loop` → `normalize_model_response` → `run_tool_round` (if `assistant_message.tool_calls`) else `finish_text_response`. Each phase is a file (`agent/turn_preflight*`, `turn_request_assembly`, `turn_api_call`, `turn_tool_round`, `turn_overflow`, `turn_context_compaction`, `turn_recovery*`, `turn_finalizer`); `_LoopState` carries state and `_run_phase` returns `{action: continue|break|return, result}`.

**Budget.** `agent/iteration_budget.py::IterationBudget` — thread-safe `consume()`/`refund()` (`execute_code` iterations refunded); one per agent, subagents get `delegation.max_iterations` (default 50). `run_agent.py` declares `max_iterations: int = sys.maxsize` while `agent/AGENTS.md` says "default 500" — unreconciled.

**Messages.** OpenAI dicts `{"role": "system|user|assistant|tool"}`, reasoning in `assistant_msg["reasoning"]`, plus persistence-only keys (`api_content`, `codex_reasoning_items`, `display_kind`, `message_uid`) stripped before the wire by `agent/transports/chat_completions.py::_STRIP_MSG_KEYS`. Agent-level tools (`todo`, `memory`) bypass the registry via `agent/inline_tool_executors.py::INLINE_TOOL_EXECUTORS`.

**Prompt-caching invariants** (`agent/AGENTS.md`): the system prompt is byte-stable for the conversation's life (never rebuilt, never memory-reloaded mid-conversation); compression is the ONLY sanctioned context mutation; strict role alternation, so mid-conversation injection rides a **user message or tool result** (skill commands via `agent/skill_commands.py`; subdirectory `AGENTS.md` hints append to the tool result, `_MAX_HINT_CHARS = 32_000` in `agent/subdirectory_hints.py`); the one exception is `/steer`, a standalone user row after a tool result.

`agent/prompt_caching.py` builds the Anthropic layout: 4 `cache_control` breakpoints (static prefix, end of system, last 2 non-system messages), one TTL (`5m`/`1h`); `is_one_shot_request()` skips the write when nothing will read it back. Breaks are counted (`record_cache_break`).

**Compression.** `agent/context_compressor.py::ContextCompressor(model, threshold_percent=0.50, protect_first_n=3, protect_last_n=20, summary_target_ratio=0.20)`, hard cap `_MIN_CTX_TRIGGER_RATIO = 0.85`. Two layers: gateway hygiene at 85 %, agent compressor at 50 % (per-model overrides, auto-raise for Codex). Prune old tool results (no LLM) → pick boundaries → structured summary via the auxiliary model. `proactive_prune_min_result_chars=8000` and `proactive_prune_min_reclaim_tokens=4096` gate a committed prune (each commit is a cache boundary); micro-compaction is off by default for the same reason. `/compress` funnels all surfaces through `agent/conversation_compression_manual.py::compress_now`.

**Tools.** Importing `model_tools.py` triggers `discover_builtin_tools()`; `get_tool_definitions(toolsets…)` returns schemas; `handle_function_call(name, args, task_id, …) -> str` runs pre-hook → middleware → registry → post-hook, always JSON. `toolsets.py` holds one `TOOLSETS` dict (35 keys) plus `_HERMES_CORE_TOOLS` (41 names) inherited by every platform bundle. Tools self-register at import (`tools/registry.py:735`), 53 call sites:

```python
registry.register(name=..., toolset=..., schema=..., handler=..., check_fn=...,
                  requires_env=[...], override=False, scope=None, execution_timeout=None)
```

`check_fn` verdicts are TTL-cached per `hermes_home_key()`.

## 2. Provider abstraction

`providers/base.py::ProviderProfile` is declarative — "profiles describe behaviour; they do NOT own client construction, credential rotation, or streaming". Fields: `name, api_mode, aliases, env_vars, base_url, auth_type, supports_streaming, supports_prompt_cache_key, fixed_temperature, default_max_tokens, fallback_models, model_capabilities, default_aux_model, default_headers`. Hooks: `prepare_messages()`, `build_extra_body()`, `build_api_kwargs_extras() -> (extra_body, top_level_kwargs)`, `fetch_models()`, `supported_reasoning_efforts()`, `get_model_context_length()`, optional `auth_handler`, `refresh_credential`, `classify_api_error`.

Registry (`providers/__init__.py`): lazy, layered — bundled `plugins/model-providers/<name>/` → `$HERMES_HOME/plugins/model-providers/` → pip entry points `hermes_agent.plugins` → legacy `providers/<name>.py`. Last writer wins, so a user plugin replaces a bundled profile without touching the tree. A profile plugin is `plugin.yaml` (`name`, `kind: model-provider`, `version`) plus `__init__.py` ending in `register_provider(profile)`.

39 directories / 42 profiles (verified from `plugins/model-providers/*/__init__.py`): `anthropic, openai-codex, gemini, vertex, bedrock, azure-foundry, xai, deepseek, zai, kimi-coding, minimax(+cn, oauth), qwen-oauth, nous, openrouter, opencode-zen(+opencode-go), alibaba(+4 variants), alibaba-coding-plan(+cn), commandcode(+anthropic), meta-ai, deepinfra, fireworks, gmi, huggingface, kilocode, lmstudio, nebius-token-factory, novita, nvidia, ollama-cloud, router, solstice, stepfun, tencent-tokenhub, upstage, xiaomi, arcee, actual, ai-gateway, custom`.

`api_mode`: `chat_completions` (default), `anthropic_messages`, `codex_responses`, `bedrock_converse`, plus external ACP processes. Transports in `agent/transports/{chat_completions,anthropic,codex,bedrock,codex_app_server}.py`, each with `convert_*` / `build_kwargs()` / `normalize_response()` → `types.py::NormalizedResponse`.

**Streaming.** `agent/stream_delivery.py::StreamDeliveryMixin` owns single-writer stream ownership: `_claim_stream_writer() -> token`, `_stream_writer_is_current(token)`, so a superseded retry cannot interleave deltas. `agent/chat_completion_stream_monitor.py::StreamingWaitMonitor` adds heartbeat, stale-kill (`_STALE_ABANDON_KILLS = 3`) and an optional `agent.stream_max_lifetime` cap.

**Credential pools.** `agent/credential_pool.py::CredentialPool` over `PooledCredential` (`id, access_token, refresh_token, expires_at_ms, source, priority, last_status`). Strategies `fill_first` (default), `round_robin`, `random`, `least_used` (config `credential_pool_strategies.<provider>`). `exhausted` (TTL cooldown) vs `dead` (terminal OAuth failure), plus cross-process resync because refresh tokens are single-use — `_sync_anthropic_entry_from_credentials_file` adopts a peer's newer pair rather than replaying a consumed token.

**Auth.** `hermes_cli/auth.py`; `~/.hermes/auth.json` behind a cross-process flock with atomic 0o600 writes. `auth_type` ∈ `api_key | oauth_device_code | oauth_external | external_process | aws_sdk | vertex | plugin-defined`. Flows: `auth_nous`, `auth_codex`, `auth_xai`, `auth_qwen`, `auth_minimax`, `auth_openrouter`; PKCE helper `hermes_cli/auth_oauth_pkce_plugin.py`.

## 3. Extension surfaces

**Plugins.** `hermes_cli/plugins_manifest.py::PluginManifest` models `plugin.yaml` v1/v2 (and portable `plugin.json`): `name, version, kind, key, requires_env, requires_hermes, capabilities, manifest_version, api_version, requires_plugins, config_schema, provides_locales`. `kind` ∈ `standalone | backend | exclusive | platform`; model/memory providers, context engines and image-gen have their own discovery paths instead of `kind` values in the general scanner.

Discovery (`plugins/AGENTS.md`): general `plugins/<name>/`, `~/.hermes/plugins/`, `./.hermes/plugins/` (opt-in), pip entry points — `PluginManager`, later-wins. Memory providers resolve bundled-first; model providers are lazy via `providers/__init__.py`.

API is one `ctx` (`hermes_cli/plugins_context.py`): `register_tool, register_hook, register_cli_command, register_command, register_memory_provider, register_context_engine, register_platform, register_auxiliary_task, register_system_prompt_section, register_locale_dir, emit, subscribe, llm, spawn_task, get_config/set_config, on_unload`. Hooks (`hermes_cli/plugins_dispatch.py:43`): `pre_tool_call, post_tool_call, transform_tool_result, transform_llm_output, pre_llm_call, post_llm_call, pre_api_request, post_api_request, api_request_error, pre_auxiliary_call, post_auxiliary_call, on_session_start, on_session_end, subagent_start`. Only `pre_tool_call` is fail-closed; the rest are bounded by `plugins.hook_callback_timeout` and abandoned.

Two transferable ideas: `plugins.isolation: host` runs non-bundled plugins in a per-profile child over a framed JSON wire (`hermes_cli/plugin_host*.py`), and `scripts/boundary_lint.py` fails CI when a bundled plugin imports a core name absent from `hermes_cli/data/plugin_api.json`.

**Skills.** `SKILL.md` + YAML frontmatter: `name, description, version, author, license, platforms, metadata.hermes.{tags, category, related_skills, config}`. Hard rules: description ≤ 60 chars (`agent/skill_utils.py::SKILL_PROMPT_DESC_LIMIT`), platform gate audited against real imports, native tools named in backticks. Discovery is tiered (`get_skill_search_roots`): `TIER_PROJECT` → `TIER_LOCAL` (`$HERMES_HOME/skills`) → `TIER_EXTERNAL`. The listing (name + category + 60-char description) is rendered into the system prompt at session start by `agent/prompt_builder.py::_render_skills_index`, cached per `(home, manifest)`. `skill_view(name, file_path=None)` (`tools/skills_tool.py:613`) loads the full body on demand. 44 bundled, 141 optional. `agent/curator.py` archives stale agent-created skills.

**MCP.** Declared in `config.yaml` under `mcp_servers:`; `tools/mcp_tool_config.py::_load_mcp_config()` interpolates `${VAR}` from `.env`, filters "exfiltration-shaped" configs. Transport inferred: `command`/`env`/`cwd` → stdio, `url`/`headers` → streamable HTTP (`tools/mcp_tool_transport.py`). OAuth in `tools/mcp_oauth{,_device,_manager,_provider}.py`; stdio children get a filtered env ("no secrets") and the served profile's `HERMES_HOME`.

**Progressive tool disclosure** (`tools/tool_search.py`) is the most transferable idea: when any tool is deferrable, the model-visible array is replaced by three bridge tools `tool_search` / `tool_describe` / `tool_call`; the catalog rebuilds from live defs every assembly (deliberately stateless), the listing budget is a % of context, and bridge calls route back through `handle_function_call` so hooks and guardrails see the real tool name.

## 4. Gateway + messaging

`gateway/run.py` facade; phases in `run_*.py`, sessions in `session*.py`, slash handlers in `slash_commands_*.py`, authz in `authz_mixin.py`. Adapters subclass `gateway/platforms/base.py::BasePlatformAdapter(ABC)` implementing `connect(is_reconnect=False)`, `disconnect()`, `send(chat_id, content, reply_to, metadata) -> SendResult`, `get_chat_info(chat_id)`. Inbound normalizes to `gateway/platforms/event.py::MessageEvent(text, message_type, user_id, source: SessionSource, message_id, …)`.

26 platform plugin dirs (`plugins/platforms/`): `a2a, bluebubbles, buzz, dingtalk, discord, email, feishu, google_chat, irc, line, matrix, mattermost, ntfy, photon, qqbot, raft, signal, simplex, slack, sms, teams, telegram, wecom, weixin, whatsapp, whatsapp_cloud`, plus core adapters (`api_server`, `webhook`, `local`). Registry: `gateway/platform_registry.py::PlatformEntry(name, label, adapter_factory, check_fn, validate_config, ensure_deps_fn)` — passive dependency probe vs active installer deliberately split.

**Session routing** is one pure function, `gateway/session.py::build_session_key(source, group_sessions_per_user=True, thread_sessions_per_user=False, profile=None)`:
`<ns>:<platform>:<chat_type>[:<scope_id>][:<chat_id>][:<thread_id>][:<user>]`, `ns = agent:<profile>` (`agent:main` special-cased). DMs isolate per `chat_id` (fallback sender id); groups add the participant only when configured; threads shared unless `thread_sessions_per_user`. `SessionSource` carries `platform, chat_id, chat_type, user_id, thread_id, scope_id, profile, delivered_via_upstream_relay` (wire-invisible trust flag).

**Auth.** Static allowlists (`{PLATFORM}_ALLOWED_USERS`, `_ALLOW_ALL_USERS`, `TELEGRAM_GROUP_ALLOWED_USERS`); DM pairing (`gateway/pairing.py`: 8 chars from a 32-char unambiguous alphabet, 1 h TTL, 3 pending/platform, 1 request/10 min, lockout after 5 failures, codes never logged); per-adapter token locks (`acquire_scoped_lock()` in `connect()`). Under `gateway.multiplex_profiles` every gate read goes through `gateway.platforms._shared.get_scoped_secret` / `platform_gate_env`; a scoped miss returns the default, never `os.environ`.

**Relay + desktop surfaces.** `gateway/relay/` is a WebSocket transport whose upgrade bearer is `base64url(f"{payload}:{exp}:{sig}")` with HMAC-SHA256 (`relay/auth.py::make_upgrade_token`), 300 s TTL. For `draft_stream_is_message` adapters the stream IS the message: frames prefix-stable, the consumer declares the final via `finish(final_text)`, interim sends tag `metadata["_interim_send"]`, reconciliation edits rather than re-sends. `tui_gateway` backs TUI, Desktop and dashboard `/chat`: newline-delimited JSON-RPC over WebSocket (`/api/ws`) or stdio — client→server methods, server→client *requests* (`approval`, `clarify`, `sudo`, `secret`, `vault.*`), `event` notifications. The wire is Pydantic `Params`/`Result`/`Payload` under `tui_gateway/contracts/`, generated into TypeScript (`apps/shared/src/gateway-contract.generated.ts`) by `scripts/gen_gateway_contracts.py`; `register_method` refuses an undeclared name at import. `hermes serve` exposes HTTP/WS on port 9119 (`hermes_cli/web_server.py:1417`), 35 routers under `hermes_cli/web_routers/`.

## 5. Persistence

`hermes_state.py` facade + siblings; SQLite `state.db` under `HERMES_HOME`, WAL, with explicit guards against the SQLite WAL-reset corruption bug (`hermes_state_wal.py`, `hermes_state_dbfile.py`). 17 tables (`hermes_state_common.py::SCHEMA_SQL`): `sessions`, `messages`, `system_prompts`, `session_model_usage`, `session_admissions`, `session_turn_leases`, `worker_executions`, `worker_receipts`, `async_delegations`, `compression_locks`, `gateway_routing`, `runtime_epoch`, `state_meta`, plus hygiene/heartbeat tables.

`sessions`: `id, source, session_key, chat_id, origin_json, model, model_config, system_prompt(_hash), parent_session_id, started/ended_at, message_count, tool_call_count, *_tokens, cwd, git_branch, billing_*, estimated_cost_usd, title, api_call_count, compression_failure_cooldown_until, profile_name, transport_profile, archived/pinned/hidden, transcript_revision`. `messages`: `id, session_id, role, content, tool_call_id, tool_calls, tool_name, timestamp, token_count, finish_reason, reasoning(+_content,_details), codex_reasoning_items, platform_message_id, _compressed_summary, active, compacted, api_content, display_kind, display_metadata, message_uid`. The `content` / `api_content` split is deliberate: what the user sees can differ from what the model was sent without rewriting history.

`session_admissions` is a durable inbound FIFO (`intent ∈ queue|steer|redirect`, `status ∈ queued|started|unknown|terminal`, unique on `(principal_id, target_session_id, request_id)`) — replay-safe turn admission, the part most agents get wrong.

**FTS.** `messages_fts` (fts5, external content `messages`, columns `content, tool_name, tool_calls`) plus `messages_fts_trigram` (`tokenize='trigram'`); six triggers keep both in sync. `hermes_state_search.py::search_messages` sanitizes MATCH input, emits `snippet(...)`, falls back to a `LIKE` boolean scan on tokenizer misses. `tools/session_search_tool.py` adds lineage resolution, time windows, compaction-summary awareness.

**Memory.** Built-in store is files: `MEMORY.md` (2200 chars) and `USER.md` (1375 chars) under `get_memory_dir()`, entries joined by `"\n§\n"`, injection-scanned on write, drift-guarded on load (`tools/memory_tool_store.py`). Tool surface: `add|replace|remove|patch|batch` over `target=memory|user`. External providers implement `agent/memory_provider.py::MemoryProvider` (`name, is_available, initialize, system_prompt_block, prefetch, sync_turn, get_tool_schemas, handle_tool_call, shutdown, on_session_end, on_pre_compress`), orchestrated by `agent/memory_manager.py`; one external provider at a time (`memory.provider`); background work goes through `spawn_context_thread` so contextvars (profile + secret scope) travel.

## 6. CLI / desktop stack & packaging

- Entry points (`pyproject.toml:592`): `hermes = hermes_cli.main:main`, `hermes-agent = agent.legacy_cli:main`, `hermes-acp = acp_adapter.entry:main`. Python `>=3.11,<3.15`.
- CLI: `cli.py::HermesCLI` + `hermes_cli/cli_*_mixin.py`; Rich renders, prompt_toolkit reads input. `hermes_cli/commands.py::COMMAND_REGISTRY` is the single slash-command source for CLI, gateway, TUI and the Telegram menu, dispatched via `_SLASH_DISPATCH` with a `_handle_<name>_command` fallback — no elif ladder.
- TUI `ui-tui/` (Ink/Node) and Desktop `apps/desktop/` (Electron main + Vite/React, `electron-builder`, `pnpm payload` staging a bundled Python agent via `scripts/bundles/stage.py`) speak the same JSON-RPC gateway.
- Dashboard `web/` embeds the TUI over a PTY; docs `website/` (Docusaurus). pnpm workspace (`apps/*`, `ui-tui`, `web`, `tests-js`), pnpm pinned via `pm/lock.json`, `minimumReleaseAge: 20160`; Python deps exact-pinned (`==X.Y.Z`), `uv.lock`, `hermes pm`. Docker is multi-stage Debian trixie with a custom SQLite build (Debian 13's 3.46.1 carries the WAL-reset corruption bug).

## 7. Copy / avoid

**Copy**
1. Prompt caching as an architectural invariant plus telemetry on every break — it forces the "inject as user message or tool result" discipline.
2. Provider as declarative data: one `ProviderProfile` read by auth, transport, model listing and routing; a new provider is a data file, not a branch.
3. Failure taxonomy: `agent/error_classifier.py::FailoverReason` (30 values: auth, billing, rate_limit, upstream_blocked, overloaded, timeout, context/payload overflow, image limits, model_not_found, policy blocks, entitlement, incomplete_response, format_error, role_alternation, invalid replay, reasoning_mandatory, unknown), each with its own recovery. Retries: `agent.api_max_retries` (default 3), jittered backoff (`agent/retry_utils.py`), `Retry-After` honoured.
4. Durable admission FIFO + turn leases — restart-safe queue, steer, redirect.
5. Progressive tool disclosure — the tool array is the largest fixed per-call cost.
6. Manifest + `ctx` + boundary lint: a published API list checked in CI beats a `PLUGIN_API_VERSION` integer.
7. Append-only transcript with `content` vs `api_content`.

**Avoid**
1. Facade+siblings to extremes: `agent/` is 423 files / 153k lines; one turn spans ~25 sibling modules via a phase dict.
2. A ~60-keyword constructor (`init_agent(**locals())`) — use a typed builder.
3. Process-global mutable state (`model_tools._last_resolved_tool_names`, `_REGISTRATION_TARGET`, monkeypatched seams) — pass explicit context instead.
4. A synchronous loop with threading workarounds (`_run_async`, `spawn_context_thread`) — one async runtime with scoped state.
5. Profile multiplexing bolted on later (scoping threads through every gateway/RPC file) — decide multi-tenant scoping up front or forbid it.
6. In-tree third-party plugins (their policy is catalog + 40-hex SHA pin; copy the policy, not 300 plugin files).

**Unverified:** exact `max_iterations` default (docs 500, signature `sys.maxsize`); `hermes serve` route→router wiring (filenames read, includes not); desktop update-feed (`apps/desktop/update-feed.cjs` unread); exact platform count (root `AGENTS.md` says "~20"; tree has 26 plugin dirs plus 3 core adapters).
