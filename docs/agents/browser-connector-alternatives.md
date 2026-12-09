# Browser connector alternatives (no self-hosted relay/extension)

Goal: let Gospel see/drive the user's real browser (logins, JS-rendered
pages, visual checks) **without Gospel hosting a relay or an extension**.

## Hard constraint (Chrome 136+)

`--remote-debugging-port` is silently ignored on Chrome's default data
directory since Chrome 136 (infostealer defense; cookies are App-Bound
encrypted per profile). Any pure-CDP attach to the *everyday* profile is
dead. Sources: Playwright `BrowserType` docs ("automating the default
Chrome user profile is not supported"), kumak.dev probe (port-flag
endpoints 404/403 on the real profile), StackOverflow /200 reports
(`ECONNREFUSED` unless a separate `--user-data-dir` is passed).

So for **live tabs on the default profile** there are only two sanctioned
doors, both owned by someone else (nothing for Gospel to host):

### 1. Someone else's extension + relay (live tabs, logins intact)

| Option | Maintainer | Door | Notes |
|---|---|---|---|
| Playwright MCP `--extension` | Microsoft (Playwright team, store v0.6.0) | Playwright Bridge extension → open tabs | `npx @playwright/mcp@latest --extension [--profile-dir-name=...]`; per-connection tab approval or `PLAYWRIGHT_MCP_EXTENSION_TOKEN`; `navigator.webdriver` stays native `false`. Known wrinkle: some harnesses hardcode the launch command (Claude Code did); Gospel launches MCP itself so unaffected. |
| chrome-devtools-mcp `--autoConnect` | Google (Chrome DevTools team) | Chrome 144+ `chrome://inspect/#remote-debugging` toggle | No extension. But: **permission dialog on every connection** (no persistence, issue #825 open), "controlled by automated test software" banner, one-WebSocket-per-session design required, usage stats + CrUX URLs sent to Google by default (opt out: `--no-usage-statistics`, `--no-performance-crux`). |
| browse / Chrome Relay / Panerelay | anomalyco / community (MIT) | Local relay + MV3 `chrome.debugger` extension | What `browser.rs` speaks today. Same architecture as the two above, different owner. |

All three reduce to "local relay + user-approved bridge into the real
profile". Gospel already speaks MCP (stdio + HTTP, secret env keys,
`readOnlyHint` approval gating), so **all three work today as custom MCP
servers with zero new Rust code** — the only Gospel-side work is a
one-click preset that writes the server entry.

Reddit consensus (r/mcp, r/ClaudeAI, r/codex, r/ClaudeCode, r/LocalLLaMA,
r/openclaw, Oct 2026 threads): extension mode is what people converge on
when they need the *already-open* tab; separate profiles when they don't.
`navigator.webdriver === false` and the real fingerprint are why the
extension beats stealth plugins.

### 2. Dedicated automation profile + direct CDP (fully in-house, no extension)

The r/ClaudeAI `cjmurrr` setup, echoed across threads: start Chrome **once**
with its own profile and a debugging port, stay logged into the 2–3 sites
the agent needs, drive it over CDP forever after. No extension, no relay,
no Store listing, no Google telemetry — Gospel can own the whole thing:

- Gospel launches/manages:
  `Chrome --user-data-dir=~/.local/share/gospel/browser-profile
  --remote-debugging-port=<free localhost port>` (headed; idle-timeout
  shutdown like agent-browser's daemon).
- Gospel drives it with a Rust CDP client (e.g. a chromiumoxide-style
  driver) over `http://127.0.0.1:<port>/json` + page sockets.
- Login once by hand in that window; session persists in that dir.

Trade-offs, honestly:

- **Loses live tabs.** The agent never sees the user's open windows; it
  gets its own. Device-bound Google sessions can be picky about fresh
  profiles (r/codex Chrome Relay thread).
- **Gains the security posture Reddit prefers** (r/mcp `verstands`):
  the agent sits in a 2–3-site profile, never in the bank tab. Prompt
  injection on a random page can't reach the everyday cookie jar.
- Pages can still flag automation (infobar); headed + real profile state
  keeps this rare, and failures degrade to "log in again by hand", which
  CDP-attach makes a 10-second fix (Rebel Studios, donutbrowser guides).

### Also considered, not recommended as the primary

- **agent-browser (Vercel, Apache-2.0, ~55k★, native Rust):** CLI daemon +
  MCP + skills. `--profile` copies the Chrome profile read-only to temp
  (works around the lock; Google device-bound sessions may not survive
  the copy), `--state save/load` imports auth from a debug-port Chrome.
  Viable dependency, but it *is* another relay/daemon to depend on, and
  profile-copy breaks exactly the SSO logins we care about most.
- **Firefox BiDi (Mozilla `firefox-mcp`, foxbrowser, firefox-use, …):**
  native BiDi, no extension — but flags (`--marionette
  --remote-debugging-port`) must be present at startup; a running
  everyday Firefox ignores them, so it still needs a dedicated profile
  or a restart, and `navigator.webdriver === true` trips bot walls.
  Worth supporting via MCP presets for Firefox users, not as *the*
  answer.
- **Tauri WebView embedded in Gospel:** fully in-house, but a third login
  set and no CDP ref/snapshot quality — strictly worse than the
  dedicated-profile option.
- **OS accessibility automation:** no DOM, flaky — fallback only.

## Recommendation

1. **Now (no hosting, ~zero code):** first-class MCP presets for the two
   maintained bridges — Playwright `--extension` (primary) and
   chrome-devtools-mcp `--autoConnect` (Chrome 144+ fallback). Gospel's
   MCP runtime already handles both; add preset entries + docs, keep
   `browser.rs` (browse relay) as-is for existing users.
2. **Next (truly in-house, no third party at all):** dedicated Gospel
   profile + native Rust CDP driver managed by Gospel. Only path with no
   extension, no relay, no Store, no telemetry — at the cost of live
   tabs, which the security-conscious threads treat as a feature.

If live-tab driving is a must, *someone's* extension is unavoidable — so
spend that dependency on Microsoft's or Google's, not our own.
