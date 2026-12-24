# MCP servers

Hadal is an MCP client. Tools are namespaced `mcp__<server>__<tool>` so two
servers can expose the same name.

## Adding a server in the app

`/mcp` lists the servers. "Add a server" takes one line, either a command
(`npx -y <package>`) or a URL, and names the server after it. From a server's
page you can switch it off, change it, set an environment variable or an access
token, reconnect or remove it. Changes apply at once. Variables are saved in
`config.toml`; access tokens go to a private file in `~/.hadal/mcp/`.

The TUI connects servers in the background, so tools from a slow one appear a
moment after startup; `/mcp` shows `connecting…` until then. `hadal chat` waits
for them.

The same servers can be written by hand:

## stdio

```toml
[mcp.echo]
command = "python3"
args = ["/opt/mcp/echo.py"]
timeout_secs = 60
```

Hadal spawns the child with the configured env, sends newline-delimited
JSON-RPC, drains stderr to tracing, and kills the child when Hadal exits.

## Streamable HTTP

```toml
[mcp.linear]
url = "https://mcp.linear.app/mcp"
auth_header = "authorization"
auth_prefix = "Bearer "
auth_env = "LINEAR_MCP_TOKEN"
timeout_secs = 60
```

- The client sends `initialize`, `notifications/initialized`, `tools/list` and
  `tools/call` over POST.
- It keeps the `Mcp-Session-Id` header returned by the server and sends it on
  later requests.
- Responses may be `application/json` or `text/event-stream`; the client reads
  the matching JSON-RPC response.
- `auth_env` names an environment variable; secrets do not belong in
  `config.toml`. An empty `auth_env` sends no auth header.

If `url` is set, `command` is ignored. A server that fails to initialize is
logged and skipped; one broken server does not stop the agent.

## Resources

After `tools/list`, the server is asked for `resources/list`. If it returns
resources, Hadal adds one read-only tool named
`mcp__<server>__read_resource` whose `uri` enum lists up to 20 resource URIs.
Calling it runs `resources/read` and returns text contents (or a byte-count
placeholder for binary blobs), capped at 64,000 characters.

This works over both stdio and Streamable HTTP.

## Prompts

After resources, the server is asked for `prompts/list`. If it returns prompts,
Hadal adds one read-only tool `mcp__<server>__get_prompt` with the first 20 prompt
names as an enum and an `arguments` object. Calling it runs `prompts/get` and
returns the rendered messages as `[role] text` blocks, capped at 64,000
characters.

This works over both stdio and Streamable HTTP.

## Roots

A stdio server may ask the client for filesystem roots with `roots/list`.
Configure the advertised roots per server:

```toml
[mcp.files]
command = "mcp-files"
roots = ["/srv/project", "/srv/shared"]
```

Absolute paths become `file://` URIs with spaces percent-encoded; values that
already contain `://` are passed through. Each root gets a name from its last
path segment. If `roots` is empty, Hadal answers with an empty list. There is no
`notifications/roots/list_changed`; roots are fixed for the life of the client.

## Authentication and OAuth

Static bearer auth reads `auth_env` first, then `auth_file` (mode `0600`). If
`refresh_url` is set, one HTTP 401 triggers a single refresh-token exchange and
a retry:

```toml
[mcp.linear]
url = "https://mcp.example.com/mcp"
auth_file = "~/.hadal/secrets/mcp-linear.token"
refresh_url = "https://auth.example.com/oauth/token"
client_id = "your-client-id"
refresh_token_file = "~/.hadal/secrets/mcp-linear.refresh"
# or: refresh_token_env = "MCP_LINEAR_REFRESH"
# optional: client_secret_env = "MCP_LINEAR_CLIENT_SECRET"
```

The response must be standard OAuth JSON with `access_token`; a rotated
`refresh_token` is written back. Access and refresh token files are rewritten
atomically with mode `0600`.

## Limits

- No OAuth discovery, protected-resource metadata, dynamic client registration,
  PKCE, device login or browser callback. Supply the token endpoint, client ID
  and tokens yourself.
- Refresh happens only after a 401 and retries once; there is no expiry
  pre-check or background refresh.
- MCP HTTP URLs are operator-configured and trusted; there is no SSRF filter or
  allowlist yet. Do not point Hadal at a URL an untrusted user controls.
- `roots/list` is implemented for stdio servers with operator-configured roots.
  Sampling, elicitation and other server-initiated requests are refused
  explicitly; the HTTP transport does not receive server-initiated requests.
- Resource support is read-only: no subscriptions, no binary extraction, no
  pagination past the first 20 resources.
- Prompt support has no pagination past 20 prompts, no image/audio prompt
  content, and no prompt change notifications.
- HTTP transport is covered by a local contract test, not a live third-party
  server.
