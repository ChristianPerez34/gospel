# Plan 047: Dispatch Channel stream events directly without global `emit` roundtrip

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: `git diff --stat 40d5598..HEAD -- src/hooks/useChatStream.ts src/hooks/useChatStream.test.ts`
> If either in-scope file changed since this plan was written, compare the
> "Current state" excerpts against the live code before proceeding; on a
> mismatch, treat it as a STOP condition.

## Status

- **Priority**: P1
- **Effort**: M
- **Risk**: MED
- **Depends on**: none
- **Category**: bug
- **Planned at**: commit `40d5598`, 2026-12-23

## Why this matters

Commit `0863b67` moved `complete_streaming` stream events from Tauri's global event bus onto the invocation's `Channel` (ordered delivery to JS `onmessage`). But `useChatStream.ts` immediately threw away that ordering by bridging every Channel message with `void emit(message.name, message.payload)` into the global event bus, where its existing `listen(...)` handlers sit:

- `emit()` calls Tauri's `plugin:event|emit` IPC command, an async command that runs concurrently on the async runtime and broadcasts back to the webview via script evaluation. Each Channel message spawns an independent unawaited roundtrip (JS → Rust `emit` invoke → global bus → webview `listen` callback). Calls can be processed out of order relative to each other AND relative to `invoke("complete_streaming")` settlement.
- Meanwhile `approval-requested`/`approval-resolved` (`src-tauri/src/lib.rs:385, 394`) and post-turn verification steps/results (`lib.rs:1720` via `app.emit("llm-subagent-event")` and `lib.rs:1748-1749` via `app.emit("llm-verification")`) still arrive over direct Rust `app.emit` — one hop, no webview→Rust roundtrip. `session_turn.rs:764` calls `emit_done` (which `lib.rs:1688` sends on the Channel) BEFORE calling `schedule_verification` at `session_turn.rs:783` — yet the verification step emitted via `app.emit` after it can arrive at `listen` BEFORE the bridged `llm-done` listener runs `lifecycle.complete`. `updateCompletedRunMessage` returns early when `lifecycle.completedTarget(runId)` is missing, so early verification steps (and an early verdict) are silently dropped. Even when final verdict lands later, verification cards can lose their progressive steps, and `llm-verification` currently calls `lifecycle.forgetCompleted(runId)` unconditionally even if nothing was applied.
- Among Channel messages themselves, `llm-done`/`llm-error` overtaking earlier `llm-token`/`llm-tool-result` causes `finalizeRun` to terminate the run (`isStale` drops later events) and build `blocks` from incomplete `currentTurnRef` (`llm-done` keeps trailing text via `payload.response` fallback in `content` but `blocks` miss late tool results, leaving `"calling"` tool blocks inside a finished message — `finalizedTurnBlocks` only strips reasoning and pending approvals at `useChatStream.ts:187-192`, NOT `"calling"` tool blocks!). `llm-retry-reset` arriving late after newer attempt tokens truncates fresh retry text (`payload.text.length` slice). `approval-requested` via direct `app.emit` can overtake the tool's bridged `llm-tool-call` and render the approval block above its parent tool call. And `void emit(...)` has no `.catch` — if the `emit` IPC rejects, the event is lost (an unhandled promise rejection) and a lost terminal `llm-done`/`llm-error` leaves the session stuck in `"thinking"` forever.

Fix: dispatch Channel messages synchronously (in `onEvent.onmessage`) directly to the SAME handler functions registered for stream events — without re-registering or duplicating handlers, and while KEEPING the global `listen` subscriptions for stream events so (a) dev fixtures in `src/dev/breakUiFixtures.ts` (which emit `llm-tool-call`/`llm-done` via global `emit` in dev mock mode) keep working and (b) existing Vitest tests that drive events via `triggerEvent` keep passing with **zero edits to existing tests** (including the `expect(unlisteners).toHaveLength(13)` assertion at `useChatStream.test.ts:721`). Also add a small bounded per-run verification buffer for cross-transport early verification steps/verdicts arriving while the run is still active before `done` records `completedTarget`.

## Current state

- Package manager **Bun**; frontend tests ALWAYS via `bun run test` (`vitest run`) — never `bun test`.
- In scope files (ONLY these two source/test files):
  - `src/hooks/useChatStream.ts` (1211 lines at base) — hook and stream handlers.
  - `src/hooks/useChatStream.test.ts` (2171 lines at base) — tests; this plan **only ADDS** a new `describe` block (plus no edits to existing lines — a machine-checked Done criterion verifies no `-` lines in its diff).

Relevant verified code in `src/hooks/useChatStream.ts` at `40d5598`:

Imports (lines 1–3):
```ts
import { Channel, invoke } from "@tauri-apps/api/core";
import { emit, listen } from "@tauri-apps/api/event";
```
`emit` is used ONLY in the bridge at line 1115 (`void emit(...)`) — after replacing bridge, remove `emit` from import so `tsc` (`noUnusedLocals`) and Biome don't flag it. `listen` stays used.

Types already defined/imported in this file:
- `SubagentStep` imported from `"../types"` at line 18 ✓
- `LlmVerificationPayload` defined at lines 141–146 (`runId?: string; status: VerificationOutcome; summary?: string; concerns?: string[]`) ✓
- `LlmDonePayload` type alias at line 72 (`string | LlmDonePayloadObject`) ✓
- `ModelVariantWarningPayload` at lines 74–80 ✓
- `applyVerificationStep` and `completeVerification` imported from `"../subagentActivity"` at lines 8, 10 ✓ (`applyVerificationStep` in `src/subagentActivity.ts:78` returns early unchanged if `base.status !== "running"` — so buffered steps MUST be applied BEFORE applying the verdict).

Refs and callbacks in hook (lines 310–465):
- `optionsRef` at line 331 (`const optionsRef = useRef(options);`), `lifecycle` state at line 314, `getFocusedSession`, `sessionForRun`, `emitStatus`, `updateCurrentTurn`, `updateBackgroundTurn`, `flushPendingForSession` all defined with `useCallback` above line 465.

`finalizeRun` (lines 582–598):

```ts
const finalizeRun = useCallback(
  (runId: string | null, outcome: FinalizeOutcome): boolean => {
    let sessionId: string | null;
    if (typeof runId === "string") {
      const mapped = lifecycle.sessionOf(runId);
      if (mapped === undefined) return false;
      if (!lifecycle.terminate(runId)) return false;
      sessionId = mapped;
    } else {
      const single = singleActiveSession();
      sessionId = single === undefined ? getFocusedSession() : single;
      if (single !== undefined) lifecycle.terminateSession(single);
    }
    return finalizeSessionTurn(sessionId, outcome, runId);
  },
  [finalizeRun deps ...]
);
```

(`finalizeRun` returns `false` without running `finalizeSessionTurn` if `runId` not active in `lifecycle` or `terminate` returns false; `finalizeSessionTurn` calls `lifecycle.complete(runId, sessionId, message.id)` at lines 533–535 when `outcome.kind === "done" && runId` and `message` non-null, then returns `true` at line 566.)

Listener `useEffect` structure (lines 610–1093):
- Lines 610–616: `useEffect(() => { let cancelled = false; let cleanup: (() => void) | null = null; (async () => { const unlisteners: (() => void)[] = [];` — NOTE the whole body runs inside an inner `(async () => { ... })();` IIFE inside `useEffect`! So variables declared inside the async IIFE (like `unlisteners`, `track`, `isStale`, `updateCompletedRunMessage`) are scoped inside that IIFE.
- `track` helper (lines 617–625):

  ```ts
  const track = (p: Promise<() => void>) =>
    p.then((u) => {
      if (cancelled) { u(); } else { unlisteners.push(u); }
      return u;
    });
  ```

- `updateCompletedRunMessage` (lines 658–668) — local function inside the IIFE:

  ```ts
  const updateCompletedRunMessage = (runId: unknown, update: (message: Message) => Message) => {
    if (typeof runId !== "string") return;
    const target = lifecycle.completedTarget(runId);
    if (!target) return;
    const options = optionsRef.current;
    if (options.onMessageUpdateForSession) {
      options.onMessageUpdateForSession(target.sessionId, target.messageId, update);
    } else {
      options.onMessages?.((prev) => updateMessageById(prev, target.messageId, update));
    }
  };
  ```

  Works with `onMessages` state updater (used in existing test harness at `useChatStream.test.ts:2118-2121`) OR `onMessageUpdateForSession` — sequential functional state updates compose in order, so applying buffered steps then verdict sequentially to `messages` state works reliably.
- Existing `listen` registrations inside `await Promise.all([ track(listen<...>(...)), ... ])` at lines 670–1051 — **13 total `listen` calls**:

  | Line (base) | Event name | Via Channel from backend? | Disposition in this plan |
  |---|---|---|---|
  | 672 | `"llm-retry-reset"` | Yes (Channel only) | switch to `listenStream` |
  | 693 | `"llm-token"` | Yes (Channel only) | switch to `listenStream` |
  | 713 | `"llm-done"` | Yes (Channel only) | switch to `listenStream` + flush buffered verification on `finalizeRun` true |
  | 723 | `"llm-error"` | Yes (Channel only) | switch to `listenStream` (body unchanged — buffer cleared in `finalizeRun`) |
  | 733 | `"llm-cancelled"` | Yes (Channel only) | switch to `listenStream` |
  | 740 | `"llm-tool-call"` | Yes (Channel only) | switch to `listenStream` |
  | 782 | `"llm-tool-result"` | Yes (Channel only) | switch to `listenStream` |
  | 863 | `"llm-reasoning"` | Yes (Channel only) | switch to `listenStream` |
  | 947 | `"llm-subagent-event"` | Yes for `parentId != null` (main subagents, `subagent.rs:192-193` always sets string `parent_id`); global `app.emit` also emits `parentId: null` for verification steps (`lib.rs:1712-1720`) | switch to `listenStream` AND update `parentId == null` branch to apply-if-completed / buffer-if-active / drop-otherwise |
  | 985 | `"llm-verification"` | No — global `app.emit` only (`lib.rs:1748`) | keep `track(listen<...>)` unchanged call form; update body to apply-if-completed / buffer-if-active / drop-otherwise |
  | 997 | `"llm-model-variant-warning"` | Yes (Channel only, `session_turn.rs:1091` via `ui_event_payload` → `emit_stream_event` → Channel) | switch to `listenStream` |
  | 1005 | `"approval-requested"` | No — global `app.emit` (`lib.rs:385`) | keep `track(listen<...>)` and body unchanged |
  | 1025 | `"approval-resolved"` | No — global `app.emit` (`lib.rs:394`) | keep `track(listen<...>)` and body unchanged |

  Note: backend `SessionTurnEvent::LoopWarning`/`LoopStopped` (`session_turn.rs:1073, 1081` `llm-loop-warning`/`llm-loop-stopped`) also travel on Channel today but have NO `listen` handler in this hook (before or after `0863b67`) — leave them unhandled (`streamHandlers.get(...)` returns `undefined` → optional-call no-op, same behavior as today). Do NOT add loop UI in this plan.
- Cleanup structure (lines 1052–1083):

  ```ts
  } catch (error) {
    cancelled = true;
    unlisteners.forEach((unlisten) => { unlisten(); });
    throw error;
  }

  cleanup = () => {
    unlisteners.forEach((unlisten) => {
      unlisten();
    });
  };

  if (cancelled) {
    cleanup();
    return;
  }
  // end of async IIFE
  ...
  return () => {
    cancelled = true;
    for (const handle of pendingFrameBySessionRef.current.values()) { cancelFrameHandle(handle); }
    pendingFrameBySessionRef.current.clear();
    pendingBySessionRef.current.clear();
    pendingSubagentTextRef.current.clear();
    cleanup?.();
  };
  ```

  (Exact outer return at lines 1072–1083 also clears `pendingBySessionRef` etc.; add `pendingVerificationRef.current.clear()` in inner `cleanup` — inner `cleanup` is called both by unmount `cleanup?.()` AND by `if (cancelled)` branch.)

`startStream` bridge (lines 1109–1116):

```ts
// Stream events arrive on this invocation's Channel (ordered, scoped
// to the invoke) and are bridged into the listener dispatch below.
// ponytail: bridge via emit() into the global listeners; call the
// handlers directly once they move to a handler map.
const onEvent = new Channel<{ name: string; payload: unknown }>();
onEvent.onmessage = (message) => {
  void emit(message.name, message.payload);
};
```

Rest of `startStream` (lines 1117–1137): `try { await invoke<string>("complete_streaming", { ... onEvent }); } catch (error) { if (!isBackendStreamError(error)) lifecycle.terminate(runId); throw error; } return runId;` — leave unchanged (invoke settlement does not tear down run state; direct `onmessage` dispatch makes terminal event ordering reliable).

Why keeping global `listen` alongside direct Channel dispatch is safe and non-duplicating:
- Production backend never sends stream events over BOTH Channel and global bus: `lib.rs` `TauriSessionTurnAdapters::emit_stream_event` (`lib.rs:1623-1641`) and `emit_done`/`emit_error`/`send_cancelled_run` ONLY call `channel.send` (`send_stream_event`), never `app.emit` (verified: `.emit(` calls in `lib.rs` are only lines 385, 394 approvals, 1720 & 1748 verification, and 4475/4495 auto-archive).
- Global `listen` for the 10 stream names receives only:
  (a) legacy/test events via `triggerEvent` in Vitest (handlers run as before — all existing tests pass unchanged), and
  (b) dev fixture events from `src/dev/breakUiFixtures.ts:1496-1545` (`emit("llm-tool-call")`, `emit("llm-done")` in dev-only `?data=` dataset mode where `complete_streaming` is mocked and sends NO Channel messages — no concurrent real Channel stream on same run).
- Terminal transitions remain absorbing via `RunLifecycle` (`finalizeRun` returns false for already-terminated run), so even an accidental duplicate terminal cannot double-finalize.

`RunLifecycle` completed-target bounds (`src/runLifecycle.ts:13, 59-65`): `maxCompletedRuns = 50` ring cap on `completed` map — completed targets stay bounded automatically. `pendingVerificationRef` entries are keyed by active `runId`, bounded by 100 steps per run, and removed when flushed (`done`), when non-done terminal occurs (`finalizeRun` deletion), or on effect cleanup.

Test environment facts (verified):
- `src/test/setup.ts:9-20` mocks `@tauri-apps/api/core` with `Channel: class { onmessage = null; }` and mocks `@tauri-apps/api/event` with `emit: vi.fn().mockResolvedValue(undefined)` and `listen: vi.fn().mockResolvedValue(() => {})`.
- `captureEvents()` (`src/test/events.ts`) overrides `listen` mock so `triggerEvent(name, payload)` synchronously calls captured `listen` handlers; `emit` mock stays inert (never notifies listeners) — which is why pre-fix `onEvent.onmessage` calling `emit` never reaches any test handler.
- `src/hooks/useChatStream.test.ts`:
  - `RenderChatStreamOptions` (lines 12–26) supports `onMessages`, `onMessagesForSession`, `onStatusForSession`, `onStatusChange`, `onErrorToast`, `sessionId`, etc.
  - `latestCompleteStreamingRunId()` (line 32) reads last `complete_streaming` invoke call's `args.runId`.
  - Top `beforeEach` (lines 92–98) calls `captureEvents()` and sets `invoke` mock to resolve `"run-active"` for `complete_streaming` and `undefined` for everything else; tests override `vi.mocked(invoke).mockImplementation(...)` locally when needed (`:734` example).
  - `setFrameSchedulerForTest` deterministic frame pattern at lines 1360–1385 (`beforeEach` installs map-backed scheduler, `afterEach` calls `setFrameSchedulerForTest(null)`).
  - Stateful verification test pattern at lines 2117–2122:
    ```ts
    let messages: Message[] = [];
    const onMessages = vi.fn((update: React.SetStateAction<Message[]>) => {
      messages = typeof update === "function" ? update(messages) : update;
    });
    ```
  - `Message.verification` shape (`VerificationActivity` at `src/types/index.ts:132` + `subagentActivity.ts:69-97`): `{ status, summary?, concerns, activity: { agent: "verification", steps: ToolCallActivity[], text: string, ... } }` — existing test at `:2152-2156` asserts `expect(messages[0].verification).toMatchObject({ status: "pass", summary: "Looks right", activity: { steps: [{ id: "v1", status: "completed" }] } })`. Use that exact assertion pattern.
  - `SubagentStep` type (`src/types/index.ts:112-117`): `{ type: "toolCall"; id: string; name: string; arguments?: unknown } | { type: "toolResult"; id: string; name: string; result: string } | { type: "text"; text: string } | { type: "textReset"; text: string } | { type: "phase"; label: string }` — matches test literals at `:2136` (`{ type: "toolCall", id: "v1", name: "read_file", arguments: { path: "a.rs" } }`).

## Commands you will need

Run from repo root (or executor worktree root; run `bun install --frozen-lockfile` first ONLY in a fresh worktree without `node_modules` — never in operator's main tree).

| Purpose | Command | Expected on success |
|---|---|---|
| New Channel dispatch tests only | `bun run test src/hooks/useChatStream.test.ts -t "Channel stream dispatch"` | exit 0 with 4 passed after fix (4 FAIL before fix) |
| Full `useChatStream` suite | `bun run test src/hooks/useChatStream.test.ts` | exit 0, all tests pass (baseline tests unchanged + 4 new) |
| Full frontend suite | `bun run test` | exit 0 (baseline 604 + 4 = 608 tests pass) |
| Typecheck | `bun run typecheck` | exit 0 (`tsc --noEmit` no output errors) |
| Biome on touched files | `bunx biome check src/hooks/useChatStream.ts src/hooks/useChatStream.test.ts` | exit 0, no errors and no new warnings |
| Commit gate | `bun run check:commit` | exit 0 |

Never bypass git hooks (`--no-verify`) on commit.

## Scope

**In scope** (ONLY these files):

- `src/hooks/useChatStream.ts`
- `src/hooks/useChatStream.test.ts` (**additions only** — do not modify or delete any pre-existing line or test; see machine-checked Done criterion)
- `plans/README.md` (only plan 047 status row, unless reviewer maintains index)

**Out of scope** (do NOT touch):

- `src/test/setup.ts` or `src/test/events.ts` — global mocks stay as-is; our tests drive `onEvent.onmessage` captured from real `new Channel()` mock instance passed to `invoke` and existing `triggerEvent` helper for global events.
- `src-tauri/src/*` (backend already sends the right events on Channel / `app.emit`; do not touch `lib.rs` or `session_turn.rs`).
- `src/hooks/useSessionManager.ts` — other deferred ownership items (`handleModelVariantWarning` session targeting, `handleSend` transport catch, dead Retry toast) are intentionally NOT part of this plan; keep tests agnostic to toast action labels where noted.
- `src/dev/breakUiFixtures.ts` (its global `emit` fixture path keeps working via kept global `listen`s).
- `runLifecycle.ts`, `subagentActivity.ts` — reuse as-is, no changes.
- Package files / lockfiles (`package.json`, `bun.lock`, `tsconfig.json`, `vite.config.ts`).

## Git workflow

- Branch: `advisor/047-direct-channel-stream-dispatch` (`git switch -c advisor/047-direct-channel-stream-dispatch`).
- Commit: `fix(stream): dispatch Channel events directly without emit bridge` (conventional `fix(...)` style; `git log` has `fix(stream)` / `feat(models)` / `refactor(tauri)` style prefixes).
- Do NOT push or open PR unless instructed. Never use `--no-verify`.

## Steps

### Step 1: Add failing tests driving `onEvent.onmessage` directly

Open `src/hooks/useChatStream.test.ts` and append a new nested `describe("Channel stream dispatch", ...)` inside the outer `describe("useChatStream", ...)` right before its final closing `});` (last line 2171 is outer `});`, line 2170 closes previous inner `describe` — insert your new `describe` block between them so your diff contains ONLY `+` lines and `0` `-` lines).

Add at top of file (new separate import line — do NOT edit existing line 1–7):
- Actually `emit` import: add a new line `import { emit } from "@tauri-apps/api/event";` right after line 2 (pure added line, keeps all existing lines untouched).
- `setFrameSchedulerForTest` is ALREADY imported on line 7 (`import { setFrameSchedulerForTest, useChatStream } from "./useChatStream";`) ✓ — do not touch line 7.

Inside `describe("Channel stream dispatch", () => { ... })`:

1. Setup deterministic frame scheduler and `emit` mock reset (pattern from lines 1356–1379):
   - Local `let scheduledFrames: Map<number, () => void>; let frameHandles: number;`
   - `beforeEach`: initialize `scheduledFrames = new Map(); frameHandles = 0;`, call `setFrameSchedulerForTest({ schedule: (cb) => { const h = ++frameHandles; scheduledFrames.set(h, cb); return h; }, cancel: (h) => { scheduledFrames.delete(h); } })`, and call `vi.mocked(emit).mockReset(); vi.mocked(emit).mockResolvedValue(undefined);` (override outer `beforeEach`'s `mockResolvedValue` default cleanly).
   - `afterEach`: call `setFrameSchedulerForTest(null);` (outer `afterEach` also calls `vi.clearAllMocks()` — both run fine).
   - Local helper `flushFrames()` (`for (const cb of [...scheduledFrames.values()]) cb(); scheduledFrames.clear();`).

2. Local helper to start a run and return `{ runId, deliver }` where `deliver(name, payload)` invokes the captured Channel's `onmessage` inside `act`:

   ```ts
   async function startChannelRun(
     result: { current: { startStream: (o: unknown) => Promise<string> } },
     sessionId: string
   ) {
     await act(async () => {
       await result.current.startStream({
         provider: "openai",
         prompt: "hi",
         model: "gpt-4o",
         sessionId,
       });
     });
     const runId = latestCompleteStreamingRunId();
     const call = [...vi.mocked(invoke).mock.calls]
       .reverse()
       .find(([cmd]) => cmd === "complete_streaming");
     const onEvent = (
       call?.[1] as {
         onEvent?: { onmessage: (m: { name: string; payload: unknown }) => void };
       }
     )?.onEvent;
     if (!onEvent || typeof onEvent.onmessage !== "function") {
       throw new Error("complete_streaming was not given a Channel with onmessage");
     }
     return {
       runId,
       deliver(name: string, payload: unknown) {
         onEvent.onmessage({ name, payload });
       },
     };
   }
   ```

   Type note: `result` returned by `renderHook(() => useChatStream(...))` — passing `result` directly to `startChannelRun(result, "s-1")` with parameter type `{ current: { startStream: (o: never) => Promise<unknown> } }` matches `startBgRun` helper at line 41 (`startStream: (o: never) => Promise<unknown>`); calling `result.current.startStream({ ... } as never)` inside helper (like `startBgRun` line 43–48) avoids generic variance type errors. Use this exact signature so TS strict mode passes without `as any`:

   ```ts
   async function startChannelRun(
     result: { current: { startStream: (o: never) => Promise<unknown> } },
     sessionId: string
   ) {
     await act(async () => {
       await result.current.startStream({
         provider: "openai",
         prompt: "hi",
         model: "gpt-4o",
         sessionId,
       } as never);
     });
     // ... same lookup ...
   }
   ```

   `startStream` returns `Promise<string>` in `useChatStream.ts:1095` (`useCallback(async (opts) => { ... return runId; })`) — `Promise<string>` is assignable to `Promise<unknown>` so `(o: never) => Promise<unknown>` parameter accepts it ✓ (same as existing `startBgRun` at line 41).

3. Add FOUR tests inside this `describe`:

   Test A — `it("delivers Channel tokens, tool calls/results, and done in order without global emit")`:
   - Stateful `let messages: Message[] = [];` and `const onMessages = vi.fn((update: React.SetStateAction<Message[]>) => { messages = typeof update === "function" ? update(messages) : update; });` (pattern at `:2118-2121`).
   - `const { result } = renderChatStream({ sessionId: "s-1", onMessages }); await act(async () => {});`
   - `const { runId, deliver } = await startChannelRun(result, "s-1");`
   - `await act(async () => { deliver("llm-token", { runId, token: "Before tool " }); deliver("llm-tool-call", { runId, id: "call-1", name: "read_file", arguments: { path: "a.ts" } }); deliver("llm-tool-result", { runId, id: "call-1", name: "read_file", result: "file body" }); deliver("llm-token", { runId, token: "after tool" }); flushFrames(); deliver("llm-done", { runId, response: "Before tool after tool" }); });`
     (Flushing frames before `done` is fine — `done` also flushes pending synchronously anyway; calling `flushFrames()` inside `act` is what existing tests do at `:2109`.)
   - Assert:
     - `expect(messages).toHaveLength(1);`
     - `expect(messages[0].content).toBe("Before tool after tool");`
     - `const kinds = (messages[0].blocks ?? []).map((b) => b.kind);` → `expect(kinds).toEqual(["text", "tool", "text"]);` (or check first 2 blocks `text` then `tool` and tool status completed — use `expect(kinds).toEqual(["text", "tool", "text"])` since `appendTextToTurn` merges adjacent text blocks and tool sits between them so there are exactly 3 blocks: text `"Before tool "`, tool `call-1`, text `"after tool"` — verify `TurnBlock` text merging: `appendTextToTurn` merges into last block only if last is text (`:154`); after tool block, last is tool so new text block appended → yes exactly 3 blocks!).
     - find tool block (`messages[0].blocks?.find((b) => b.kind === "tool")`) → `expect(toolBlock).toMatchObject({ id: "call-1", status: "completed", result: "file body" })` (check `TurnBlock` tool field names in `src/types/index.ts` — `useChatStream.ts:797` sets `result: payload.result, status: "completed"` so `result` and `status` field names verified ✓).
     - `expect(vi.mocked(emit)).not.toHaveBeenCalled();` (proves NO bridge roundtrip — fails pre-fix both because `emit` was called and `messages` empty).
     - After `done`, send stale trailing Channel token: `await act(async () => { deliver("llm-token", { runId, token: "LATE" }); flushFrames(); });` → `expect(messages).toHaveLength(1)` and `expect(messages[0].content).toBe("Before tool after tool")` (stale post-terminal dropped via `isStale`).

   Test B — `it("applies verification steps and verdict that arrived before Channel done")`:
   - Stateful `messages`/`onMessages` same as Test A; `renderChatStream({ sessionId: "s-1", onMessages })`, `await act(async () => {})`.
   - `const { runId, deliver } = await startChannelRun(result, "s-1");`
   - Deliver verification steps + verdict BEFORE `done` via global `triggerEvent` (exact simulation of Rust `app.emit` at `lib.rs:1720` and `lib.rs:1748` arriving ahead of Channel `llm-done`):

     ```ts
     await act(async () => {
       triggerEvent("llm-subagent-event", {
         runId,
         parentId: null,
         agent: "verification",
         step: { type: "toolCall", id: "v1", name: "read_file", arguments: { path: "a.rs" } },
       });
       triggerEvent("llm-subagent-event", {
         runId,
         parentId: null,
         agent: "verification",
         step: { type: "toolResult", id: "v1", name: "read_file", result: "ok" },
       });
       triggerEvent("llm-verification", {
         runId,
         status: "pass",
         summary: "Checked",
         concerns: [],
       });
     });
     expect(messages).toHaveLength(0); // not finalized yet
     ```

   - Now deliver Channel `llm-done`:
     `await act(async () => { deliver("llm-done", { runId, response: "Answer" }); });`
   - Assert:
     ```ts
     expect(messages).toHaveLength(1);
     expect(messages[0].verification).toMatchObject({
       status: "pass",
       summary: "Checked",
       activity: { steps: [{ id: "v1", status: "completed" }] },
     });
     ```
     (One tool step `v1` avoids counting ambiguity on phase steps — `activity.steps` is `ToolCallActivity[]` list where toolCall added one step `{ id: "v1", status: "calling" }` and toolResult marked it `"completed"` — matches existing test at `:2141` shape!). Also assert `expect(messages[0].verification?.activity.steps.length).toBe(1)` (proves toolResult merged into existing step `v1` rather than duplicating — `applySubagentStep` case `"toolResult"` reuses step when `hasCall` true, `subagentActivity.ts:33-41` ✓).
   - Pre-fix red behavior: early `triggerEvent` steps hit `completedTarget` undefined → dropped; `llm-verification` `triggerEvent` also finds no target → dropped; then `deliver("llm-done")` calls inert `emit` → `done` never finalizes → `messages` still `[]` → `expect(messages).toHaveLength(1)` fails RED ✓.

   Test C — `it("finalizes Channel llm-error directly and never rejects through global emit")`:
   - `const onErrorToast = vi.fn();` and stateful `messages`/`onMessages`.
   - `vi.mocked(emit).mockRejectedValue(new Error("event bus unavailable"))` (pre-fix `void emit` rejects unhandled → Vitest flags unhandled rejection; post-fix `emit` never called).
   - `renderChatStream({ sessionId: "s-1", onMessages, onErrorToast })`, `await act(async () => {})`, start run.
   - `await act(async () => { deliver("llm-error", { runId, code: "RUNTIME", message: "Provider failed" }); await new Promise((r) => setTimeout(r, 0)); });`
   - Assert `expect(onErrorToast).toHaveBeenCalledTimes(1);`, `expect(onErrorToast.mock.calls[0][0]).toBe("Provider failed");`, `expect(messages).toHaveLength(1)` and `expect(messages[0].error).toBe("Provider failed")` (error path in `finalizeSessionTurn` sets `error: outcome.message` at `useChatStream.ts:512` ✓), and `expect(vi.mocked(emit)).not.toHaveBeenCalled()`.
   - Do NOT assert on `onErrorToast` second arg / action shape (another deferred fix may change Retry toast action — stay decoupled).

   Test D — `it("makes late Channel messages a no-op after unmount")`:
   - `const onMessages = vi.fn(); const { result, unmount } = renderChatStream({ sessionId: "s-1", onMessages }); await act(async () => {});`
   - `const { runId, deliver } = await startChannelRun(result, "s-1");`
   - `act(() => { unmount(); });`
   - Capture `onMessages.mock.calls.length` before calling `deliver` (note `startStream` itself calls `onLiveTurnForSession` not `onMessages` unless `flushPending` on start — `startStream` calls `clearPendingForSession` and `onLiveTurnForSession` only, so `onMessages` calls 0 — record `const callsBefore = onMessages.mock.calls.length;` after unmount to be safe).
   - `act(() => { deliver("llm-token", { runId, token: "late" }); deliver("llm-done", { runId, response: "late done" }); });` — wrap in expect-not-throw or simply run (any throw fails test).
   - `expect(onMessages.mock.calls.length).toBe(callsBefore);` (and `expect(onErrorToast...)` not passed — enough).
   - Pre-fix Test D: `deliver` calls inert `emit` (resolved) → doesn't throw either and `onMessages` 0 calls → Test D might PASS pre-fix — that's fine (it's a regression guard for cleanup of the new handler map); Tests A, B, C are guaranteed RED pre-fix. So in Step 1 red verification expect **at least 3 failing tests (A, B, C) and 0 pre-existing tests failing** (D may pass pre-fix — assert Tests A, B, C fail specifically!). State exact expected red: A, B, C fail; D passes or fails only on no-throw? D passes pre-fix — say "Tests A, B, C MUST fail before fix (Test D is a cleanup regression guard that may pass before fix)".

**Verify Step 1 (red)**:

`bun run test src/hooks/useChatStream.test.ts -t "Channel stream dispatch"` → Vitest runs matching 4 tests: Tests A, B, C FAIL, Test D passes, exit code 1. No unhandled compilation/TS errors (if Vitest reports transform/TS errors instead of assertion failures, fix test helper types only until tests run and fail on assertions).

Also confirm pre-existing tests untouched:
`git diff -U0 -- src/hooks/useChatStream.test.ts | grep '^-' | grep -v '^---'` → outputs NOTHING (exit code from pipeline may be 1 due to grep no-match — check by inspecting empty output, not pipeline exit code alone).

### Step 2: Add `streamHandlersRef` + `pendingVerificationRef` and direct `listenStream` wiring in `useChatStream.ts`

Apply these exact edits in `src/hooks/useChatStream.ts`:

1. Import line 2: change `import { emit, listen } from "@tauri-apps/api/event";` to `import { listen } from "@tauri-apps/api/event";` (do this together with bridge replacement in Step 3 OR right now — do `emit` import removal in Step 3 after bridge edit so file compiles between steps).

2. Refs — immediately after `const optionsRef = useRef(options);` (line 331) add:

   ```ts
   const streamHandlersRef = useRef<
     Map<string, (event: { payload: unknown }) => void>
   >(new Map());
   const pendingVerificationRef = useRef<
     Map<string, { steps: SubagentStep[]; outcome?: LlmVerificationPayload }>
   >(new Map());
   ```

3. In `finalizeRun` (`useCallback`, around lines 582–595), immediately before `return finalizeSessionTurn(sessionId, outcome, runId);` add:

   ```ts
   if (outcome.kind !== "done" && runId) {
     pendingVerificationRef.current.delete(runId);
   }
   ```

   (No new `useCallback` deps needed — `useRef` objects are stable, and `finalizeRun`'s dependency array stays unchanged.)

4. Inside the listener `useEffect`'s async IIFE, immediately after the `track` helper definition (`:617-625`), add:

   ```ts
   // Direct dispatch for invocation Channel messages. The handlers are the
   // exact same callbacks also registered on global listen (for app.emit
   // events, dev fixtures, and legacy/test emitters) so each event source has
   // one code path and production Channel events never round-trip emit().
   const streamHandlers = new Map<string, (event: { payload: unknown }) => void>();
   streamHandlersRef.current = streamHandlers;
   const listenStream = <T,>(name: string, callback: (event: { payload: T }) => void) => {
     streamHandlers.set(name, (event) => callback({ payload: event.payload as T }));
     return track(listen<T>(name, callback));
   };
   ```

5. Immediately after `updateCompletedRunMessage` definition (`:658-668`), add:

   ```ts
   const flushBufferedVerification = (runId: string) => {
     const pending = pendingVerificationRef.current.get(runId);
     if (!pending) return;
     pendingVerificationRef.current.delete(runId);
     // Steps must be applied before the verdict: applyVerificationStep ignores
     // steps once verification status is no longer "running".
     for (const bufferedStep of pending.steps) {
       updateCompletedRunMessage(runId, (message) => ({
         ...message,
         verification: applyVerificationStep(message.verification, bufferedStep),
       }));
     }
     if (pending.outcome) {
       const outcome = pending.outcome;
       updateCompletedRunMessage(runId, (message) => ({
         ...message,
         verification: completeVerification(message.verification, outcome),
       }));
       lifecycle.forgetCompleted(runId);
     }
   };
   ```

6. Convert the 10 Channel stream listeners from `track(listen<...>("...")` to `listenStream<...>("...")`:
   Mechanically, for EACH of the 10 lines listed in the table (`llm-retry-reset`, `llm-token`, `llm-done`, `llm-error`, `llm-cancelled`, `llm-tool-call`, `llm-tool-result`, `llm-reasoning`, `llm-subagent-event`, `llm-model-variant-warning`): replace leading `track(\n            listen<` (or `track(listen<` however formatted) with `listenStream<` and remove its matching one outer `)` at the end of that listener entry (just before the comma separating array items in `Promise.all([...])`).
   - IMPORTANT: do NOT convert `llm-verification`, `approval-requested`, `approval-resolved` — keep them as `track(listen<...>(...))`.
   - Because parentheses are easy to miscount by hand, after converting all 10 run `bunx tsc --noEmit` (or `bun run typecheck`) and fix any paren mismatch until clean.
   - Verify count: `grep -c "listenStream<" src/hooks/useChatStream.ts` should be **11** (1 definition call? Definition is `const listenStream =` — no `<` right after `listenStream` in definition — so `listenStream<` appears ONLY at the 10 call sites → `grep -c "listenStream<"` = **10**!). And `grep -c "track(listen<" src/hooks/useChatStream.ts` or multiline equivalent — check via `rg -U "track\(\s*listen<" src/hooks/useChatStream.ts` → should find exactly **3** remaining multiline calls (`llm-verification`, `approval-requested`, `approval-resolved`). Include both checks in verification below.

7. Modify `llm-done` listener body (now `listenStream<LlmDonePayload>`) to:

   ```ts
   listenStream<LlmDonePayload>("llm-done", (event) => {
     const payload = event.payload;
     const runId = typeof payload === "string" ? null : (payload?.runId ?? null);
     const finalized = finalizeRun(runId, {
       kind: "done",
       response: typeof payload === "string" ? payload : payload?.response,
     });
     if (finalized && runId) {
       flushBufferedVerification(runId);
     }
   }),
   ```

   (Also add `flushBufferedVerification` is a plain const inside same IIFE — used only inside same `useEffect` scope so `useEffect` deps array unchanged — `flushBufferedVerification` uses `updateCompletedRunMessage` and `lifecycle` and `pendingVerificationRef` which are all either already in `useEffect` deps or stable refs ✓. Biome `useExhaustiveDependencies` checks outer `useEffect` deps — `listenStream` and `flushBufferedVerification` are declared inside `useEffect` itself so not external deps ✓.)

8. Modify `llm-subagent-event` listener's `if (parentId == null)` block (`:951-959`) to:

   ```ts
   if (parentId == null) {
     if (agent === "verification" && typeof runId === "string") {
       if (lifecycle.completedTarget(runId)) {
         updateCompletedRunMessage(runId, (message) => ({
           ...message,
           verification: applyVerificationStep(message.verification, step),
         }));
       } else if (lifecycle.isActive(runId)) {
         const entry = pendingVerificationRef.current.get(runId) ?? { steps: [] };
         if (entry.steps.length < 100) {
           entry.steps.push(step);
         }
         pendingVerificationRef.current.set(runId, entry);
       }
     }
     return;
   }
   ```

   (Leave rest of `llm-subagent-event` handler below line 960 unchanged.)

9. Modify `llm-verification` global listener (`:985-995`, still `track(listen<LlmVerificationPayload>(...))`) body to:

   ```ts
   listen<LlmVerificationPayload>("llm-verification", ({ payload }) => {
     if (!payload?.status || typeof payload.runId !== "string") return;
     const runId = payload.runId;
     if (lifecycle.completedTarget(runId)) {
       updateCompletedRunMessage(runId, (message) => ({
         ...message,
         verification: completeVerification(message.verification, payload),
       }));
       lifecycle.forgetCompleted(runId);
     } else if (lifecycle.isActive(runId)) {
       const entry = pendingVerificationRef.current.get(runId) ?? { steps: [] };
       entry.outcome = payload;
       pendingVerificationRef.current.set(runId, entry);
     }
   })
   ```

   (Keep outer `track(...)` wrapper and trailing `)` exactly as it was for `track(listen<...>)`.)

10. Clear maps in effect cleanup paths (all three places so even an unmount that happens BEFORE `Promise.all(listen...)` resolves drops handlers immediately):
    - In `catch (error)` block (`:1052`): add `streamHandlers.clear();` right before `unlisteners.forEach(...)`.
    - In inner `cleanup = () => { ... }` (`:1060`): add `streamHandlers.clear();` and `pendingVerificationRef.current.clear();` as first two statements of `cleanup` body.
    - In the OUTER `useEffect` `return () => { ... }` (`:1072-1083`, which runs synchronously on unmount and currently clears `pendingBySessionRef.current` etc.): add `streamHandlersRef.current.clear();` and `pendingVerificationRef.current.clear();` alongside those ref clears (React runs an old effect's cleanup before running the next effect's body, so clearing `streamHandlersRef.current` here cannot touch a newer effect's map).

### Step 3: Replace `startStream` bridge and remove `emit` import, then run green

In `src/hooks/useChatStream.ts` `startStream`:
1. Replace the comment + `onEvent` block at lines 1109–1116 (including removing the `ponytail:` comment) with:

   ```ts
   // Stream events arrive on this invocation's Channel in send order; dispatch
   // straight to the handlers instead of re-emitting onto the global event bus
   // (which spawns independent async tasks and can reorder terminal events).
   // Global listeners stay registered for app.emit events and dev fixtures.
   const onEvent = new Channel<{ name: string; payload: unknown }>();
   onEvent.onmessage = (message) => {
     streamHandlersRef.current.get(message.name)?.({ payload: message.payload });
   };
   ```

2. Change import line 2 from `import { emit, listen } from "@tauri-apps/api/event";` to `import { listen } from "@tauri-apps/api/event";`.

Run verification:

- `grep -c "listenStream<" src/hooks/useChatStream.ts` → `10` (ten call sites).
- `grep -c "listen<" src/hooks/useChatStream.ts` → prints `4` (1 `listen<T>` inside the `listenStream` helper body + 3 global-only listeners `llm-verification`, `approval-requested`, `approval-resolved` — note `listenStream<` does not contain `listen<`).
- `bun run typecheck` → exit 0.
- `bun run test src/hooks/useChatStream.test.ts -t "Channel stream dispatch"` → exit 0, **4 passed**.
- `bun run test src/hooks/useChatStream.test.ts` → exit 0, ALL tests in file pass (including `unmounting the hook calls each listener's unlisten` asserting 13 listeners, all `triggerEvent`-based tests, coalescing tests using frame scheduler, and existing verification test at line 2117).

If any pre-existing test fails — STOP before touching test expectations. Likely causes to inspect (fix in production code, not by editing old tests):
- Forgot to remove one outer `)` when converting `track(listen` → `listenStream` → syntax/type error (caught by `typecheck`).
- Accidentally converted `llm-verification` to `listenStream` or converted a `parentId == null` branch wrongly so global verification test doesn't update `messages`.
- `flushBufferedVerification` called without `completedTarget` existing: `finalizeRun` only calls `lifecycle.complete` if `message` non-null (`useChatStream.ts:496` — when `done` response non-empty `"Answer"` message is created so target exists ✓); `updateCompletedRunMessage` itself guards `if (!target) return` safely.
- `streamHandlers` map clearing inside inner `cleanup` runs on unmount ✓; if outer `useEffect` cleanup didn't call `cleanup?.()` in your checkout (compare line 1082), also call `streamHandlers.clear()` in outer cleanup — inspect before editing.

### Step 4: Full frontend and commit gates + format touched files

1. Run `bunx biome check --write src/hooks/useChatStream.ts src/hooks/useChatStream.test.ts` — ONLY these two paths (never `.` — repo-wide `--write` forbidden). Baseline these two files are format-clean so this only formats lines you added/changed. Then run `bunx biome check src/hooks/useChatStream.ts src/hooks/useChatStream.test.ts` → exit 0, no errors, no new warnings. (Note `src/hooks/useChatStream.ts` had `// biome-ignore` or complexity suppressions? If a pre-existing suppression or complexity lint triggers on your converted lines — e.g. moving `track(` out didn't change nesting depth so complexity unchanged — check and fix code rather than adding `biome-ignore` unless pre-existing suppression requires it.)
2. Re-run after formatting:
   - `bun run typecheck` → exit 0.
   - `bun run test` → exit 0 (full suite: 608 tests passing at base `40d5598` + 4 = 608 — baseline was 604 so 604 + 4 = 608 ✓).
   - Verify test file has ZERO modified/deleted old lines:
     `git diff -U0 -- src/hooks/useChatStream.test.ts | grep -E '^-[^-]'` → outputs NOTHING. If Biome reformatted any pre-existing line in `useChatStream.test.ts` (shouldn't happen since baseline clean), STOP and inspect — do not leave old test lines modified.

## Test plan

- New tests all in one new `describe("Channel stream dispatch", ...)` appended at end of `src/hooks/useChatStream.test.ts` inside outer `describe("useChatStream")` — pure additions.
- Structural patterns reused from this same test file:
  - Stateful `onMessages` updater harness (`:2118-2121`) for real state transitions on `Message[]`.
  - `captureEvents()` / `triggerEvent` for simulating Rust `app.emit` global events (`llm-subagent-event` verification step, `llm-verification`) — exactly matching how verification reaches frontend in production (`lib.rs:1720, 1748`), contrasted with `onEvent.onmessage` for Channel events.
  - Deterministic `setFrameSchedulerForTest` (`:1360-1379`) so buffered token text never depends on real wall-clock rAF.
- Cases:
  - A: Ordered Channel delivery (`token → toolCall → toolResult → token → done`) lands in exact block order with tool result completed and no `emit` call; post-`done` stale token ignored.
  - B: Cross-transport race where global verification steps + verdict arrive BEFORE Channel `done` — all buffered and applied in correct order (steps first, verdict last, step status `"completed"`, `steps.length` 1).
  - C: Channel `llm-error` finalizes once and calls error toast without touching `emit` even when `emit` mock rejects.
  - D: Post-unmount `Channel.onmessage` messages are dropped without side effects (handlers map cleared on cleanup).

## Done criteria

ALL must hold:

- [ ] `bun run test src/hooks/useChatStream.test.ts -t "Channel stream dispatch"` exits 0 with 4 passed.
- [ ] `bun run test src/hooks/useChatStream.test.ts` exits 0 (all pre-existing tests in file unchanged and passing, including 13 `unlisteners` test).
- [ ] `bun run test` exits 0 (full Vitest suite green).
- [ ] `bun run typecheck` exits 0 and `bunx biome check src/hooks/useChatStream.ts src/hooks/useChatStream.test.ts` exits 0 with no errors and no new warnings.
- [ ] `bun run check:commit` exits 0.
- [ ] `git diff -U0 -- src/hooks/useChatStream.test.ts | grep -E '^-[^-]'` outputs nothing (pure additions to test file — verify via output being empty, not pipeline exit code).
- [ ] `grep -n "void emit\|ponytail:" src/hooks/useChatStream.ts` exits 1 (no matches); `grep -n "import { listen } from \"@tauri-apps/api/event\";" src/hooks/useChatStream.ts` exits 0.
- [ ] `grep -c "listenStream<" src/hooks/useChatStream.ts` prints `10` and `grep -c "listen<" src/hooks/useChatStream.ts` prints `4` (1 inside `listenStream` helper + 3 global-only `track(listen<...>)` events).
- [ ] Only `src/hooks/useChatStream.ts` and `src/hooks/useChatStream.test.ts` modified among source/test files (`git status --short` shows no other modified source files; `src/test/setup.ts`, `src/test/events.ts`, `package.json`, `bun.lock`, `src-tauri/` all untouched).
- [ ] `plans/README.md` status row for plan 047 set to `DONE` (unless reviewer maintains index).

## STOP conditions

Stop and report back (do not improvise) if:

- Drift check non-empty and listener `useEffect` structure, `startStream` bridge, or `finalizeRun` in `useChatStream.ts` differs from excerpts.
- Any PRE-EXISTING test in `useChatStream.test.ts` or `useSessionManager.test.ts` or `AppShell.test.tsx` fails after Steps 2–3 — do NOT edit pre-existing tests, `src/test/setup.ts`, `src/test/events.ts`, or `useSessionManager.ts` to make them pass; report the failing test name and assertion diff.
- TypeScript cannot keep `listenStream` generic inference clean without `any` casts — use explicit generic params (`listenStream<LlmTokenPayload>` etc., which all call sites already have in base) rather than `as any`; if a specific site still fails typing after reading it, STOP and report rather than using `any` or `@ts-ignore`.
- `useEffect` cleanup paths in live code differ from described `cleanup` structure such that `streamHandlers` is not cleared on unmount — report before adding ad-hoc listeners.
- A verification command fails twice after a reasonable fix attempt, or Biome flags a complexity/rule on pre-existing logic you moved without changing its behavior and you cannot satisfy it without a suppression — report instead of adding suppressions.

## Maintenance notes

- **Why global `listen` stays registered for the 10 stream names**:
  1. `src/dev/breakUiFixtures.ts:1496-1545` (dev-only `?data=` BreakUi dataset mode, gated by `import.meta.env.DEV` in `src/main.tsx:23`) drives mock `complete_streaming` by calling global `emit("llm-tool-call")` and `emit("llm-done")`. Keeping `listen` makes that dev harness work with zero fixture changes. Those dev mock streams do not send Channel messages, so no double handling occurs.
  2. Existing Vitest tests (dozens of `triggerEvent("llm-token")` cases and `expect(unlisteners).toHaveLength(13)`) exercise handler logic via global `listen` and keep passing untouched.
  3. In production no code emits `llm-*` stream events on global bus except the dev fixture mock (`rg "emit\(\"llm-" src/` shows only `src/dev/breakUiFixtures.ts` and removed bridge), so real runs never see both paths for one event. `RunLifecycle` terminal states are absorbing anyway.
- **Optional future cleanup (not required now)**: later, migrate `breakUiFixtures` and remaining tests onto a shared handler seam and drop the 10 dormant global `listen` subscriptions so `unlisteners` drops to 3 (`llm-verification`, `approval-requested`, `approval-resolved`). Also move remaining app-wide listeners (`approval-*`, `llm-verification`) into a separate `useEffect` if desired — not needed here.
- **Cross-transport ordering after fix**: Channel `llm-done` now runs `finalizeRun` synchronously inside `onmessage` (one hop from `channel.send` to JS), which records `completedTarget` before `session_turn.rs` even spawns `schedule_verification` in the common case; the `pendingVerificationRef` buffer additionally makes verification robust even if an `app.emit` verification event still overtakes Channel `done` delivery. Buffer is capped at 100 steps/run and cleared on non-done terminal, verdict application, or effect cleanup; `RunLifecycle` itself bounds `completed` targets to 50.
- **Related unselected follow-ups (touch overlapping code — rebase if applied later)**:
  - `handleModelVariantWarning` clearing variant on focused session instead of run's `sessionId` (`useSessionManager.ts:382`), `handleSend` non-DTO transport catch using focused `setStatus`/`resetStream` (`useSessionManager.ts:712`), and dead Retry action on generic `llm-error` toast (`useChatStream.ts:560`) — all remain unselected in this pass. Because `listenStream` uses the same callback bodies, a follow-up plan touching those callbacks should edit them in place inside the `useEffect` handler registrations (they flow to both `streamHandlers` map and global `listen` automatically).
- **Review scrutiny**:
  - Confirm `streamHandlersRef.current` points to the `streamHandlers` Map created in that `useEffect` run and `.clear()` (not reassigning a different map on ref) is called on cleanup — clearing the SAME map instance guarantees `streamHandlersRef.current.get(...)` returns `undefined` after cleanup even if ref was later reassigned by a StrictMode remount effect (on remount, new effect sets `streamHandlersRef.current = newMap` — then old effect's late async `cleanup` running AFTER new effect could `.clear()` only `streamHandlers` local old map, NOT new map — good! Because we clear local `streamHandlers` map object, we never wipe a newer effect's map via the ref! Conversely setting `streamHandlersRef.current = new Map()` in cleanup would risk overwriting newer map — we deliberately call `streamHandlers.clear()` on local map ✓. Also for `pendingVerificationRef` ref: cleanup `pendingVerificationRef.current.clear()` clears shared ref — if old effect cleanup runs after new effect start (React guarantees old effect cleanup runs BEFORE new effect setup on re-run/unmount → safe in React). Mention this nuance to reviewer — our local `streamHandlers.clear()` is safe under StrictMode double-invoke.)
  - Confirm no `emit` import remains (unused import fails `tsc` `noUnusedLocals`).
