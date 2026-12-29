# Tauri Testing Feedback Loop Design

## Status

Approved in conversation (2026-12-23); approach C. Implemented and verified 2026-12-23: 11 MockRuntime IPC tests in `cargo test --locked` (in-memory `AppConfigStore::in_memory_for_test()` already existed) and 3 WebdriverIO smoke tests in `bun run test:e2e` on macOS embedded WebDriver.

## Intent and why

Agents working on Gospel need an automated feedback loop that proves an implementation actually works before a human opens the app. Today two gaps let agent changes look green while being broken:

1. Frontend Vitest tests mock `invoke` (`src/test/setup.ts` and local `vi.mock`), so they cannot catch Rust command renames, removed `generate_handler!` registrations, JS/Rust argument-name or serde-shape mismatches, or broken return serialization.
2. Nothing exercises the real compiled app (real WKWebView, real capabilities/ACLs, real plugins, real SQLite on disk) without a human clicking through it.

This design adopts the two remaining capabilities from <https://v2.tauri.app/develop/tests/>: Tauri's Rust mock runtime for headless IPC command tests, and WebDriver end-to-end smoke tests on the real app. `@tauri-apps/api/mocks` is already used in this repo and stays as-is for component tests.

## Goals

- Fast, deterministic, headless IPC contract tests that run in the existing `cargo test --locked` gate on macOS and Linux CI.
- A thin real-app E2E smoke suite runnable locally via `bun run test:e2e` on macOS (and Linux via `xvfb-run` or native WebDriver later), that an agent can run before declaring desktop behavior done.
- Zero test access to the developer's real Gospel databases, traces, or stored credentials.
- Zero test-only plugins, capabilities, or `withGlobalTauri` exposure in production builds or default debug builds.

## Non-goals

- Migrating existing Vitest suites away from `vi.mock` / `mockIPC`.
- Mock-runtime testing of streaming turns (`complete_streaming`) or OAuth browser flows.
- Wiring E2E into pre-commit or `check:push` initially (it launches a GUI window and compiles a debug app binary). Add to CI once stable.
- Full coverage of all 96 commands or full UI E2E coverage. This is a starter harness agents can extend.

## Anti-goals

- Duplicating the `generate_handler!` list in a separate test-only file with no shared source of truth, so newly added commands silently miss IPC tests.
- Genericizing `oauth.rs` or the session-turn adapter stack solely to run them under `MockRuntime`.
- Changing production `tauri.conf.json` CSP or `withGlobalTauri` to accommodate WebdriverIO.

## Constraints (verified against source and live registries)

- `tauri::State<'r, T>` in Tauri 2.12 has **no** `Runtime` generic. Of the 96 commands in `generate_handler!`, 92 only take `State`, primitives, structs, or `Channel` and compile under `MockRuntime` unchanged.
- Exactly 4 commands take concrete `tauri::AppHandle` (default `Wry`):
  - `complete_streaming` — passes `&AppHandle` into `TauriSessionTurnAdapters` (`src-tauri/src/lib.rs:1346`); deeply Wry-bound.
  - `start_provider_oauth` — calls `oauth::start_provider_oauth(app, ...)` (`src-tauri/src/oauth.rs:33`); all helpers take Wry `AppHandle`.
  - `pick_workspace_directory` — uses `app.dialog()`.
  - `start_mcp_server_oauth` — uses `app.opener()` plus awaits a browser callback.
- `Builder::invoke_handler` (`tauri/src/app.rs:1723`) replaces the previous handler when called twice. Combining handlers must be done inside one closure dispatching on `invoke.message.command()` (verified public method `InvokeMessage::command(&self) -> &str`).
- Plugin `init()` fns (`tauri_plugin_dialog`, `tauri_plugin_opener`, `tauri_plugin_clipboard_manager`) are all generic over `R: Runtime`.
- `TauriApprovalEventEmitter` (`src-tauri/src/lib.rs:374`) currently stores `tauri::AppHandle`; making it generic over `R: tauri::Runtime` is sufficient for the shared `.setup(...)` closure to compile for both runtimes (it only calls `app.emit`).
- `mock_context(noop_assets())` sets `has_app_manifest() == false` and creates no windows. Local custom app commands (non-`plugin:`) at `tauri://localhost` bypass ACL checks in `Webview::on_message` (`tauri/src/webview/mod.rs:2080`), so mock IPC tests exercise app commands directly. Plugin commands and real ACL enforcement are covered by E2E instead.
- `TraceState::new()` leaves `logger: None` (no filesystem writes); `TraceState::init()` writes under `app_data_dir()/traces`. `SessionStore::in_memory_for_test()` already exists (`#[cfg(test)] pub(crate)`). `AppConfigStore` builds from a `rusqlite::Connection` via private `from_connection`, so an in-memory test constructor is trivial.
- `model_fetch` already has a `#[cfg(test)]` network-free replacement in `lib.rs:52`.
- `app_data_dir()` is currently three private copies (`app_config.rs:768`, `session_store.rs:1882`, `trace.rs:423`) hardcoding `dirs::data_local_dir()...join("gospel")`. Credentials and MCP tokens live in `keychain::gospel_config_dir()`, which respects `XDG_CONFIG_HOME` before `HOME` on non-Windows (`keychain.rs:170`).
- WDIO latest (`@wdio/cli` 9.33.x / 10.x, `@wdio/tauri-service` 2.x) declares Node engines that exclude this machine's Node `v26.8.2`. The compatible line is:
  - npm (all pinned to exact versions so `bun install` never drifts onto 9.33+): `webdriverio@9.32.0`, `@wdio/cli@9.32.0`, `@wdio/local-runner@9.32.0`, `@wdio/mocha-framework@9.32.0`, `@wdio/spec-reporter@9.32.0` (all verified `engines.node: >=18.20.0`), plus `@wdio/tauri-service@1.5.1` (peer `webdriverio ^9.0.0`, `engines >=18.20.0`) and `@wdio/tauri-plugin@1.5.1`, plus dev-only `@types/mocha` if needed for spec types.
  - Rust crates: `tauri-plugin-wdio@1.5.1` and `tauri-plugin-wdio-webdriver@1.5.1` (MSRV 1.70, matches npm `@wdio/tauri-plugin` 1.5.1).
- `@wdio/tauri-plugin@1.5.1` guest JS throws if `window.__TAURI__` is missing (`dist-js/index.js:385`), so it requires `withGlobalTauri: true` — allowed only in the E2E config overlay.
- `get_capabilities` (`tauri-utils/src/acl/mod.rs:362`): if `config.app.security.capabilities` is non-empty, only listed entries are used (`Reference("default")` loads `capabilities/default.json` from `src-tauri/capabilities/`). Production `tauri.conf.json` leaves `security.capabilities` empty (current behavior unchanged).
- `tauri-plugin-wdio` `wdio:default` grants `allow-execute` and friends; `tauri-plugin-wdio-webdriver` `wdio-webdriver:default` exists with `permissions = []`.
- `tauri build` supports `--debug`, `--no-bundle`, `--features`, and `--config` (deep merge). `tauri build --debug --no-bundle` embeds `frontendDist` (`../dist`) into `src-tauri/target/debug/gospel` with `cfg(dev)` false, so no Vite dev server or port 1420 is needed when WDIO launches the binary.
- `tsconfig.json` includes only `src` (`tsc --noEmit` won't touch `wdio.conf.ts` or `e2e/`). `biome check .` lints/formats all repo files except ignores, so all new TS/MJS/JSON files must be formatted and lint-clean.

## Approaches

- **A. WebDriver E2E only.** Real binary via `@wdio/tauri-service` embedded driver. Catches ACL, plugin, UI, and SQLite issues, but every iteration needs a Rust link + window launch, and high command coverage through E2E would be slow and brittle.
- **B. Rust mock runtime IPC tests only.** Fast headless command contract tests in `cargo test`, but cannot catch capability/ACL misconfiguration, `withGlobalTauri`/webview boot issues, or real DOM flows.
- **C. Both, layered (chosen).** B provides breadth on the command boundary in seconds with no window; A provides a thin 3-test smoke layer on the real app proving the whole stack boots and talks over real IPC with real capabilities. User selected C.

## Design

### 1. Shared data-dir isolation (`GOSPEL_DATA_DIR`)

- Replace the three private `app_data_dir()` copies with one `pub(crate) fn app_data_dir() -> PathBuf` (in `lib.rs`) used by `app_config.rs`, `session_store.rs`, and `trace.rs`:
  - If `GOSPEL_DATA_DIR` is set (non-empty), return `PathBuf::from(value)` (do not append `gospel` — the caller already gives a dedicated directory).
  - Otherwise return the exact existing fallback `dirs::data_local_dir().or_else(dirs::data_dir).unwrap_or_else(std::env::temp_dir).join("gospel")`.
- One small Rust unit test asserting `GOSPEL_DATA_DIR` overrides and unset falls back to the existing path (serialize env mutation with a mutex or save/restore in the single test; no parallel env races).
- Production behavior is unchanged because nothing sets `GOSPEL_DATA_DIR` outside tests.

### 2. Rust mock-runtime IPC harness (B)

- `src-tauri/Cargo.toml`:
  - Add `tauri = { version = "2", features = ["test"] }` to `[dev-dependencies]` (default features stay enabled; `test` is unified for test builds only).
  - Add `[features] default = []` and `e2e = ["dep:tauri-plugin-wdio", "dep:tauri-plugin-wdio-webdriver"]`, with `tauri-plugin-wdio = { version = "=1.5.1", optional = true }` and `tauri-plugin-wdio-webdriver = { version = "=1.5.1", optional = true }` in `[dependencies]`. (Do not use Cargo's unsupported `cfg(debug_assertions)` dependency target tables.)
  - Update `src-tauri/Cargo.lock` via `cargo check` so `cargo test --locked` and `cargo clippy` stay green.
- Refactor `src-tauri/src/lib.rs` to have one shared builder configuration used by `run()` and tests:
  - Extract state-independent wiring into `fn configure_app<R: tauri::Runtime>(builder: tauri::Builder<R>, states: AppStates) -> tauri::Builder<R>` (or pass individual state structs — builder's choice, keep it plain, no new trait objects).
    - `AppStates` (plain struct local to `lib.rs`): `AppConfigState`, `SessionStoreState`, `TraceState`, plus the remaining `.manage(...)` values (`SkillCache`, `AgentCache`, `ApprovalBrokerState`, `StreamingRunHandles`, `Arc<AcpRunRegistry>`, `McpRuntime`).
    - Register `.manage(...)`, `.plugin(tauri_plugin_dialog::init())`, `.plugin(tauri_plugin_opener::init())`, `.plugin(tauri_plugin_clipboard_manager::init())`.
    - Conditionally attach WDIO plugins via `#[cfg(feature = "e2e")]` (`tauri_plugin_wdio::init()` and `tauri_plugin_wdio_webdriver::init()`).
    - Set `.invoke_handler` to a single dispatcher closure:
      - A shared `base_invoke_handler<R: tauri::Runtime>() -> impl Fn(tauri::ipc::Invoke<R>) -> bool + Send + Sync + 'static` holding `tauri::generate_handler![...]` with the **92** runtime-agnostic commands.
      - `const WRY_ONLY_COMMANDS: [&str; 4] = ["complete_streaming", "start_provider_oauth", "pick_workspace_directory", "start_mcp_server_oauth"];`
      - A `wry_only_invoke_handler()` for `Wry` (`tauri::generate_handler![complete_streaming, start_provider_oauth, pick_workspace_directory, start_mcp_server_oauth]`).
      - Dispatcher: if `WRY_ONLY_COMMANDS.contains(&invoke.message.command())`, call the Wry-only handler (or return `false` when building `Builder<MockRuntime>` via a small generic constructor taking `wry_only: Option<...>` — builder may use a `fn app_invoke_handler<R: Runtime>() -> ...` that includes the 4 only under a `Wry` specialization? Rust has no specialization, so pass the fallback closure from `run()` vs tests, or have `build_configured_app` accept the composed handler — keep it a 5-line explicit wiring difference, no clever trait bounds).
      - Simpler concrete shape: `fn core_builder<R: Runtime>(builder: Builder<R>, states: AppStates) -> Builder<R>` applies `.manage`/`.plugin`/`.setup` and leaves `.invoke_handler` + `.build(...)` to two tiny callers:
        - `run()` calls `.invoke_handler(dispatch_invoke(core_handler(), wry_only_handler()))` where `core_handler()` and `wry_only_handler()` are shared functions returning boxed/bounded closures (`Box<dyn Fn(Invoke<R>) -> bool + Send + Sync>` — Tauri's `invoke_handler` accepts `Fn`, so boxing into a single `move |invoke|` closure works cleanly with `Box<dyn Fn(Invoke<R>) -> bool + Send + Sync>`).
        - Mock tests call the same `core_builder` with `.invoke_handler(core_handler())`.
  - Make `TauriApprovalEventEmitter<R: tauri::Runtime>` generic (`app: tauri::AppHandle<R>`). Confirm `ApprovalEventEmitter` trait requires `Send + Sync` and `AppHandle<R>` satisfies it for `R: Runtime` (`tauri::Runtime: Send + Sync + 'static`).
  - Keep the existing `.setup(...)` logic shared and generic over `R`: `app.handle().clone()` gives `AppHandle<R>`, background tasks use `tauri::async_runtime::spawn` and `handle.state::<...>()` (all runtime-generic). On an empty test store the MCP reconnect loop and auto-archive pass are no-ops. In tests keep the `App` alive for the duration of the test and drop it cleanly.
  - Production `run()` keeps `Cli::parse()`, `shell_environment::initialize()`, and `TraceState::init()` exactly as today; only test state construction bypasses real config dirs. `run()` still uses `tauri::generate_context!()` (which includes `tauri.conf.json`); tests use `tauri::test::mock_context(tauri::test::noop_assets())` and explicitly build a `"main"` webview via `tauri::WebviewWindowBuilder::new(&app, "main", Default::default()).build().unwrap()`.
  - Note: verify `run()`'s `tauri::Builder::default()` vs `core_builder` typing for `Builder<Wry>` — both go through the same generic `core_builder`.
- Add `AppConfigStore::in_memory_for_test()` (`#[cfg(test)] pub(crate)`), calling `Self::from_connection(rusqlite::Connection::open_in_memory()?)` (map `rusqlite::Error` into `AppConfigError` the same way `new()` does via `?`).
- Test module `src-tauri/src/ipc_tests.rs` (`#[cfg(test)] mod ipc_tests;` in `lib.rs`):
  - Lives inside the crate so it can construct `pub(crate)` state without widening public API.
  - Helper `invoke<T: serde::de::DeserializeOwned>(webview: &tauri::WebviewWindow<tauri::test::MockRuntime>, cmd: &str, args: serde_json::Value) -> Result<T, serde_json::Value>` wrapping `tauri::test::get_ipc_response` with `tauri::ipc::InvokeBody::Json(args)`, `callback: CallbackFn(0)`, `error: CallbackFn(1)`, `url` = `"http://tauri.localhost"` on Windows else `"tauri://localhost"`, `invoke_key: tauri::test::INVOKE_KEY.to_string()`, deserializing `InvokeResponseBody` via `.deserialize::<T>()` (or mapping to `serde_json::Value`).
  - Each test builds a fresh app on fresh in-memory `AppConfigStore` / `SessionStore` and `TraceState::new()` (no global env mutation needed per test, so tests run in parallel safely). Note `providers::replace_custom_providers` is global mutable state — do not assert global custom-provider side effects across parallel tests, or run custom-provider IPC tests with care / skip global-mutating ones in favor of pure DB-backed ones.
  - Initial IPC contract scenarios (~20–30 assertions across ~8 focused `#[test]` functions, each copied from real frontend `invoke()` argument keys in `src/` so they assert the exact JS→Rust camelCase contract):
    1. Workspace lifecycle: `list_workspaces` (empty) → `add_workspace` (temp dir from `tempfile::tempdir()`, `tempfile` is already a dependency) → `set_active_workspace` → `get_active_workspace` → `list_workspaces`.
    2. Session CRUD over workspace: `create_session` → `list_sessions` → `get_session` → `update_session_title` → verify title in `get_session` / `list_sessions`.
    3. Archive/restore/delete flow: `archive_session` → `list_archived_sessions` → `restore_archived_session` → `archive_session` → `delete_archived_session` (or matching batch/delete command shapes used by frontend).
    4. Cross-workspace / inactive-workspace guard errors over IPC (expect `Err` payloads matching frontend-visible error strings — verify the real behavior rather than inventing messages).
    5. Model preferences: `get_model_preferences` → `set_model_preferences` → `get_model_preferences` round-trip.
    6. Approval policy: `get_approval_policy` / `set_autonomy_mode` (only state-local effects; assert returned/queried policy matches).
    7. Skills & agents listing: `list_skills`, `list_agents` (with no workspace or temp workspace — assert JSON shape parses into expected TS-aligned fields).
    8. Error surface: calling an existing command with a missing/wrong-typed argument returns `Err` through IPC (proves tests actually fail on arg-name drift — include one deliberate sanity check in the test itself).

### 3. Thin real-app WebDriver smoke suite (A)

- `src/main.tsx` (in `renderApp()`, before any React render):
  ```ts
  if (import.meta.env.VITE_E2E === "1") {
    await import("@wdio/tauri-plugin");
  }
  ```
  In normal `bun run build` Vite statically replaces `VITE_E2E` with `undefined` and tree-shakes the dynamic import out of production chunks. Verify with a production build check (grep `dist/assets/*.js` for `wdio` marker if quick).

- `src-tauri/tauri.e2e.conf.json` (committed overlay, merged only via `--config` in E2E builds):
  - `"app": { "withGlobalTauri": true, "security": { "csp": "<existing CSP with script-src 'self' 'unsafe-eval' added>", "capabilities": ["default", { "identifier": "e2e", "windows": ["main"], "permissions": ["wdio:default", "wdio-webdriver:default", "core:default"] }] } }`
  - Why the CSP tweak: `tauri-plugin-wdio` evaluates test scripts inside the webview (`window.eval`); adding `script-src 'self' 'unsafe-eval'` in this E2E-only overlay avoids CSP blocking `execute` without touching production CSP.

- `wdio.conf.ts` at repo root:
  - `runner: 'local'`, `framework: 'mocha'`, `reporters: ['spec']`, `maxInstances: 1`.
  - `specs: ['./e2e/**/*.spec.ts']`.
  - `capabilities: [{ browserName: 'tauri' }]`, `logLevel: 'warn'` (or `'info'` on failure), `waitforTimeout: 15000`, `mochaOpts: { ui: 'bdd', timeout: 60000 }`.
  - `services: [['@wdio/tauri-service', { appBinaryPath: process.env.GOSPEL_E2E_BINARY, driverProvider: 'embedded', captureBackendLogs: false, captureFrontendLogs: false }]]` (or rely on `appBinaryPath` + `'tauri:options': { application, args }`; pass `appArgs: ['--dir', workspaceDir]` if that proved cleaner than env — keep one mechanism, builder's call). Point `appBinaryPath` and `'tauri:options'.application` at `src-tauri/target/debug/gospel` (absolute path via `path.resolve`) and `appArgs` at `['--dir', tempWorkspaceDir]` read from env set by the runner script (`GOSPEL_E2E_WORKSPACE_DIR`).
  - Note embedded WebDriver defaults to port `4445` (`TAURI_WEBDRIVER_PORT` / `embeddedPort` configurable). `maxInstances: 1` avoids parallel port collisions.

- `e2e/smoke.spec.ts` — exactly 3 smoke tests (assertions on observable behavior, not fixed sleeps except bounded `waitFor`):
  1. **Boot + real IPC:** main window loads and `button[aria-label="Gospel command center"]` (or `[data-testid="topbar-autonomy-toggle"]`, confirm visible on fresh launch with a pre-added `--dir` workspace) is displayed; `await browser.tauri.execute(({ core }) => core.invoke('list_workspaces'))` returns the temp workspace array (proves webview JS bridge, `core:default` ACL, command registration, and real SQLite all work in the real app).
  2. **UI round-trip with persistence:** create/rename a session or toggle a non-destructive setting through actual DOM clicks (e.g. open Settings via `button[aria-label="Settings"]`, change autonomy mode via `[data-testid="topbar-autonomy-toggle"]` or settings control, assert visible state change AND `get_approval_policy` reflects it via `core.invoke`). Final concrete selector chosen by builder after running the app once in the harness.
  3. **Workspace/session visible after reload (`browser.refresh()`):** after creating a session via `core.invoke('create_session', ...)` or UI, `browser.refresh()` reloads the webview against real SQLite and the session appears — proves backend persistence, not just React state. Clean up created session if needed (temp DBs are deleted after run anyway).

- Runner script `scripts/test-e2e.mjs` (Node built-ins only: `node:fs`, `node:os`, `node:path`, `node:child_process`):
  - `mkdtempSync` for `dataDir`, `configDir`, `workspaceDir`.
  - Spawn build with `stdio: 'inherit'`:
    `bun run tauri build --debug --no-bundle --features e2e --config src-tauri/tauri.e2e.conf.json`
    with env `{ ...process.env, VITE_E2E: "1", GOSPEL_DATA_DIR: dataDir, XDG_CONFIG_HOME: configDir }`.
    - Pass `GOSPEL_DATA_DIR` and `XDG_CONFIG_HOME` only to the **test process environment for `wdio`**, not needed at build time (build doesn't launch the app). Keep env clean at build time so dev DBs are untouched even if something inspects them.
  - Spawn `node node_modules/wdio/cli.js run wdio.conf.ts` (or resolve `@wdio/cli` bin path so Node runs it directly, independent of Bun's runtime) with env `{ ...process.env, GOSPEL_DATA_DIR: dataDir, XDG_CONFIG_HOME: configDir, GOSPEL_E2E_WORKSPACE_DIR: workspaceDir }`.
  - On exit (including signals / nonzero exit), kill child if still running, `rmSync(rootTmp, { recursive: true, force: true })` in `finally`, and exit with the WDIO exit code. Refuse to run if `GOSPEL_E2E_DATA_DIR` is empty (script always generates it itself, never accepts an external data dir).
  - `package.json` script: `"test:e2e": "node scripts/test-e2e.mjs"`. Use `node` (not `bun`) for the runner and WDIO child so WDIO runs on its supported Node runtime (`bun run test:e2e` still works because `node` is on PATH).

- Non-goals / skip notes: no CI E2E job yet; no global `tauri-driver` install; no CrabNebula key; no Playwright/tauri-playwright alternative added.

## Gates and agent documentation

- Existing `check:push` already runs `cargo test --locked --manifest-path src-tauri/Cargo.toml` and `bun run clippy` — mock IPC tests run there automatically. `bun run test` (Vitest) stays untouched and must keep passing.
- `bun run check:commit` must pass (`biome check .`, `bun run typecheck`, `bun run rustfmt`, `bun run agent-contracts`).
- Update `AGENTS.md` ("Running tests" section) with a short "Feedback loop for agents" note:
  - UI logic / hooks → `bun run test <file>`
  - Rust logic + command/IPC contracts (args, serde shapes, registration) → `cargo test --manifest-path src-tauri/Cargo.toml` (mention `--lib ipc_tests` for fast targeted runs)
  - Changes to Tauri commands, capabilities, plugins, window boot, or app shell → also run `bun run test:e2e` (builds a debug E2E binary and opens a real app window on an isolated temp profile; takes a few minutes cold).
  - Note macOS E2E opens a real app window and needs an unlocked desktop session; it never touches real user data.

## What's left to the builder

- Exact param/return structs for the ~8 mock IPC scenarios: read command signatures and `src/` `invoke()` call sites; never guess arg keys.
- Exact visible selector for the one UI interaction smoke test (prefer existing `aria-label` / `data-testid`; add a `data-testid` to production markup only if no stable selector exists, keeping it minimal).
- Exact closure wiring for the 92+4 command split in `lib.rs` so `cargo clippy -- -D warnings` and `cargo fmt` are clean with no dead code in default builds.
- Ensuring `cargo test --locked` and `cargo clippy` don't warn on optional `e2e` feature not enabled in default builds (all `#[cfg(feature = "e2e")]` gating correct; also run `cargo check --features e2e` as part of `test:e2e` build).
