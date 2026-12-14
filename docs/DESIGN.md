# Hadal Interface

The shipped UI is a single-file web app (`apps/web/index.html`) served by the gateway and installable as a PWA. It is deliberately restrained: deep-sea dark, one lavender accent, an editorial serif for the brand, and a sans-serif for everything you read while working.

![Home](ui-home.png)

![Bot editor](ui-bot-edit.png)

## Intent

Hadal is an instrument, not a landing page. The home screen should answer one question — *what should Hadal work on?* — and then get out of the way. The large wordmark is the only decorative moment; every other element is a control.

The reference direction was a dark purple agent workspace. This implementation keeps the mood but removes the noise: fewer glows, no glass gradients everywhere, no floating cards inside cards, no duplicate status chrome.

## Tokens

| Token | Value | Use |
|---|---|---|
| `--bg` | `#07060d` | page |
| `--panel` | `#0b0913` | sidebar / cards |
| `--panel-2` | `#100d1a` | raised surfaces |
| `--line` | `#211b31` | default border |
| `--line-2` | `#2f2645` | strong border / focus |
| `--text` | `#ece8f7` | primary |
| `--text-2` | `#c7c0da` | body |
| `--muted` | `#a49cbb` | secondary |
| `--faint` | `#7d7595` | metadata |
| `--accent` | `#c3b2ff` | selection / primary action |
| `--accent-2` | `#8f6bff` | glow / gradient |
| `--danger` | `#f0788a` | errors |
| `--ok` | `#7fe0c3` | success |
| `--warn` | `#e6c27a` | approvals |

Type: **Playfair Display 400** (OFL) for the wordmark only; the UI uses the platform sans stack. Display sizes clamp from 70 px to 120 px; body is 14.5 px at 1.72 line-height; metadata is 10 px.

Radii: 15 px composer, 13–14 px cards, 10 px buttons/inputs, 999 px chips. Shadows are used only for elevation of the composer and modal, never as decoration.

## Layout

- Sidebar 286 px, collapsible to 76 px. Mobile: off-canvas drawer with a scrim.
- Top bar 56 px. Hidden title on home and panels; visible on a session where it carries the title and model.
- Content column 920 px for the home composer and cards; 820 px for chat and the docked composer.
- Chat is a single column: right-aligned user bubble, left-aligned assistant with a small label, tool cards as expandable rows, approvals as a distinct amber block.
- Panels (Agents, Tools, Workflows, Artifacts, Knowledge) use a 1080 px column and a responsive card grid (`minmax(238px, 1fr)`).

## Interaction rules

- The send button is disabled until the input has content. The primary accent never appears active on an empty field.
- `Agent / Chat / Research / Code / Automate` are conversation modes. Research, Code and Automate prepend a short mode instruction to the prompt; the user's message is displayed without it.
- The four home cards are shortcuts that set the mode and focus the composer. They are not fake "apps".
- Tool calls are collapsed rows. Waiting for approval changes the row state to `APPROVAL`; allowing changes it to `RUNNING`; the result sets `DONE` or `ERROR`.
- Approval decisions are events, not text. Denying is a normal tool result, so the model can choose another path.
- Panels are real: Tools reads `/api/tools` (core, Hermes plugins, OpenClaw plugins, MCP), Artifacts reads the workspace, Knowledge reads/writes memory, Settings reads config/providers/devices. Workflows is an honest empty state for M4.
- Activity (bell) is a session-local log of turns, tools and approvals. It is not a fake notification centre.

## Artwork

- `apps/web/icon.png` / `icon-192.png` / `icon-180.png` — the pufferfish app icon, resized from the supplied artwork.
- `apps/web/icon.svg` — the four-point spark used as a brand mark in the sidebar, hero and message labels.
- `apps/web/fonts/playfair-display-400.woff2` — Playfair Display, SIL Open Font License.
- The background arc is CSS (`.orbit`), not an image.

## Responsive

At 880 px the sidebar becomes a drawer. At 620 px the cards stack, the wordmark drops to ~74 px, and the mode row becomes a single horizontally scrollable row rather than wrapping an orphan chip. Touch targets are 38–40 px minimum; safe-area bottom padding is respected.

## Known gaps

- Icon-only controls have `title` but not full `aria-label` coverage.
- The home composer is labelled for screen readers; the chat composer is labelled; the mode and card buttons rely on visible text.
- No light theme yet. The palette is designed for a dim environment; a paper variant needs its own contrast pass.
- The PWA caches the shell network-first and never caches `/api/` or `/ws`.
- Installability is explicit: a sidebar install button uses `beforeinstallprompt` when available and otherwise shows the per-browser manual path. `display_override` is `["window-controls-overlay", "standalone"]`.
- An **Offline** pill reflects either a closed WebSocket or `navigator.onLine === false`; the two signals are tracked separately so a reconnect does not hide a real network loss.
