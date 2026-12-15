# Security policy

## Reporting a vulnerability

Do not open a public issue for a vulnerability. Report it privately to the
maintainer through GitHub's private vulnerability reporting on this repository
(Security → Report a vulnerability), or by direct message to `@okyssta`.

Include the affected version and a minimal reproduction. Do not include live
provider keys or auth tokens.

## Supported versions

Security fixes target the latest `main` and the latest tagged release. This is
a Phase 0 project; older tags are not maintained.

## Trust boundaries

- Hadal runs as your user with your files and environment. It has no server or
  network listener; provider calls go outbound only.
- Approval mode `auto` is an operator decision to let the agent act without a
  prompt. Use `ask` for tools that can write or execute.
- MCP servers, Hermes Python plugins and OpenClaw Node plugins run as child
  processes with your environment. They are not sandboxed.
- The AG-UI client calls remote endpoints outside Hadal's approval and audit
  ledger.
- Screen tools can read and control the X11 display; enable them only on a
  dedicated display you are willing for the agent to drive.
