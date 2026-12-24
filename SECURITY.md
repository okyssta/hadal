# Security policy

## Reporting a vulnerability

Do not open a public issue for a vulnerability. Report it privately to the
maintainer through GitHub's private vulnerability reporting on this repository
(Security → Report a vulnerability), or by direct message to `@okyssta`.

Include the affected version, a minimal reproduction, and whether the TUI is
running with an approval mode that can write or execute. Do not include live
provider keys or tokens.

## Supported versions

Security fixes target the latest `main` and the latest tagged release. This is
a Phase 0 project; older tags are not maintained.

## Trust boundaries

- Hadal runs as your user and has the same file, shell and network access as
  your account. It is not a sandbox. It has no server or network listener;
  provider calls go outbound only.
- Approval mode `full` is an operator decision to let the agent act without a
  prompt. Use `ask` for tools that can write or execute.
- MCP servers, Hermes Python plugins and OpenClaw Node plugins run as child
  processes with your environment. They are not sandboxed.
- Credentials are read from the environment, `~/.hadal/auth.json` (or
  `HADAL_HOME/auth.json`) and key files. They are never written to the database
  or chat history by Hadal.
- Outbound AG-UI agents are disabled unless configured; treat their responses as
  untrusted.
- Screen tools can read and control the X11 display; enable them only on a
  dedicated display you are willing for the agent to drive.
