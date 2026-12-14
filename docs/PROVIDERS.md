# Providers

## Fallback routes

`[agent] fallback_models` is an ordered list of `provider:model` (or
`provider/model`) routes. If the session's provider fails **before emitting any
text or reasoning**, Hadal tries the next route for that step and does not cache
the fallback answer under the primary route. If a provider fails after output
has streamed, the partial answer is kept and the turn errors instead of mixing
two answers. A fallback is not a retry of tool effects; tool calls only run after
a provider returns a complete outcome.

```toml
[agent]
default_model = "openai:gpt-4.1-mini"
fallback_models = ["anthropic:claude-sonnet-4-5", "local:qwen3:8b"]
```

A live check used `broken/mock-1` pointing at a closed port and
`fallback_models = ["mock/mock-1"]`; the turn returned the mock provider's reply,
not a provider error.

Hadal talks to providers through one canonical message format. A provider is a
TOML table under `[providers.<id>]`; the id becomes the routing prefix
(`provider/model`). Keys are read from `api_key_env` (preferred) or `api_key`;
they are never written to logs.

## Catalog

`hadal init` writes all 51 presets into a new `config.toml`. `GET /api/providers`
returns the same catalog under `presets`, including the wire `kind`, base URL and
model list. Presets are starting points: edit the table or add a new one.

| Group | Presets |
|---|---|
| First-party APIs | `openai`, `anthropic`, `google`, `openai-responses`, `azure-openai` |
| Subscriptions | `openai-codex` (ChatGPT), `claude-oauth` (Claude Pro/Max) |
| Aggregators / gateways | `openrouter`, `ai-gateway`, `kilocode`, `gmi`, `arcee`, `nous`, `github`, `huggingface`, `nvidia`, `novita` |
| Coding plans | `opencode-zen`, `opencode-go`, `commandcode`, `commandcode-anthropic`, `kimi-coding`, `qwen-oauth`, `alibaba`, `alibaba-coding-plan`, `alibaba-coding-plan-cn`, `xiaomi` |
| Direct model hosts | `deepseek`, `xai`, `mistral`, `groq`, `together`, `fireworks`, `perplexity`, `cerebras`, `sambanova`, `nebius`, `hyperbolic`, `deepinfra`, `stepfun`, `upstage`, `zai`, `kimi`, `minimax`, `qwen`, `tencent-tokenhub`, `nebius-token-factory`, `ollama-cloud` |
| Local | `ollama`, `lmstudio`, `vllm` |

The exact list is in `crates/hadal-core/src/provider/catalog.rs`; the API response
is authoritative at runtime.

## Wire kinds

- `openai` — OpenAI Chat Completions (the default for most compatible hosts).
- `anthropic` — Anthropic Messages.
- `gemini` — Google Generative Language.
- `responses` — OpenAI Responses API. Used by `openai-responses` and
  `openai-codex`, and required for Responses-only features such as Codex models.

`responses` streams `response.output_text.delta`,
`response.function_call_arguments.delta` and `response.completed`, converts
function calls to Hadal tools, and supports the non-streaming JSON fallback.

## ChatGPT subscription (`openai-codex`)

The preset points at `https://chatgpt.com/backend-api/codex`, uses
`CHATGPT_ACCESS_TOKEN`, and defaults to `gpt-5.2-codex`.

1. Sign in with the Codex client once (`codex login`).
2. Copy `tokens.access_token` from `~/.codex/auth.json` into an environment
   variable; do not put it in `config.toml`.
3. Start a chat with `hadal chat --provider openai-codex`.

```toml
[providers.openai-codex]
kind = "responses"
base_url = "https://chatgpt.com/backend-api/codex"
api_key_env = "CHATGPT_ACCESS_TOKEN"
default_model = "gpt-5.2-codex"
models = ["gpt-5.2-codex", "gpt-5.1-codex", "gpt-5.1-codex-mini"]
```

Hadal reads `chatgpt-account-id` from the token's
`https://api.openai.com/auth.chatgpt_account_id` claim when it is present. If
your token does not carry it, add it under `headers`:

```toml
[providers.openai-codex.headers]
chatgpt-account-id = "acc_..."
```

Hadal sends `originator: hadal` and `OpenAI-Beta: responses=experimental` on
`chatgpt.com` endpoints and lets `headers` override them.

### Storing tokens without environment variables

`hadal auth` writes a token to `<home>/secrets/<provider>.token` with mode `0600`
and points the provider's `api_key_file` at it. It never prints the token.

```bash
hadal auth set openai-codex --token-env CHATGPT_ACCESS_TOKEN
# or pipe it (stdin is not echoed by Hadal)
printf '%s\n' "$TOKEN" | hadal auth set claude-oauth
```

`api_key_env` still wins over `api_key_file`; clear it if you want the file to be
authoritative. The `secrets/` directory is created with mode `0700`.

**OAuth refresh is generic but opt-in.** If `refresh_url` is set, the provider
wrapper catches one HTTP 401, exchanges the refresh token, rewrites the access
token file and retries the request once. Configure it like this:

```toml
[providers.openai-codex]
api_key_file = "~/.hadal/secrets/openai-codex.token"
refresh_url = "https://auth.example.com/oauth/token"
client_id = "your-oauth-client-id"
refresh_token_file = "~/.hadal/secrets/openai-codex.refresh"
# or: refresh_token_env = "OPENAI_REFRESH_TOKEN"
# optional: client_secret_env = "OPENAI_OAUTH_CLIENT_SECRET"
```

The response must be standard OAuth JSON with `access_token`; a rotated
`refresh_token` is written back if present. Endpoints and client IDs are
provider-specific and are not shipped in presets. There is no expiry pre-check,
device login, PKCE flow or background refresh: the first request after expiry
pays the refresh round-trip, and a failed refresh surfaces as an error.

## Claude subscription (`claude-oauth`)

The preset uses Anthropic's Messages API with a bearer token and the OAuth beta
header. Create a token with the Claude CLI (`claude setup-token`) and export it:

```bash
export ANTHROPIC_OAUTH_TOKEN=sk-ant-oat...
hadal chat --provider claude-oauth
```

```toml
[providers.claude-oauth]
kind = "anthropic"
base_url = "https://api.anthropic.com"
api_key_env = "ANTHROPIC_OAUTH_TOKEN"
api_key_header = "authorization"
default_model = "claude-sonnet-4-5"
[providers.claude-oauth.headers]
anthropic-beta = "oauth-2025-04-20,claude-code-20250219"
```

Anthropic API keys keep using `x-api-key`; `api_key_header = "authorization"`
switches to `Authorization: Bearer`, which is what subscription tokens require.
To refresh a Claude subscription token automatically, add `refresh_url`,
`client_id` and `refresh_token_file` or `refresh_token_env` as shown above. The
preset does not embed Anthropic's OAuth client credentials.

## OpenCode, CommandCode and coding plans

These are ordinary OpenAI-compatible (or Anthropic-compatible) endpoints; the
presets carry the base URL, default model and key variable:

```toml
[providers.opencode-zen]
kind = "openai"
base_url = "https://opencode.ai/zen/v1"
api_key_env = "OPENCODE_ZEN_API_KEY"
default_model = "kimi-k2.5"

[providers.commandcode]
kind = "openai"
base_url = "https://api.commandcode.ai/provider/v1"
api_key_env = "COMMANDCODE_API_KEY"
default_model = "deepseek/deepseek-v4-pro"
```

`commandcode-anthropic` is the same endpoint over the Anthropic wire with
`api_key_header = "authorization"`. `qwen-oauth` accepts a Qwen portal token
statically; it does not refresh it.

Run `hadal doctor` to see which configured providers have a credential. A
provider with no key is reported, not hidden.

## Choosing a model per session

`POST /api/sessions` accepts `provider` and `model`, and
`PATCH /api/sessions/{id}` changes the route for the next turn:

```bash
curl -X PATCH http://127.0.0.1:8788/api/sessions/$ID \
  -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' \
  -d '{"provider":"openrouter","model":"anthropic/claude-sonnet-4.5"}'
```

The web topbar model pill lists every configured provider and its models. A
bot session still starts on the bot's route; changing the pill afterward wins
for that session. Unknown or disabled providers are rejected with `400`, and a
model without a provider is rejected. A running turn keeps the route it started
with.

`GET /api/providers/{id}/models` asks the upstream models endpoint and returns
`{"models":[…],"source":"live"}`; if discovery fails it returns the configured
list with `source:"static"` and an `error`. The Settings **Models** action shows
the same list. Static lists remain authoritative for routing when a provider
does not expose `/models`.

## Adding a provider

```toml
[providers.myhost]
kind = "openai"                 # openai | anthropic | gemini | responses
base_url = "https://api.example.com/v1"
api_key_env = "MYHOST_API_KEY"  # preferred
# api_key = "..."              # supported but discouraged
default_model = "my-model"
models = ["my-model", "my-model-mini"]
enabled = true
```

Then route with `agent.default_model = "myhost/my-model"` or
`hadal chat --provider myhost`. Non-standard auth headers go in
`api_key_header` (for a single key header) or `[providers.myhost.headers]`.
Query-string auth goes in `[providers.myhost.query]`.
