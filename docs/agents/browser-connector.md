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
- `browser_profile_status` (read-only) — Gospel's own managed profile
  (spike probe; does not launch anything).
- `browser_profile_ensure` (approval) — start the managed profile and,
  when `url` is supplied, open that http(s) page in a new tab.
- `browser_profile_snapshot` (read-only) — read a managed-profile page by
  `target_id` (or the first page).

`browser_act` intentionally covers the long tail so Gospel never tracks
browse's full tool list. Add a typed tool only when `act` measurably
confuses the model.

## Bridges (no Gospel hosting)

Settings > MCP > "Real browser" offers one-click presets that ride the
normal add flow (create + trust + enable). Nothing here is hosted by us:

- **Real browser via Playwright** (Microsoft): `npx -y
  @playwright/mcp@latest --extension` + optional
  `PLAYWRIGHT_MCP_EXTENSION_TOKEN` secret (skips per-connection approval;
  without it, approve the tab in the browser on first connect). Needs the
  Playwright MCP Bridge extension in the target profile.
- **Real browser via Chrome DevTools** (Google): `npx -y
  chrome-devtools-mcp@latest --autoConnect --no-usage-statistics
  --no-performance-crux`. Needs Chrome 144+ with remote debugging enabled
  at `chrome://inspect/#remote-debugging`; Chrome asks once per
  connection.

Both surface as `mcp_*` tools under the existing approval rules
(`readOnlyHint` tools run directly, the rest ask).

## Managed profile (in-house spike)

Gospel can own a separate Chrome profile instead of touching the everyday
one: `~/.local/share/gospel/browser-profile` (`GOSPEL_BROWSER_PROFILE`
overrides; `GOSPEL_BROWSER_CHROME` pins the binary;
`GOSPEL_BROWSER_HEADED=1` keeps a visible window for the one-time login).

`src-tauri/src/browser_profile.rs` proves the mechanics against real
Chrome: free-port pick, headless launch, `/json/version` probe,
`/json/list` page-tab filter, `PUT /json/new` tab open, and a
`Runtime.evaluate` snapshot over `tokio-tungstenite`. Wired as three
tools: the read-only `browser_profile_status` probe, the approval-gated
`browser_profile_ensure` launcher/navigation surface (optional `url`),
and the read-only `browser_profile_snapshot` page read. Input
(click/fill) over the same socket is the next step.

## Setup (tell the user once)

```bash
curl -fsSL https://opencode.ai/browse/install | bash
browse install   # adds MCP entry, opens extension setup
browse pair      # one-time code in extension options
```

Verify: `browse status`, or Gospel `browser_status`.

## Safety

- Agents touch only tabs they opened or the user lent (toolbar button).
- `browser_navigate` / `browser_act` / `browser_profile_ensure` go
  through the existing Ask/Auto command approval
  (`CommandRisk::Mutating`, `workspace_scoped: false`). Approval labels
  include the full URL or relay arguments being approved; typed input and
  secret-looking values are redacted.
  No approval channel (replays) = deny.
- `readOnly` tabs + `allowedOrigins` limit wandering; `eval`/`webmcp` still
  run page JS (not a data boundary) — same contract as browse.

## Non-goals (MVP)

- No vendored relay/extension (one new WS crate: `tokio-tungstenite`).
- No Tauri settings UI yet — `browser_status` text is the status surface.
- No Firefox BiDi, no PDF labs, no recording controls — reachable later
  through `browser_act` without code changes once the relay offers them.
- No managed-profile input yet (click/fill) — socket and approval paths
  are in place; page reads came first.
