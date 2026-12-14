# Security policy

## Reporting a vulnerability

Do not open a public issue for a vulnerability. Report it privately to the
maintainer through GitHub's private vulnerability reporting on this repository
(Security → Report a vulnerability), or by direct message to `@okyssta`.

Include the affected version, a minimal reproduction, and whether the gateway
is exposed beyond loopback. Do not include live provider keys, device tokens or
pairing codes.

## Supported versions

Security fixes target the latest `main` and the latest tagged release. This is
a Phase 0 project; older tags are not maintained.

## Trust boundaries

- The gateway is the trust boundary. A device token or loopback trust grants
  full API access, including tool execution under the configured approval mode.
- Approval mode `auto` is an operator decision to let the agent act without a
  prompt. Use `ask` for tools that can write or execute.
- MCP servers, Hermes Python plugins and OpenClaw Node plugins run as child
  processes with the gateway user's environment. They are not sandboxed.
- The AG-UI endpoint auto-approves tools and is disabled unless
  `HADAL_AGUI_SECRET` is set. Do not expose it publicly.
- The Android shell is a WebView wrapper; it does not add certificate pinning.
  Use HTTPS for any non-loopback gateway.
