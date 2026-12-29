# Plan 043: Abort ACP connection task and kill subprocess group when a turn future drops

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: `git diff --stat 40d5598..HEAD -- src-tauri/src/acp/turn.rs`
> If the in-scope file changed since this plan was written, compare the
> "Current state" excerpts against the live code before proceeding; on a
> mismatch, treat it as a STOP condition.

## Status

- **Priority**: P1
- **Effort**: S
- **Risk**: LOW
- **Depends on**: none
- **Category**: bug
- **Planned at**: commit `40d5598`, 2026-12-23

## Why this matters

Gospel's normal Stop button calls `cancel_streaming` with `{ sessionId, runId }` (`src/hooks/useChatStream.ts:1167` sends `runId: targetRun` whenever a tracked run exists). For ACP external-agent sessions (Factory Droid, Devin, Gemini CLI), run-keyed cancellation aborts the turn's future inside `StreamingRunHandles::run_turn`. Today, dropping that future unregisters the session from `AcpRunRegistry` in `RunGuard::drop`, then `on_cancel()` runs and calls `AcpRunRegistry::cancel_session(sid)` — which looks up `sid` in the registry, finds nothing (already removed by `RunGuard`), and returns immediately without aborting anything. Meanwhile `tokio::task::JoinHandle` drop **detaches** a task rather than aborting it. The ACP subprocess therefore keeps running commands and file edits after Gospel finalized `llm-cancelled` and released the session's in-flight FIFO guard, and no registry lookup can find or kill it later. Turn preemption hits the same drop path.

After this plan, dropping a `run_acp_turn` future at any point after `connection_task` spawn always aborts the spawned connection task, which drops `agent-client-protocol`'s `ChildGuard` and SIGKILLs the child process group before the registry entry is removed and before `on_cancel` or a successor turn runs.

## Current state

- Package manager is **Bun** (`bun.lock`); never use `npm`. Run Rust tests via `cargo test --locked --manifest-path src-tauri/Cargo.toml`. Never pass `--all-features` (would enable dev-only `e2e` feature). Never use `bun test` for frontend tests.
- `src-tauri/src/acp/turn.rs` — owns `ActiveAcpRun`, `AcpRunRegistry`, and `run_acp_turn`. Contains both the bug and `#[cfg(test)] mod tests` at line 1242. It is the ONLY source file modified in this plan.

Verified excerpts from `src-tauri/src/acp/turn.rs` at `40d5598`:

`ActiveAcpRun` and `AcpRunRegistry` (lines 54–93):

```rust
pub struct ActiveAcpRun {
    connection: StdMutex<Option<ConnectionTo<Agent>>>,
    acp_session_id: StdMutex<Option<String>>,
    abort: StdMutex<Option<tokio::task::AbortHandle>>,
    cancelled: AtomicBool,
}

#[derive(Default)]
pub struct AcpRunRegistry {
    runs: StdMutex<HashMap<String, Arc<ActiveAcpRun>>>,
}
```

- `AcpRunRegistry::register(&self, gospel_session_id: &str) -> Arc<ActiveAcpRun>` (line 71, private fn — accessible from child `mod tests`) inserts and returns a fresh `Arc<ActiveAcpRun>` for the session id.
- `AcpRunRegistry::unregister(&self, gospel_session_id: &str, handle: &Arc<ActiveAcpRun>)` (line 85, private fn) removes the map entry ONLY if `Arc::ptr_eq(existing, handle)`. This identity guard prevents a stale run from unregistering a newer run on the same session. Keep it unchanged.
- `AcpRunRegistry::cancel_session(&self, gospel_session_id: &str)` (line 95) does `.remove(gospel_session_id)`; on `None` it returns immediately; otherwise it sets `handle.cancelled = true` and spawns a task that sends `CancelNotification` (250 ms grace) and calls `abort.abort()` on `handle.abort`.

`run_handle` and nested `RunGuard` inside `run_acp_turn` (lines 871–895):

```rust
    let run_handle = request
        .gospel_session_id
        .zip(request.run_registry.as_ref())
        .map(|(sid, registry)| {
            (
                sid.to_string(),
                Arc::clone(registry),
                registry.register(sid),
            )
        });

    struct RunGuard {
        run_handle: Option<(String, Arc<AcpRunRegistry>, Arc<ActiveAcpRun>)>,
    }
    impl Drop for RunGuard {
        fn drop(&mut self) {
            if let Some((sid, registry, handle)) = self.run_handle.take() {
                registry.unregister(&sid, &handle);
            }
        }
    }
    let _guard = RunGuard {
        run_handle: run_handle.clone(),
    };
```

`connection_task` spawn and current `handle.abort` assignment (lines 908, 1087–1096):

- Line 908: `let connection_task = tokio::spawn(connect(agent_config(&binary, &args, &envs), handler, None, move |connection| { ... }));` — the block from line 908 to line 1085 is synchronous construction (`async move` closure body contains `.await`s, but those are inside the spawned closure, NOT awaited by `run_acp_turn`'s outer body before the loop). There is NO `.await` in `run_acp_turn`'s own body between the `tokio::spawn` call and `loop {`.
- Lines 1087–1092:

  ```rust
  if let Some((_, _, ref handle)) = run_handle {
      *handle.abort.lock().unwrap_or_else(|p| p.into_inner()) =
          Some(connection_task.abort_handle());
  }

  let mut connection_task = connection_task;
  ```

- Loop at lines 1093–1107 selects `res = &mut connection_task => { break res; }` vs `maybe_ev = event_rx.recv()`; function returns at lines 1120–1177.

Why aborting the connection task kills the whole subprocess group: `agent-client-protocol` 5.5.1's `connect` future owns a `ChildGuard` (`agent-client-protocol-5.5.1/src/acp_agent.rs:359-382`). `ChildGuard::drop` calls `terminate()`, which runs `signal_process_group(self.0.id(), rustix::process::Signal::KILL)` on Unix (process-group SIGKILL) plus child kill fallback. `tokio::task::AbortHandle::abort()` cancels `connection_task`, so Tokio drops the `connect` future and its `ChildGuard`. Calling `abort()` on an already-finished task is a no-op. `JoinHandle::abort()` works too, but `AbortHandle` can be cloned into `ActiveAcpRun.abort` and `RunGuard` and called synchronously without holding the `JoinHandle` mutable.

Call path in `src-tauri/src/lib.rs` (context only — DO NOT modify `lib.rs`):

```rust
// lib.rs:299-304, StreamingRunHandles::run_turn
let (abort, registration) = futures::future::AbortHandle::new_pair();
let guard = self.register(session_id, run_id, abort);
guard.run.ready.notified().await;
let result = futures::future::Abortable::new(turn, registration).await;
result.unwrap_or_else(|_| on_cancel())
```

When `cancel_streaming` (`lib.rs:2113-2118`) calls `streaming_handles.cancel_run(&run_id)`, the `Abortable` resolves with `Err(Aborted)` and the temporary `Abortable` holding `run_acp_turn` is dropped at line 303's semicolon — BEFORE `unwrap_or_else` invokes `on_cancel` on line 304. `on_cancel` (`lib.rs:1894-1906`) sends `llm-cancelled`, calls `acp_runs.cancel_session(sid)` (misses in map today), and calls `persist_cancelled_turn`. With this plan, `RunGuard::drop` already aborted `task_abort` during future drop before `on_cancel` runs.

Conventions and domain contracts to honor:

- Poisoned `StdMutex` style in this file: `.lock().unwrap_or_else(|p| p.into_inner())`.
- `CODING_STANDARDS.md`: "Does the result still own the session, run, request or revision it changes?" — keep `unregister`'s `Arc::ptr_eq` identity check.
- ADR-0020: "Cancellation teardown kills the subprocess, so a cancelled turn's external session is abandoned; the next turn reseeds."
- Do NOT set `handle.cancelled` in `RunGuard::drop` (it runs on normal exit too; cancellation outcome reporting is already handled by `lib.rs` `on_cancel`).

## Commands you will need

Run from repo root (or executor worktree root).

| Purpose | Command | Expected on success |
|---|---|---|
| ACP turn unit tests | `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib acp::turn` | exit 0, `test result: ok.` |
| New guard tests only | `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib acp_run_guard` | exit 0 after Step 3 (in Step 2 expected to FAIL on assertions) |
| Cancel FIFO/durability tests | `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib cancelled_turn_persistence` | exit 0 |
| Clippy (warnings denied) | `bun run clippy` | exit 0, zero warnings |
| Rustfmt check | `bun run rustfmt` | exit 0 |
| Full Rust suite | `cargo test --locked --manifest-path src-tauri/Cargo.toml` | exit 0, 0 failed |

`.githooks/pre-commit` runs `bun run check:commit` on commit. Never use `--no-verify`.

## Scope

**In scope** (the ONLY files you may modify):

- `src-tauri/src/acp/turn.rs` (move/update `RunGuard` and `run_acp_turn` wiring; add unit tests inside existing `#[cfg(test)] mod tests`)
- `plans/README.md` (only to update plan 043's status row, unless a reviewer maintains the index)

**Out of scope** (do NOT touch):

- `src-tauri/src/lib.rs` (`cancel_streaming`, `run_turn`, `on_cancel`, comments). `lib.rs` already invokes `run_acp_turn` through `run_turn`; fixing teardown in `run_acp_turn` covers run-keyed Stop, legacy session-wide Stop, and preemption at one seam.
- `AcpRunRegistry::cancel_session` graceful `session/cancel` + 250 ms flow — keep unchanged for legacy session-wide cancel.
- `agent-client-protocol` crate, `handle.cancelled` flag writes, `request_permission`, `write_text_file`, or anything in `acp/workspace.rs` (plan 044 touches `acp/workspace.rs` — disjoint from this plan).
- Dependencies or lockfiles (`Cargo.toml`, `Cargo.lock`).

## Git workflow

- Branch: `advisor/043-abort-acp-process-on-turn-drop` (`git switch -c advisor/043-abort-acp-process-on-turn-drop`).
- One commit, conventional style matching `git log`: `fix(acp): abort ACP connection task on turn drop`.
- Do NOT push or open a PR unless instructed. Never use `--no-verify`.

## Steps

### Step 1: Move `RunGuard` to module scope and wire `task_abort` (behavior unchanged so Step 2 tests run red)

In `src-tauri/src/acp/turn.rs`:

1. After `impl AcpRunRegistry { ... }` ends (around line 132), insert the module-private struct and temporary read-only `Drop` body (the temporary `let _ = self.task_abort.is_finished();` counts as a read so `dead_code` won't fire before Step 3, and `Drop` still does NOT abort yet):

   ```rust
   struct RunGuard {
       run_handle: Option<(String, Arc<AcpRunRegistry>, Arc<ActiveAcpRun>)>,
       task_abort: tokio::task::AbortHandle,
   }

   impl Drop for RunGuard {
       fn drop(&mut self) {
           let _ = self.task_abort.is_finished();
           if let Some((sid, registry, handle)) = self.run_handle.take() {
               registry.unregister(&sid, &handle);
           }
       }
   }
   ```

2. Inside `run_acp_turn`, delete the nested `struct RunGuard { ... }`, its nested `impl Drop for RunGuard`, and the old `let _guard = RunGuard { run_handle: run_handle.clone(), };` (lines 882–894). Keep `let run_handle = ...` at lines 871–880.
3. Immediately after `let connection_task = tokio::spawn(connect(...));` (after line 1085's `));`, before the `handle.abort` block), insert:

   ```rust
   let task_abort = connection_task.abort_handle();
   ```

   Replace the existing `if let Some((_, _, ref handle)) = run_handle` block at lines 1087–1090 with (same body except `task_abort.clone()` and guard creation):

   ```rust
   if let Some((_, _, ref handle)) = run_handle {
       *handle.abort.lock().unwrap_or_else(|p| p.into_inner()) =
           Some(task_abort.clone());
   }

   let _guard = RunGuard {
       run_handle: run_handle.clone(),
       task_abort,
   };
   ```

   Leave `let mut connection_task = connection_task;` and `let outcome = loop { ... }` below unchanged.

Verify (compile & unchanged behavior):

`cargo test --locked --manifest-path src-tauri/Cargo.toml --lib acp::turn` → exit 0, all 5 existing tests in `acp::turn` pass. `bun run clippy` → exit 0 (no warnings). Do not commit this intermediate step separately.

### Step 2: Add failing unit tests that prove future drop currently leaves the task running

In `src-tauri/src/acp/turn.rs`, inside `#[cfg(test)] mod tests` (after the `write_request` helper at line 1262), add this helper and three tests verbatim:

```rust
async fn spawn_pending_task() -> (
    tokio::task::JoinHandle<()>,
    tokio::sync::oneshot::Receiver<()>,
) {
    let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
    let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        let _dropped_tx = dropped_tx;
        started_tx.send(()).unwrap();
        std::future::pending::<()>().await;
    });
    started_rx.await.expect("task must start before returning");
    (task, dropped_rx)
}

#[tokio::test]
async fn acp_run_guard_drop_aborts_task_and_unregisters() {
    let registry = Arc::new(AcpRunRegistry::new());
    let handle = registry.register("sess-guard");
    let (task, dropped_rx) = spawn_pending_task().await;

    let guard = RunGuard {
        run_handle: Some(("sess-guard".to_string(), Arc::clone(&registry), handle)),
        task_abort: task.abort_handle(),
    };
    drop(guard);

    let entry_gone = registry
        .runs
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get("sess-guard")
        .is_none();
    let dropped = tokio::time::timeout(Duration::from_secs(2), dropped_rx).await;
    task.abort();
    assert!(entry_gone, "guard drop must unregister its own entry");
    assert!(
        dropped.is_ok(),
        "guard drop must abort the connection task so its future (and ChildGuard) drops"
    );
}

#[tokio::test]
async fn acp_run_guard_drop_does_not_unregister_newer_session_run() {
    let registry = Arc::new(AcpRunRegistry::new());
    let old_handle = registry.register("sess-shared");
    let (old_task, old_dropped_rx) = spawn_pending_task().await;
    let old_guard = RunGuard {
        run_handle: Some(("sess-shared".to_string(), Arc::clone(&registry), old_handle)),
        task_abort: old_task.abort_handle(),
    };

    let new_handle = registry.register("sess-shared");
    let (new_task, _new_dropped_rx) = spawn_pending_task().await;
    let new_guard = RunGuard {
        run_handle: Some(("sess-shared".to_string(), Arc::clone(&registry), Arc::clone(&new_handle))),
        task_abort: new_task.abort_handle(),
    };

    drop(old_guard);

    let old_dropped = tokio::time::timeout(Duration::from_secs(2), old_dropped_rx).await;
    assert!(old_dropped.is_ok(), "old run's connection task must be aborted");
    assert!(!new_task.is_finished(), "old guard must not touch the newer run's task");
    {
        let runs = registry.runs.lock().unwrap_or_else(|p| p.into_inner());
        let current = runs.get("sess-shared").expect("newer run still registered");
        assert!(Arc::ptr_eq(current, &new_handle), "old guard must not remove newer run's entry");
    }

    drop(new_guard);
    new_task.abort();
}

#[tokio::test]
async fn acp_run_guard_drop_without_registry_handle_still_aborts_task() {
    let (task, dropped_rx) = spawn_pending_task().await;
    let guard = RunGuard {
        run_handle: None,
        task_abort: task.abort_handle(),
    };
    drop(guard);

    let dropped = tokio::time::timeout(Duration::from_secs(2), dropped_rx).await;
    task.abort();
    assert!(
        dropped.is_ok(),
        "sessionless runs must also abort their connection task on drop"
    );
}
```

Why these tests compile and fail cleanly on the unmodified code:
- `dropped_tx` is moved into the spawned task's future scope as `_dropped_tx`. Only dropping that future resolves `dropped_rx` (with `Err(RecvError)`). Detaching a `JoinHandle` (or doing nothing in `Drop`) leaves the future pending forever, so the 2s `timeout` returns `Err(Elapsed)` → `dropped.is_ok()` is `false`.
- Note tests 2 and 3 also abort their task via guard once Step 3 lands (so their `timeout` resolves in milliseconds); test 2's `old_task` check would also pass on `JoinHandle` drop alone ONLY if task was aborted — holding `task` JoinHandle variables until after `drop(guard)` guarantees `JoinHandle` drop is NOT what aborts the task. In test 2 `_new_dropped_rx` receiver is intentionally unused (prefix `_` silences unused variable warning).
- Duration and Arc are already in scope via `use super::*;` (`Duration` is imported at top of `turn.rs` — verify line ~20 has `Duration`; `write` tests at line 125 use `Duration::from_millis` so yes).

**Verify (red before fix)**: `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib acp_run_guard` → compiles cleanly and reports **3 failed** (`acp_run_guard_drop_aborts_task_and_unregisters`, `acp_run_guard_drop_does_not_unregister_newer_session_run`, `acp_run_guard_drop_without_registry_handle_still_aborts_task`), taking ~6s (three 2s timeouts). If any test fails to compile, fix the test code until it compiles and fails ONLY on the `dropped.is_ok()` / `old_dropped.is_ok()` assertions.

### Step 3: Make `RunGuard::drop` abort `task_abort` before unregistering

In module-scope `impl Drop for RunGuard`, replace `let _ = self.task_abort.is_finished();` with `self.task_abort.abort();` and add a two-line comment:

```rust
    impl Drop for RunGuard {
        fn drop(&mut self) {
            // Abort before unregistering: dropping run_acp_turn (run-keyed Stop or
            // preemption) cancels the connection task so ChildGuard SIGKILLs the
            // ACP process group before on_cancel or a successor turn runs.
            self.task_abort.abort();
            if let Some((sid, registry, handle)) = self.run_handle.take() {
                registry.unregister(&sid, &handle);
            }
        }
    }
```

(Match module indentation — top-level `impl Drop for RunGuard` is not indented by 4 spaces for `impl` line.)

**Verify (green)**: run all three and confirm expected results:

- `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib acp_run_guard` → exit 0, `3 passed` and finishes in well under 1 second (no 2s timeout elapsed).
- `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib acp::turn` → exit 0, 8 tests pass (5 existing + 3 new).
- `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib cancelled_turn_persistence` → exit 0, all pass.

### Step 4: Format, Clippy, and full backend suite

- `bun run rustfmt` → if it fails only on formatting in your edited file, run `cargo fmt --manifest-path src-tauri/Cargo.toml`, then re-run `bun run rustfmt` → exit 0. After running `cargo fmt`, run `git diff --name-only` and confirm no unrelated files were reformatted (if `cargo fmt` modified any file other than `src-tauri/src/acp/turn.rs`, restore ONLY that unrelated formatting-only file after inspecting — never touch pre-existing user changes).
- `bun run clippy` → exit 0 (`-D warnings` clean).
- `cargo test --locked --manifest-path src-tauri/Cargo.toml` → exit 0 (`952` unit tests passed: baseline `949` at `40d5598` + `3` new, plus 1 `keychain_test` integration test, 0 failed).

## Test plan

- Location: `#[cfg(test)] mod tests` in `src-tauri/src/acp/turn.rs` (Step 2 gives exact code).
- Pattern reference: existing async tests at `src-tauri/src/acp/turn.rs:1264-1342` use `#[tokio::test]` and `Duration` timeouts; `cancelled_turn_persistence_tests` in `lib.rs` tests `StreamingRunHandles` separately (untouched here).
- Cases:
  - Registered session drop → task future dropped AND own session registry entry removed.
  - Stale guard for same session does not unregister newer run (`Arc::ptr_eq` guard) and does not stop newer task.
  - `run_handle: None` (sessionless run) still aborts connection task.

## Done criteria

ALL must hold:

- [ ] `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib acp_run_guard` exits 0 with `3 passed` (in under 1s).
- [ ] `cargo test --locked --manifest-path src-tauri/Cargo.toml` exits 0 with 0 failed tests.
- [ ] `bun run clippy` exits 0 and `bun run rustfmt` exits 0.
- [ ] `grep -c -F "self.task_abort.abort();" src-tauri/src/acp/turn.rs` prints `1` and `grep -c -F "self.task_abort.is_finished()" src-tauri/src/acp/turn.rs` exits 1 (0 matches — temporary Step 1 marker removed).
- [ ] `git diff --name-only` shows only `src-tauri/src/acp/turn.rs` (and `plans/README.md` if you updated status row) among tracked files — `lib.rs`, `Cargo.toml`, `Cargo.lock` are NOT modified (`git diff --exit-code src-tauri/Cargo.toml src-tauri/Cargo.lock src-tauri/src/lib.rs` exits 0).
- [ ] `plans/README.md` status row for plan 043 set to `DONE` (unless reviewer maintains index).

## STOP conditions

Stop and report back (do not improvise) if:

- Drift check is non-empty and live code in `RunGuard`, `run_acp_turn` spawn/loop, or `AcpRunRegistry` differs from the excerpts in "Current state".
- You find an `.await` in `run_acp_turn`'s outer body between `tokio::spawn` and the `loop` that you cannot place guard creation before — report rather than leaving a window where `handle.abort` is `None` or guard is missing.
- Any existing `acp::turn` or `cancelled_turn_persistence` test fails after Step 3 — do NOT remove `self.task_abort.abort()` or delete/weaken an existing test to make it pass; report which test and how it fails.
- A verification command fails twice after a reasonable fix attempt.
- Making it pass seems to require modifying an out-of-scope file (`lib.rs`, `acp/workspace.rs`, etc.).

## Maintenance notes

- **Why `lib.rs` still calls `acp_runs.cancel_session(sid)`**: legacy session-wide cancel (`cancel_streaming` with `run_id: None`) calls `acp_runs.cancel_session(sid)` synchronously *before* aborting the turn handle — that path still sends `session/cancel` and gets its 250 ms graceful stop window before `abort.abort()`. Run-keyed Stop and preemption drop the future directly, and now `RunGuard::drop` aborts `task_abort` synchronously before unregistering. Two comments in `lib.rs` (`:1875-1878` and `:2115-2118`) describe run-keyed teardown as happening in `on_cancel`; teardown now happens even earlier in `RunGuard::drop` during future drop (still strictly before `on_cancel` and before the FIFO releases a successor turn's `ready` notification). Leaving those comments untouched keeps this diff to one file; a maintainer can tidy wording later.
- **Abort semantics**: `AbortHandle::abort()` cancels the Tokio task; process-group SIGKILL runs when Tokio drops the task future (`ChildGuard::drop`), typically within a few scheduler ticks — it is not a blocking `waitpid` inside `Drop` (blocking a runtime thread inside `Drop` would risk deadlock and is intentionally avoided).
- **Review scrutiny**: confirm `_guard` is declared AFTER `connection_task` spawn and covers the entire `loop` and all early `return Err(...)` exits at lines 1120–1148 (it is a function-body local so every return path drops it), and that `handle.abort` in `ActiveAcpRun` receives `task_abort.clone()` at the same early point so `cancel_session` still finds an `AbortHandle` for legacy cancel.
- **Separate related gap NOT covered here**: native shell/skill subprocesses spawned by `run_with_bounded_output` (`src-tauri/src/subprocess_output.rs`) only kill direct child PID on cancel/deadline drop (`kill_on_drop` without `killpg`). That is tracked separately (unselected vetted row 7) and intentionally not mixed into this diff.
