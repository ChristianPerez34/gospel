# Browser Connector

Gospel drives the user's real browser through the OpenCode Browse
architecture instead of reimplementing CDP automation:

- **Relay** (`browse serve`, Rust): keeps agent tabs, handoffs, recordings;
  HTTP on `127.0.0.1:19988` (fallback `19990-19997`), `Authorization: Bearer
  <relay-token>`.
- **Extension** (Chromium, `chrome.debugger`): the only blessed way to drive
  the real profile with logins since Chrome 136 blocked
  `--remote-debugging-port` on the default profile.
- **Gospel client** (`src-tauri/src/browser.rs`): four rig tools over the
  relay's `POST /tools/call` (`{"name","arguments"}`).

## Tools

- `browser_status` (read-only) — relay + extension health; setup steps when
  not connected.
- `browser_navigate` (approval) — open URL, returns `tab`.
- `browser_snapshot` (read-only) — page outline with refs.
- `browser_act` (approval) — escape hatch: `click/fill/type/press/select/
  hover/drag/scroll/wait_for/screenshot/eval/tabs/handoff/...`.

`browser_act` intentionally covers the long tail so Gospel never tracks
browse's full tool list. Add a typed tool only when `act` measurably
confuses the model.

## Setup (tell the user once)

```bash
curl -fsSL https://opencode.ai/browse/install | bash
browse install   # adds MCP entry, opens extension setup
browse pair      # one-time code in extension options
```

Verify: `browse status`, or Gospel `browser_status`.

## Safety

- Agents touch only tabs they opened or the user lent (toolbar button).
- `browser_navigate` / `browser_act` go through the existing Ask/Auto
  command approval (`CommandRisk::Mutating`, `workspace_scoped: false`).
  No approval channel (replays) = deny.
- `readOnly` tabs + `allowedOrigins` limit wandering; `eval`/`webmcp` still
  run page JS (not a data boundary) — same contract as browse.

## Non-goals (MVP)

- No vendored relay/extension, no new deps (reuses `reqwest`).
- No Tauri settings UI yet — `browser_status` text is the status surface.
- No Firefox BiDi, no PDF labs, no recording controls — reachable later
  through `browser_act` without code changes once the relay offers them.
