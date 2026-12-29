# Gospel | Step 0: decisions and risks

**2026-12-20: recommend closure after Wave 12 merges.** All nine original ranks have been addressed. [Wave 11](#follow-up-wave-11--skill-optimization-results-d7) and [Wave 12](#follow-up-wave-12--manual-mcp-drafts-d6) cover the remaining defects from the [residual-risk audit](#residual-risk-audit-after-follow-up-wave-10). The sizing decisions below are historical.

**Snapshot.** `audit/architecture-sizing`, isolated sibling worktree `gospel-architecture-sizing`, based on `dev` at `1981cb6bb21ebad33e728462c3a91ec27a76f12f`. The original checkout had untracked `audit/` and `cook/`; neither was copied nor changed. The skill dispatcher did not list `harden-architecture`, so I used its installed `SKILL.md` Step 0 directly. `find-implicit-state-machines` was unavailable; the map is manual. `software-systems-bootstrap` ran in audit mode.

## Sizing decision

Gospel is a single-developer desktop app, but one person can run several Sessions at once, change workspaces and stop or retry work. Size for overlapping tasks in one app, not a multi-tenant service. Protect source files, durable conversation history and correct task attribution before tidying internal structure.

**Cutoff: high impact with a concrete path.** Admit a production-wired action with a specific normal-use sequence that can lose or overwrite work, misattribute a turn, prevent a core action, or leave a multi-item mutation partially applied without a reliable result. Also admit a checked-in feedback gap that systematically skips existing gates protecting those actions. Require both the entry point and the unguarded transition; a large file, hypothetical task drop without a caller, cosmetic drift, or an unmeasured delay does not qualify. Use severity first, then reach, strength of evidence and reuse of an existing owner. CI follows product paths. Reconfirm usage and actual ordering before any later wave; static wiring is not runtime telemetry.

**Proposed order:** 1. cancel through durable stop; 2. overlapping workspace writes; 3. stream finalization by run; 4. Retry/Fork coordinates; 5. archive batch outcomes; 6. verification note ordering; 7. workspace selection and hydration; 8. PR coverage for `dev`; 9. Spock in CI. Below the line, keep deferred risks visible without scheduling them.

| Campaign layer | Decision | Boundary and reason |
|---|---|---|
| Shared primitives | In, narrow | Shared write coordination and run identity where callers share an invariant (#1-3). Exact edits, full-file writes and plan artifacts are different contracts. |
| State ownership | In | Keep Conversation, SessionStore, run registry and workspace provider responsible for their own transitions (#1, #3-7). No new global store. |
| Concurrency | In | Same-session finalization, same-path writes, late async completions and partial batches. Preserve parallelism across unrelated tasks. |
| Pure UI reducers | In, targeted | Only terminal run/focus and workspace request transitions (#3, #7). Keep IPC outside the pure decision and reuse the activity projection. |
| TLA+ | Deferred | Real interleavings, but first extend the existing bounded Spock vocabulary if needed. Revisit only for an interleaving it cannot express or check economically. |
| Lean 4 | Out | No exported finite transition table requiring a separate theorem toolchain. No toolchain installed for this audit. |
| Property / chaos tests | In, bounded | Small generated histories and deterministic reordering of IPC replies, stop/write races and injected store failures. No live providers or unbounded fuzzing. |
| CI ratchets | In, proposed | Existing workflow coverage and model checks only (#8-9). No new CI system, global score target or weakened invariant. |
| Dead-code deletion | Deferred | No standalone deletion clears the cutoff. Prove all callers absent and preserve test value before any removal. |
| Test / CI speedup | Deferred | Sleeps and serial jobs exist; no critical-path or flake measurements justify sharding or removing coverage. |

**Existing formal layer: retain Spock.** `AGENTS.md` requires `spock spec/` for changes to modeled protocols or implementations. Change a modeled action/field only with the matching spec and replay test; never weaken an invariant. Seven bounded results and one abstract proof are not end-to-end guarantees. In particular the handles model stops at registry membership; the history model does not represent client pagination.

## Engineering safeguards scorecard

**Boundaries.** React 18 / TypeScript 5.6 / Vite 6 in `src/` talks through Tauri 2 IPC to one Rust 2021 crate in `src-tauri/` (minimum Rust 1.97.1, toolchain 1.99.1). Bun and Cargo lockfiles are checked in. `README.md` and `docs/releasing.md` target an Apple Silicon macOS alpha. `PRODUCT.md` and `DESIGN.md` describe simultaneous tasks. `CONTEXT.md` and `docs/adr/` define the contracts, not old plan statuses.

**Constraints.** App-global SQLite is distinct from workspace `.gospel/` artifacts (ADRs 0001/0004). Preserve exact replacement (0006), the existing Ask/Auto semantics (0014), failure prompts (0017), direct runtime retries (0018), Conversation ownership of both histories (0019), ACP external continuation and retry restrictions (0020), and separate review modes (0021). Cargo is the version source (0009). No new policy, persistence format or migration is approved.

### Current commands and gates

Present means a concrete check or mechanism was found, not that it passed here. Partial names a coverage limit. Proposed means no change has been made.

| Purpose | Command or trigger | Authority and observed scope | Status |
|---|---|---|---|
| Install / dev | `bun install`; `bun tauri dev`; CI `bun install --frozen-lockfile` | README, `bun.lock`, both workflows. Release pins Bun 1.3.14; PR setup does not specify a Bun version. | Present |
| Format / lint | `bun run format:check`, `bun run lint`, `bun run rustfmt`, `bun run clippy` | `package.json`; PR uses `bunx biome check .`, `cargo clippy --manifest-path src-tauri/Cargo.toml -- -D warnings` and `cargo fmt --manifest-path src-tauri/Cargo.toml -- --check`. | Present |
| Local aggregate | `bun run check` | `bun run typecheck && biome check . && bun run clippy && bun run rustfmt && bun run agent-contracts`; excludes tests, version check and Spock. | Partial |
| Build / version | `bun run build` (`tsc && vite build`); `bun run version:check` | `src-tauri/tauri.conf.json` beforeBuildCommand; `scripts/sync-version.py`; `bun run version:sync:release` generates release metadata, not a check. | Present |
| Behavior | `bun run test`; `cargo test --manifest-path src-tauri/Cargo.toml` | `vitest.config.ts`, `src/test/setup.ts`, in-crate tests and `src-tauri/tests/`. Use Vitest, not Bun's native test runner. | Present |
| Formal | `spock spec/` | `AGENTS.md`, `spock.toml`, `spec/*.spock`; local, no direct workflow invocation. | Partial |
| PR Check | `.github/workflows/pr.yml:3-72` | PRs targeting `main` or `master`; one Ubuntu job runs typecheck, Biome, agent contracts, version, Clippy, fmt and both suites. | Partial |
| Release | `.github/workflows/release.yml:3-74` | `v*` tag, main ancestry, `python3 scripts/sync-version.py --check --tag "$RELEASE_TAG"`, `bun run check`, `bun run test`, `cargo test --locked --manifest-path src-tauri/Cargo.toml`, Tauri macOS packaging. | Present |

| Layer | Status | What decides it today | Limit / cheapest useful evidence |
|---|---|---|---|
| Codebase shape | Partial | `src/main.tsx` -> AppShell; `src-tauri/src/main.rs` -> `lib.rs` command registry -> Session Turn, Conversation and stores. ADR 0019 defines the write owner. | Owner boundaries are not a compile-time IPC contract. A page-to-action case (#4) checks more than another prose rule. |
| Static | Present | Strict/no-unused TypeScript, Biome recommended checks, warning-denying Clippy, rustfmt, version and agent-contract checks. | Biome includes warnings; static types do not order async completions. No new lint rule proposed. |
| Behavioral | Partial | Vitest/happy-dom with mocked Tauri, Rust mock streams, in-memory SQLite, local MCP test server, release smoke checklist. | No desktop round-trip job found. `lib.rs:49-62` substitutes model fetch in unit builds. Pair client scenarios with Rust store assertions for the ranked seams. |
| Formal | Partial | Six specs: `streaming_run_handles`, `conversation_histories`, `command_policy`, `loop_guard`, `code_review_synthesis`, `bounty_scope`. `harness_profile.rs:1081` explicitly replays loop behavior. | No automatic equivalence between models and code. `streaming_run_handles.spock:161-163` explicitly excludes an unbounded proof. See #9. |
| Runtime | Partial | In-flight exclusions, conditional title updates, SQLite transactions, loop/deadline guards, run-tagged events and trace writes (`trace.rs:89`). | The guard lifetime and the durable write need not end together (#1). A persistence warning is not a user-visible save receipt (D1). |
| Feedback | Partial | Rust caching, frozen Bun installs, toolchain pin, PR and tag jobs, `bun run test:watch` locally. | #8-9. No tracked pre-commit, container/dev-shell, coverage threshold or automatic sharding gate found. No hosted branch rules inferred. |
| Judgment | Present | `AGENTS.md`, `CONTEXT.md`, ADRs and `.github/PULL_REQUEST_TEMPLATE.md`; `scripts/check-agent-contracts.mjs` checks lockfile choice, Vitest script and setup-file presence. | The script cannot decide product semantics or prove tests ran. Human decisions remain below. |

### Prioritized feedback proposal, not an implementation

1. **#8, first safeguard improvement:** if `dev` is the integration base, include it in the existing PR trigger. Scope: `.github/workflows/pr.yml` only. Current filter excludes it. Proof: equivalent `dev` PR schedules Code Quality Gates and surfaces a failing existing check; valid PR is green; `main` and `master` still match. Cost: one existing Linux job per matching PR, potentially duplicated on promotion. Rollback: revert just the trigger addition. Confirm branch policy and workflow approval first.
2. **#9:** make the existing `spock spec/` result visible on covered PRs, including proof support. Scope: same workflow; cost: solver setup and cold runs. Proof: a known model violation fails the job and the unchanged baseline passes, without altering checked-in invariants. Rollback: withdraw only the new step. This is not a proposal to replace behavioral tests.

### Judgment register and residual risk

| Decision | Why not mechanical | Evaluation / owner / review |
|---|---|---|
| Accept cutoff and ordering | Reach and cost of a lost edit versus an interrupted task are product priorities. | Maintainer, before authorizing any wave; compare #1-7 with observed desktop use and decide whether to promote deferred items. |
| Meaning of partial success | Already-completed output on save failure, partial archive groups, stale verification and portable agent bindings require product semantics. | Maintainer, before affected work; specify what remains visible after reload and which result wins. Preserve ADRs until explicitly changed. |
| CI coverage | Local git history is not a hosted branch policy. | Repository owner, before #8-9; confirm target branches, workflow cost and required checks. No merge or release authorization. |

### Verification log

| Command | Result | Scope |
|---|---|---|
| `git status --short --branch` | Clean isolated branch before documentation | Original untracked directories excluded. |
| `bun run agent-contracts` | Exit 0, `PASS agent-contracts (A1+A2)` | Harness metadata only. |
| `PYTHONDONTWRITEBYTECODE=1 bun run version:check` | Exit 0, `Verified release version 0.1.0-alpha.2` | Version agreement. |
| `spock --version`; `spock spec/` | Both exit 0; 0.17.0, 8/8 passed | Seven cached model checks; `loop_guard::any_policy` proved 37/37 obligations fresh. Not a cold benchmark. |
| Build, full static and behavioral suites, desktop and hosted CI | Not run | Sizing only. No implementation, React, protocol, spec, dependency or workflow changes. No new gates. |

**Stop:** the next action is human review of the cutoff, rankings and exclusions. No loop, characterization changes, implementation or wave review has begun.

---

# Wave 1 — cancellation durability (hotspot #1)

2026-12-13, same isolated worktree and branch. User authorized one wave on the top-ranked hotspot. Scope: a cancelled turn's Controlled Stop write cannot be overtaken by archive, restore, delete, Retry/Fork, maintenance, or a replacement run — without blocking unrelated sessions or changing public IPC contracts. Wave closed; nothing merged.

## Confirmed bugs fixed

**1. Archive overtakes cancellation persistence — the sizing race, root-caused and closed.** `StreamingRunHandles::cancel` removed the session's registration at signal time, but the Controlled Stop write ran later in the aborted command's tail. `mutate_if_idle` therefore admitted `archive_session` into the gap: the archive copied the still-empty transcript and deleted the live row, after which `record_failure` no-oped on the missing row (`R/conversation/interface.rs:210-213`). The cancelled prompt was gone. Red evidence before the fix: `archive_cannot_overtake_cancelled_turn_persistence` archived `[]` despite the cancellation. Root fix: the registry is now a per-session FIFO of registrations (`R/lib.rs:136-268`). A registration covers the session from `register` until the turn's terminal handling — success persistence or the synchronous Controlled Stop write — has returned, and only the RAII guard drop can remove it. Archive now fails closed inside the cancellation write itself (asserted in the regression test) and succeeds afterwards with both transcript rows present.

**2. Preemption leaked the ACP subprocess (adversarial review, high).** `register` aborts the predecessor's outer future, but `run_acp_turn` spawns its connection work as an independent task; dropping the outer future drops the `JoinHandle`, which detaches rather than cancels. The preempted external agent kept running — unregistered, so even a later Stop could not target it — while the replacement turn started. Fix: the abort callback in `complete_streaming` now triggers `AcpRunRegistry::cancel_session` before persisting (`R/lib.rs` tail of `complete_streaming`). FIFO ordering guarantees the successor has not started or registered a conflicting entry at that point, so the teardown always hits the preempted run. For a user Stop the entry is already gone and the call is a no-op. Residual below: the graceful-teardown window is not awaited.

**3. ACP auth probe widened the cancel-miss window (adversarial review, high, partial).** The discarded-result credential probe awaited *before* registration, so an ACP turn could sit unregistered — invisible to `cancel_streaming` — for the full probe duration. The probe now runs inside the registered turn, where cancellation drops it like any other work. Residual below: the invoke-to-registration gap still exists.

**4. Mutex poisoning escalated through RAII drop (adversarial review, low).** `RunRegistration::drop` panicked on a poisoned registry mutex; a panic inside a destructor during unwinding aborts the process. The registry now recovers poisoned locks via `unwrap_or_else(|p| p.into_inner())`, matching the neighboring ACP registry pattern (`R/acp/turn.rs:77-80`). The map is only mutated in short non-panicking critical sections, so recovery is sound.

## Formal model

`spec/streaming_run_handles.spock` rewritten with the implementation: per-session FIFO queues, permit discipline, registration-identity freshness (`seen`), queue disjointness, and — after the review correctly noted the first draft permitted release without settlement — `release` as a hard consequence of `settle`. The model now structurally forbids the original bug shape (`register → release → mutate` without settling is unreachable). Bounded evidence only: small model, 1,377 distinct states, depth 12, pass. The spec's tail documents what it does not model: cancel delivery to a not-yet-registered invoke, external destruction of command futures, and SQLite write success.

## Adversarial review dispositions

Cold read-only review (fresh session, five lenses) of `/tmp/wave1.diff`. Confirmed findings 2, 3 (partially), and 9 fixed above. The remainder are logged here rather than expanding the wave:

| Finding | Disposition |
|---|---|
| 1 residual: cancel can miss a not-yet-registered invoke because cancellation is keyed by session, not run | **Deferred for sign-off.** Pre-existing race, unchanged by this wave, narrowed for ACP by fix 3. Correct fixes are a run-keyed cancellation contract (IPC change) or documented tombstone semantics — both product decisions. A time-based tombstone was rejected as flaky; an unconditional one would eat legitimate fresh prompts. |
| 2 residual: successor can overlap the preempted/cancelled ACP process's ~250 ms graceful-teardown window | **Deferred for sign-off.** The unbounded leak is fixed; bounded overlap remains because `cancel_session` teardown is async by design. Awaiting teardown inside the callback would serialize external process shutdown into the FIFO — product decision about how much serialization is wanted. |
| 4: persistence failure settles the registration | **Rejected as a wave defect; invariant wording corrected everywhere.** Best-effort persistence with logged failure is explicit ADR-0019 policy and a wave constraint. The established invariant is ordering — no mutation overtakes the write *attempt* — not durability under storage failure. D1 already tracks the product question of visible unsaved state. |
| 5: queued successors observe workspace/skills/agents at execution time, not submission time | **Accepted and documented.** Execution-time binding is the safer semantic: validation can only reject, never over-authorize, and skills load fresh. If product wants submission-time binding (prompt runs in the workspace visible when sent), that is a behavioral contract decision. |
| 6: global registry mutex blocks unrelated sessions during batch mutations | **Deferred.** Pre-existing design, unchanged by this wave; batches are short SQLite transactions. Corrects the wave's overstated "unrelated sessions are never blocked" claim: true of the FIFO, not of the mutation lock. Per-session mutation locking is a candidate for the #5 archive-batch wave. |
| 7: preempted runs get no terminal frontend transition | **Deferred to hotspot #3.** Pre-existing — same behavior before this wave — and inseparable from the run-finalization ownership questions already ranked. Confirm or narrow when that wave opens. |
| 8: webview reload strands backend work with no visible Stop | **Deferred.** Pre-existing lifecycle hole; would need a backend in-flight query plus UI recovery path. |
| Test limitation: ordering tests use deterministic manual polling, not concurrent tasks | **Accepted.** The tests exercise the real `Notify`/guard state machine with deterministic scheduling; wake delivery itself is tokio-covered. Manually polled style matches the module's pre-existing tests. |

## Structural notes

Net diff (uncommitted): `src-tauri/src/lib.rs` +283/-124 including tests and migrated test module; `spec/streaming_run_handles.spock` +112/-47 (163 → 228 lines). No dead code left: `insert`/`remove_if_run_matches` and the map-of-tuples representation are gone, all callers migrated. No new dependencies, no IPC signature changes, no config changes. Public behavior preserved: cancellation resolves `Ok(run_id)`, cancel is idempotent, replacement still preempts, local-only turns stay unregistered.

## Verification log (wave 1)

| Command | Result | Scope |
|---|---|---|
| RED reproduction (pre-fix) | `archive_cannot_overtake_cancelled_turn_persistence` failed with archived transcript `[]` | Proved the race in the unmodified owner + tracer test. |
| `cargo test --locked --lib cancelled_turn_persistence_tests` | 4/4 pass | Archive regression, replacement ordering, middle waiter drop, controlled-stop shape. |
| `cargo test --locked --lib streaming_run_handles_tests` | 8/8 pass | RAII migration of all pre-existing coverage. |
| `cargo test --locked` (full) | 894 passed, 0 failed across 4 binaries | Post-fix gate run, before review fixes; re-run after fixes below. |
| `bun run clippy` | Exit 0, zero warnings | As configured (no `--all-targets`; see deferred note). |
| `bun run rustfmt` / `cargo fmt --check` | Clean | — |
| `bun run test` (vitest) | 542/542 in 42 files | Unchanged frontend; confirms no IPC drift. |
| `bun run agent-contracts` | `PASS agent-contracts (A1+A2)` | — |
| `spock spec/` and `spock --no-cache spec/` | 8/8 both runs; streaming model 1,377 states fresh after strengthening | Bounded model evidence, not proof. |
| `PYTHONDONTWRITEBYTECODE=1 bun run version:check` | `Verified release version 0.1.0-alpha.2` | — |
| Re-verification after review fixes (delegated, read-only) | **All pass.** cargo test 893+1/0 failed across 4 binaries; clippy exit 0 zero warnings; rustfmt clean; `spock spec/` and `--no-cache` both 8/8 with the strengthened streaming model freshly checked at 1,377 states/depth 12; agent-contracts `PASS (A1+A2)` | Confirms the post-review tree, not just the pre-review one. |

**Pre-existing failures unrelated to this wave** (byte-identical to HEAD, files untouched): `bun run typecheck` fails on `useModelPreferences.test.ts:17` (`Array.prototype.at` vs `lib` target); `bun run format:check` fails on `SessionDrawer.tsx:605` and `WorkspaceSwitcher.tsx:141`; biome reports 7 pre-existing warnings. Candidates for a separate cleanup — not wave blockers, not fixed here. Ancillary note: `cargo clippy --all-targets` (not the configured gate) would fail on 9 pre-existing dead-code warnings plus one `cloned-ref-to-slice-refs` in `review/orchestrator.rs:2469` — relevant only if the clippy invocation ever changes.

**Stop:** Wave 1 closed. Awaiting human review of this log — especially the deferred sign-off items — before any further wave.

# Wave 2 — stream finalization and run ownership (hotspot #3)

2026-12-14, stacked branch `harden/wave-2-stream-finalization` in sibling worktree `gospel-architecture-w2`, based on the unmerged wave-1 tip `8556748` (PR #368). User authorized this hotspot over the strictly next-ranked #2, explicitly to absorb wave-1 residuals: session-keyed cancel misses (wave-1 finding 1) and missing terminal transitions for preempted runs (wave-1 finding 7). Scope: exactly one terminal transition per run, keyed by run id, owned backend-side for event truth and frontend-side for rendering — without changing persistence policy or workspace semantics. Wave closed; nothing merged or committed.

## Confirmed bugs fixed

**1. Cancel during a focus switch corrupted the wrong session.** `cancelStreamForSession` sampled `isFocused`/`targetRun` before `await invoke("cancel_streaming")` and applied it after, reading `currentTurnRef` live post-await. A focus switch mid-await wrote the newly focused session's blocks into the cancelled session's message, then `clearCurrentTurn()` wiped the newly focused session's live turn and pending buffers. Red evidence pre-fix: focus-switch test wrote B's content into A's message. Root fix: cancellation is now thin — it sends the run-keyed cancel and performs no finalization at all; the backend's `llm-cancelled` event finalizes keyed by run id, so focus is never on a correctness path (it remains purely a rendering concern).

**2. Pre-stream backend errors leaked the frontend run forever.** Validation failures (missing API key, workspace binding, model selection, agent resolution) returned `Err` before any streaming began and emitted no event; the invoke rejection propagated but nothing removed the run id from the frontend active sets — red evidence: a transport-rejected run still accepted late tokens. Root fix at both ends: every `Err` return from `run_streaming_turn` now passes one emission point that emits `llm-error` keyed by run id (wrapper/inner split in `session_turn.rs`); `startStream` terminates ownership on transport rejection, and structured backend rejections are paired with their authoritative event rather than locally re-finalized.

**3. Preempted runs never produced a terminal transition (wave-1 finding 7, absorbed).** The backend emitted nothing on abort; the frontend only finalized cancels it initiated itself. A preempted run's live turn could persist indefinitely. Root fix: the abort callback in `complete_streaming` emits `llm-cancelled` keyed by run id before ACP teardown and persistence. User cancel and preemption share the single `Abortable` path, so both finalize uniformly; the frontend treats the event as the cancelled terminal outcome exactly once.

**4. Cancel could miss a not-yet-registered invoke (wave-1 finding 1, absorbed).** Cancellation was keyed by session and only matched already-registered runs. Root fix: registrations carry backend run ids, `cancel_streaming` accepts an optional `run_id`, and `cancel_run` either aborts the exact registration or records a tombstone that aborts the registration the moment it arrives — the cancel-miss window is closed structurally, not narrowed. Tombstoned waiters still settle in FIFO order, so wave-1's ordering invariant is untouched. Legacy session-wide cancel remains for compatibility.

**5. Local-only turns could not be cancelled backend-side.** Sessionless turns were never registered, so Stop merely discarded the stream in the UI while the provider kept running (and billing). They now register by run id only: no FIFO permit wait, no mutation-exclusion key, but fully cancel-targetable.

**6. Legacy session-wide cancel could misreport a user Stop as an error (adversarial review, medium).** `cancel_streaming` tore the ACP session down before signalling the abort; the dying process could resolve `ControlledStop` first, surfacing `llm-error` with a Retry toast for a user-initiated stop. Fixed by ordering: the abort flag is signalled first, after which the turn future cannot resolve anything else. (Run-keyed cancel never had this ordering; loop-guard controlled stops correctly remain error outcomes.)

**7. Run-keyed cancel for null-mapped sessions rejected at IPC and leaked the backend run (adversarial review, medium).** `session_id: String` rejected the null session id of a sessionless run; the frontend swallowed the rejection and finalized locally while the backend run kept streaming. `session_id` is now `Option<String>`, ignored when `run_id` is present.

## Formal model

`spec/streaming_run_handles.spock` extended with the implementation: run-keyed cancellation, tombstone creation and consumption, registration entering pre-aborted. All prior invariants preserved (FIFO settlement, no early permit release, mutation exclusion through settlement). Bounded evidence: 3,816 distinct states, depth 15, pass, both cached and `--no-cache`. The spec tail documents what remains unmodeled: sessionless runs, cancel delivery timing external to the registry, SQLite write success.

## Adversarial review dispositions

Cold read-only review (fresh session) of the implementation. Findings 6 and 7 above fixed in-wave. The remainder logged rather than expanding the wave:

| Finding | Disposition |
|---|---|
| RunId-less legacy terminal path terminates every active run on the resolved session, including a successor whose events are in flight | **Logged.** Inherent to the compatibility path — without a run id there is no identity to terminate precisely. Unreachable in production: the backend always sends `runId`. The path exists for legacy/test emitters only. |
| Completed-run index skipped when a done outcome yields no message | **Logged.** Requires empty payload + empty derived text + no blocks; the backend's `EMPTY_RESPONSE_FALLBACK` makes this practically unreachable. |
| Tombstone created when cancel arrives after settlement | **Accepted by design.** Unique UUIDs make false positives impossible; memory cost is one small string per post-settlement cancel. Documented in code. |
| Structured-rejection/event pairing has no safety net if the `llm-error` event is genuinely lost | **Logged, pre-existing class.** Same exposure as `llm-done` loss today; folds into the deferred reload-stranding item below. |

The review independently confirmed the load-bearing properties: exactly-once terminal emission (emit happens inside the final synchronous poll; `Abortable` resolves at most once), ACP teardown ordering (a successor cannot start before the predecessor's `on_cancel` returns), wave-1 FIFO invariants intact, cancelled-turn persistence exactly once, spec fidelity, poison safety.

## Structural notes

Net diff (uncommitted): 7 files +1,227/-505 — `lib.rs` +389-ish including registry rework and tests; `session_turn.rs` wrapper/inner split; `spec` +78; frontend `useChatStream.ts` -641/+~500 net contraction (five asymmetric finalize copies consolidated into one `finalizeRun`); new pure `src/runLifecycle.ts` (+ tests) owns run truth with absorbing terminal states. Dead code removed: `activeRunIdRef`/`activeRunIdsRef`/`runSessionMapRef`/`completedRunsRef` all replaced by the owner. No new dependencies. IPC changes additive only: `cancel_streaming` gains optional `run_id`; `session_id` widened to optional; new `llm-cancelled` event. Frontend test count 542 → 558 (16 new incl. focus-switch race, preemption, exactly-once, transport-orphan, thin-cancel); backend 894 → 906 lib tests. Behavior-contract change requiring sign-off: cancel finalization is event-driven — the Stop button's visible effect now waits for one backend round-trip (milliseconds) instead of being synchronous-local.

## Verification log (wave 2)

| Command | Result | Scope |
|---|---|---|
| RED reproductions (pre-fix, frontend) | 6 failed / 121 passed in targeted run — thin cancel missing runId, focus-switch wrote B into A, preempted run never finalized, transport orphan accepted late tokens, structured retry double-row, structured send double handling | Proved the inventory scenarios in the unmodified frontend. |
| `cargo test --locked` full | **907 passed, 0 failed** (906 lib + 1 integration) | After all review fixes. |
| `bun run test` | **558/558 in 43 files** | After migration; existing cancel tests emit `llm-cancelled`, assertions otherwise intact. Only deliberate changes: listener count 12→13, cancel invoke args gain runId. |
| `bun run clippy` | Exit 0, `-D warnings` clean | Post-fix. |
| `bun run rustfmt` / `cargo fmt --check` | Clean | — |
| `spock spec/` and `spock --no-cache spec/` | **8/8 both**; streaming model 3,816 states fresh | Bounded evidence. |
| `bun run agent-contracts` / `version:check` | PASS / verified | — |
| `bun run typecheck` / `format:check` | Same pre-existing failures as HEAD, nothing new | Unrelated, tracked since wave 1. |

**Deferred items carried or refined:**

1. **Reload stranding (refined).** Webview reload discards frontend run membership while backend turns continue. Refined understanding: completed turns are already persisted backend-side, so transcript reload recovers the data; the real residual is mutation-blocking without visible cause and no way to cancel the zombie. Needs a backend in-flight query + UI recovery — still deferred.
2. **Pre-stream failures persist nothing.** This wave made them emit `llm-error` but deliberately did not extend persistence: whether a validation-rejected prompt belongs in durable history is a product decision (ADR-0017/0019 territory). Consequence: the frontend error row for such failures vanishes on reload. Sign-off requested.
3. **Cancel finalization latency.** Event-driven cancel means the visible stop completes when the backend processes the abort. For a queued successor the `llm-cancelled` waits for FIFO permit order — bounded by the predecessor's settling, except a hung predecessor. Accepted as the price of transcript-order consistency.
4. **Wave-1 residuals unchanged:** ~250 ms ACP graceful-teardown overlap; settlement = write attempt not durability; execution-time workspace binding; global mutation lock breadth.

**Stop:** Wave 2 closed. Awaiting human review of this log — especially the behavior-contract change and pre-stream persistence question — before any further wave. Next by rank would be #2 (concurrent workspace file edits) or #4.

# Wave 3 — concurrent workspace file edits (hotspot #2)

2026-12-14, branch `harden/wave-3-workspace-writes` in sibling worktree `gospel-architecture-w3`, based on `7ca4978` (wave 1 + wave 2 merged content). Strict rank order. Scope: concurrent edits of one workspace file by overlapping sessions must both survive or report conflict — preserving ADR-0006 exact-replacement semantics, permissions, and all path guards. Wave closed; nothing merged.

## Confirmed bugs fixed

**1. Concurrent `source_edit` calls silently lost whole-file content.** Across sessions there was zero write coordination: two calls interleaved read→replace→persist; atomic rename kept the file consistent but last-writer-wins discarded the loser's entire replacement — including regions neither party contested. Red evidence: `source_edit_concurrent_non_overlapping_edits_both_survive` (60 iterations, barrier-aligned threads, distinct anchors) lost one edit in **60/60 iterations** pre-fix, 0 post-fix. Root fix: a process-wide per-canonical-path lock registry (`workspace_tools.rs`), mirroring the `StreamingRunHandles` idiom with poison recovery and eviction; the full read→match→write is one critical section. Non-overlapping edits now both survive; overlapping concurrent edits surface as the existing `no_match` soft conflict (pinned deterministically).

**2. ACP `write_text_file` was a non-atomic truncate-in-place overwrite** — torn writes on crash, no fsync, no permission preservation — and bypassed any coordination with `source_edit` on the same path. Now shares the per-path lock and writes through `write_atomic_replacement` (atomic temp+rename+fsync, mode preservation for existing files, umask-faithful `0o666` for new files, write-through-symlink preserved for valid links).

**3. `write_harness_file` hand-rolled its atomic write with a predictable temp name (adversarial review, medium).** `.{file}.tmp.{pid}.{counter}` via `File::create` follows planted symlinks — a local actor could redirect the write — and it never preserved existing file modes. Fixed in-wave by delegating to the shared helper; ~40 lines of dead machinery removed.

## Formal model

None added — documented decision: mutual exclusion over a single primitive is below the modeling cutoff, and no existing spec covers these protocols. Bounded stress + deterministic ordering tests carry the evidence instead.

## Adversarial review dispositions

| Finding | Disposition |
|---|---|
| Harness-write duplication/symlink plant | **Fixed in-wave** (bug 3). |
| Case-insensitive filesystems: two case spellings of a not-yet-existing file produce different lock keys; same for hardlinked paths | **Logged.** Real but bounded: trigger requires differing spellings of one file, consequence is a lost update not a tear (rename atomicity), and closing it needs filesystem-dependent case normalization + inode keying. Documented as a known limit of the advisory mechanism. |
| Dangling-symlink write-through: rename now replaces the dangling link itself rather than creating its target | **Logged, arguably safer.** The old behavior could create files outside the workspace; the claim wording corrected, behavior kept. |
| Blocking `std::Mutex` inside async tool bodies stalls a worker thread during the critical section | **Accepted.** Deadlock-safe (no awaits, no nesting while held), matches the codebase's blocking-`std::fs`-in-async precedent; `spawn_blocking` plumbing not justified. |
| canonicalize→lock TOCTOU vs external actors; NAME_MAX temp-prefix edge; new tempfile error text in ACP path | **Logged.** Advisory intra-Gospel coordination is the documented scope; error text verified unparsed upstream. |

The review independently verified: critical-section coverage, registry hygiene (eviction race sound, poison recovery, drop ordering), atomic-write correctness (same-dir temp, fsync ordering, unix mode handling), no contract drift in soft-failure shapes, and test determinism.

## Structural notes

Net diff (uncommitted): `workspace_tools.rs` and `acp/turn.rs` only, roughly +520/-50 — lock registry + RAII handle, three choke points wired, shared atomic-write helper, 9 new tests. No new dependencies (`tempfile` already present), no IPC changes, no contract changes. Out-of-scope documented limits: shell/git/MCP writes, human editors, other processes — advisory intra-Gospel coordination only.

## Verification log (wave 3)

| Command | Result |
|---|---|
| RED: concurrent non-overlapping edits | 60/60 iterations lost one edit pre-fix; 0 post-fix, stable across 3 re-runs |
| `cargo test --locked` full | **916 passed, 0 failed** (915 lib + 1 integration) — rerun 915/915 after review fix |
| `bun run test` | 558/558 in 43 files — unchanged frontend |
| `bun run clippy` / rustfmt | clean / clean |
| `spock spec/` | 8/8 (unchanged models) |
| agent-contracts / version:check | PASS / verified |
| typecheck / format:check | same pre-existing HEAD failures only, nothing new |

**Deferred item carried:** the review flagged a pre-existing gap (not wave-3): ACP `validate_existing_ancestors` checks ancestors only — a leaf symlink pointing outside the workspace escapes containment on write-through. Candidate for a future wave; logged for sign-off.

**Stop:** Wave 3 closed. Next by rank: #4 (Retry/Fork across paginated histories).

# Wave 4 — Retry/Fork across paginated and pruned histories (hotspot #4)

2026-12-14, branch `harden/wave-4-retry-fork-histories` in sibling worktree `gospel-architecture-w4`, based on dev tip `0ae58ee` (waves 1-3 merged). Scope: message actions must target the turn the user actually clicked regardless of pagination, pruning, and display/model-history divergence — preserving stale rejection, tool-pair integrity, and ADR-0020 ACP restrictions. Wave closed; nothing merged.

## Confirmed bugs fixed

**1. Valid actions falsely rejected Stale in paginated transcripts.** Coordinates were counts over the frontend's *loaded window* interpreted as absolute positions: 21 prompt/reply pairs with a 40-row first page yields 20 loaded user rows vs 21 actual — every action rejected. Red evidence: `twenty_one_pair_paginated_retry_of_the_latest_turn_is_not_stale` failed pre-fix with the exact stale error. Root fix: coordinates are now absolute display-transcript positions (`promptTranscriptIndex`), with `SessionTranscriptPage` carrying `user_turn_total` so the freshness check compares full-transcript counts.

**2. Wrong-coordinate acceptance — the dangerous direction.** The same count-based integer independently indexed the display transcript AND the model history, which diverge under pruning, legacy display-only failures, and failure-row asymmetry. When counts coincidentally aligned, retry truncated the wrong turn — red evidence: `legacy_failure_paginated_coordinate_does_not_truncate_the_wrong_model_turn` left model history at length 8 instead of 10, silently dropping completed turn `p4`. Worse, `is_latest_fork` was derived from client count equality, so a mid-thread fork could read as latest and attach external ACP state containing *future* turns. Root fix: the display→model-history translation happens once, server-side (`resolve_display_prompt` in slicing.rs), inside `mutate_if_idle`, with exact prompt/response anchor verification — wrong-coordinate acceptance is structurally impossible; `is_latest` derives from server-resolved transcript state.

**3. Rehydrated legacy failures could never be retried.** `transcriptPageToMessages` dropped `error`/`controlled_stop`/`prompt_in_model_history`, so reloaded rows lost the metadata retry detection depends on. Now propagated; red-then-green covered by `retries a reloaded legacy failure row by transcript coordinate`.

**4. Orphaned assistant tail re-entered retry context (adversarial review, medium).** Pruning is message-granular and can cut mid-turn, leaving a turn's assistant tail whose prompt is gone. Retrying that boundary turn resolved to a cut point that *included* the orphan tail — the retried prompt was appended after its own stale response. Fixed: truncated retry history starts at the first complete retained user-turn prompt. Regression: `retrying_turn_whose_prompt_was_pruned_mid_turn_drops_orphan_tail` red pre-fix, green post-fix.

## Formal model

`spec/conversation_histories.spock` unchanged — and that is the interesting result: the spec already modeled retry/fork as display-position operations; the *implementation* had diverged from it. Post-fix the implementation matches the model at turn granularity (161 states, depth 9, fresh `--no-cache`). Documented blind spot: the model cannot express partial turns, so pruning's sub-turn granularity is outside its reach either way.

## Adversarial review dispositions

| Finding | Disposition |
|---|---|
| Orphaned-tail retry cut | **Fixed in-wave** (bug 4). |
| Spec turn-granularity blind spot | **Logged.** Aligning means turn-boundary pruning — changes retention behavior; product decision. |
| Error precedence swaps (`TurnUnavailable` before `ResponseMismatch`; ACP mid-thread guard after anchor verification) | **Logged as defensible but model-facing.** Sign-off requested — retry loops keying on error kinds may observe different ordering. |
| Phantom-row ordinal drift in `resolvePromptTranscriptIndex` | **Logged.** Fails closed via anchor verification; the identical-repeat edge is semantically equivalent for retry. `llm-error` finalization never removes the user row (wave-2 design), so the phantom case is narrow. |
| Dead `failed_response` wire field | **Removed in-wave** — wire contract shrinks. |
| ACP latest-fork attach runs after the idle guard releases | **Logged.** Cross-instance only; same-client covered by `messageActionPendingRef`. |
| Just-in-time transcript read adds one IPC round trip per action | **Accepted.** Mutation remains guarded by view-snapshot freshness count + anchors; backend never trusts client resolution. |

The review independently verified: backend re-derives everything from one consistent read inside the idle guard; single-integer dual-column indexing eliminated; divergence arithmetic correct for whole-turn cases across all combinations; anchor checks make wrong-coordinate acceptance impossible; `Stale` still meaningful in both directions; wire migration complete.

## Structural notes

Net diff: 9 files +998/-203 (plus review-fix removals). IPC contract change (internal): `turnCount` → `promptTranscriptIndex`, `failedResponse` removed, `SessionTranscriptPage` gains `user_turn_total`. One behavioral addition: a just-in-time transcript read before mutation resolution. The old missing-prompt recovery branch in `transcript_through_prompt` is gone — mismatches now fail closed (unreachable in practice since `record_failure` writes the user row first).

## Verification log (wave 4)

| Command | Result |
|---|---|
| RED evidence | 3 backend/frontend scenarios red pre-fix (21-pair stale, wrong-turn truncation length 8≠10, reloaded legacy failure); orphan-tail test red pre-fix |
| `cargo test --locked` | **920 passed, 0 failed** post-fixes |
| `bun run test` | **562/562 in 43 files** |
| clippy / rustfmt | clean / clean |
| `spock spec/` + `--no-cache` | 8/8 both; conversation_histories 161 states fresh |
| agent-contracts / version:check | PASS / verified |
| typecheck / format:check | same pre-existing failures only |

**Stop:** Wave 4 closed. Next by rank: #5 (archive/restore/deletion batch partial completion) — smaller surface — or #6/#7.

# Wave 5 — archive/restore/deletion batch partial completion (hotspot #5)

2026-12-14, branch `harden/wave-5-archive-batches` in sibling worktree `gospel-architecture-w5`, based on dev tip `288d72a` (waves 1-4 merged). Scope: batch archive/restore/delete must never leave silent partial state — every item attempts, every failure itemizes, lists always reload. Wave closed; nothing merged.

## Semantics decision (sign-off requested)

**Best-effort with itemized results at every level**, chosen over atomic batches: atomicity would let one stale row veto everything the user asked for — strictly worse than the bug being fixed. Batch commands now return `{succeeded, failed: [{id, reason}]}`; the UI aggregates one itemized toast. Flagged as the wave's one product-flavored decision.

## Confirmed bugs fixed

**1. Cross-workspace batches silently stopped after the first group.** `ensureSessionWorkspaceActive` compared against the render-time-captured workspace: processing group B then group A never switched back, backend validation rejected, the handler bailed mid-batch with earlier groups committed and **no toast at all**. Red evidence: `expected ['ws-2'] to deeply equal ['ws-2','ws-1']`. Fix: loop-local workspace tracking threaded through every batch handler. The cold review caught that **export** had the same defect in concatenation form (aborting mid-export discarding payloads) — fixed in-wave with a discriminating regression test.

**2. Mid-batch item failure aborted the remainder with no itemization and no reload.** Store loops aborted on first error; `reloadArchiveData` ran only on success, leaving lists showing already-committed items. Red evidence both. Fix: store loops continue-on-error with honest reasons (`session is a draft`, `already archived`, `session not found`, ...); reload moved to `finally` on all paths.

**3. Re-click during a batch invoked it twice.** `archiveActionsDisabled` was plumbed but hardwired `false`. Wired to real in-flight state; review extended coverage to export/import/expired-delete/maintenance, closing the delete-expired-during-batch-delete gap.

**4. Archive batch semantics vs in-flight turns.** `mutate_if_idle` refused the whole group for one running session. Now exclusion-based (`mutate_excluding_in_flight`): running sessions itemize as `session is running`, everything else archives — wave-1 no-overtaking invariant fully preserved (exclusion computed inside the registry lock; registration between check and mutation is impossible because registration takes the same lock — independently verified by the cold review).

**5. Auto-archive cross-workspace starvation (adversarial review, medium).** Any itemized failure became a wholesale `Err`, skipping all later workspaces forever and misreporting committed work as total failure. Fixed with per-workspace failure isolation; retention-delete conservative behavior preserved exactly (any archive failure still skips the permanent delete).

## Adversarial review dispositions

| Finding | Disposition |
|---|---|
| Export workspace tracking (high) | **Fixed in-wave** (part of bug 1). |
| Auto-archive starvation (medium) | **Fixed in-wave** (bug 5). |
| Re-click gap for sibling actions (low) | **Fixed in-wave** (part of bug 3). |
| Registry lock held across batch — ms-scale Stop delay | **Logged.** Same accepted pattern as wave 1; batches are short SQLite transactions. |
| Drawer selection clears optimistically rather than per-succeeded-id | **Logged.** Cosmetic; precise reconciliation needs broader callback coupling. |

The review independently verified: exclusion handoff race-free, delete cascades clean (FK ON DELETE CASCADE), no wrong-workspace binding possible (INSERT...SELECT preserves stored workspace_id), itemized honesty down to duplicate ids, backward-compat shim cannot misfire, single-session commands unchanged, restore correctly needs no idle guard.

## Verification log (wave 5)

| Command | Result |
|---|---|
| RED evidence | cross-workspace stall, missing itemization/reload, double-invoke — all red pre-fix |
| `cargo test --locked` | **929 passed, 0 failed** post-fixes |
| `bun run test` | **567/567 in 43 files** |
| clippy / rustfmt / biome | clean |
| `spock spec/` + `--no-cache` | 8/8 both |
| agent-contracts / version:check | PASS / verified |
| typecheck / format:check | pre-existing failures only; SessionDrawer format failure incidentally fixed |

**Environmental note:** verification was interrupted by a 100%-full disk (145 GiB main-checkout target cache); resolved with user approval by cleaning merged waves' worktree build artifacts (~47 GiB reclaimed).

**Stop:** Wave 5 closed. Next by rank: #6 (verification note ordering) or #7 (workspace switching/snapshot ownership).

## Follow-up wave 1 — verification note ordering (#6)

2026-12-19 · base `71eb0d0` (quality gates #375 merged) · `harden/verification-notes`

**Confirmed bug.** Two eligible responses schedule background checks. With the original note loop extracted unchanged, `verification_notes_follow_schedule_order_not_completion_order` failed: B created a concern, then A's pass resolved it. The next prompt contained only the unrelated user note. Existing streaming adapter tests exercise scheduling for eligible responses and successful source edits. No live provider was invoked.

**Ownership.** Register before spawning. A new verification replaces the previous ticket for that session. Only a matching ticket can reconcile notes. The store holds the registration lock through a single SQLite read/plan/write transaction. No database lock spans the provider call. Per-run UI events remain independent. Shared note readers and inserters now accept a connection so they also work inside the transaction.

**Independent review.** The first design allowed a failed database registration to leave a stale worker eligible. Replaced it with process-local tickets, tested with SQLite in query-only mode. Archive, deletion and draft cleanup invalidate tickets. The planner now uses a set instead of quadratic comparisons, deduplicates concerns, replaces outdated failure summaries and clears failures on a newer concerns verdict. No schema change or backfill. Code and tests: +240/−75 (net +165).

**Decisions for review.** Latest scheduled check wins, not latest actionable result or every message. A timeout preserves committed context without reviving superseded checks. This can discard an older, still-pending concern; the original message still receives its verdict. Tests pin this choice. Ordering covers one desktop SessionStore, not independent processes sharing a database. A worker dropped without completion can leave one inert entry per affected session until replacement, removal or restart.

**Evidence.** `cargo test --locked --manifest-path src-tauri/Cargo.toml verification`: 12 passed including both completion orders, prompt content, session isolation, archive/restore and injected second-write failure. `bun run check:commit`, `bun run check:push`, `bun run build` passed: 567 frontend tests, 931 Rust unit tests plus one integration test, 8/8 Spock models, version and agent contracts. Existing models do not cover note reconciliation; the SQLite tests enforce this invariant.

## Follow-up wave 2 — workspace snapshots (#7)

2026-12-19 · base `937b365` (verification notes #376 merged) · `harden/workspace-snapshots`

**Confirmed bugs.** Four deterministic tests failed before the change. The provider accepted an older list/active pair after a confirmed switch; a failed readback returned `true`; delayed writes left both backend and UI on the earlier target. In AppShell the archive drawer showed the new workspace's two archived and zero expired sessions, then accepted seven expired sessions from the previous workspace. These are mocked IPC reproductions, not reports of real deletions.

**Ownership.** The shared provider orders mutations and their readbacks, rejects inconsistent snapshots, and invalidates stale reads. Session selection accounts for workspace changes initiated outside the chat. AppShell shares one history reload path for effects, auto-archive events and manual operations, with a per-request guard and workspace-scoped metadata. Existing background turns remain independent.

**Scope.** Ordering is per mounted desktop provider. No cross-process coordination or backend command contract change. A write followed by a failed read can already have committed: retry reads current state rather than repeating the write. Existing backend workspace binding remains authoritative. No Spock model covers frontend IPC ordering; the hook and AppShell tests exercise these schedules.

**Independent review.** Removed the second queue in session selection and tested B → C → picker against the real provider. Superseded readbacks cannot authorize a transcript fetch. Archive operations exclude competing workspace navigation; a failed group invalidates the batch's assumed workspace. Cleanup needs confirmed metadata, including for unscoped archives. Metadata clears before a reload. The picker retains Retry even after toast dismissal. Workspace IPC has a 15-second deadline per write/read phase. A timed-out native write cannot be cancelled; a late success triggers another read, not a forced switch back. A hung archive operation itself still depends on its native command returning.

**Verification.** `bun run check:commit`, `bun run check:push`, `bun run build`, `bun run test`, `git diff --check origin/dev` passed. Final frontend suite: 575 tests in 43 files. Rust: 931 unit tests plus one integration test. Spock: 8/8. React Doctor reported no changed-file issues (score 69). Code and tests +483/−172, net +311. No migration; deploy or revert the frontend as one change.

## Follow-up wave 3 — MCP import atomicity (D6)

2026-12-19 · base `d44f833` (workspace snapshots #377 merged) · `harden/mcp-import-atomicity`

**Confirmed bug.** Settings → MCP → Import calls `apply_import_mcp_servers` via `useMcpServers`. A connection mutex serialized callers but each SQL statement committed separately. `cargo test --locked --manifest-path src-tauri/Cargo.toml mcp_import_rolls_back` failed before the fix: after an injected error inserting the second server's state, two servers were visible instead of the original one.

**Ownership.** `AppConfigStore` claims the preview with `DELETE … RETURNING`, applies the selected changes through existing helpers on the same transaction, and returns the summary only after commit. Failed transactions restore the preview, configuration, trust and diagnostics. Tests cover failure during a mixed overwrite/create, failure consuming the preview, retry with the original token, trust revocation on success and rejection of replay. No schema change.

**Independent review.** Three adjacent findings addressed. The stored preview now includes a private fingerprint of each matched configuration, checked under the apply transaction. Intervening edits and legacy previews lacking a baseline require a fresh preview before overwrite. The panel clears obsolete selections and rejects late preview responses. New preview creation retains the latest 32 pending entries across windows; older previews must be regenerated. Clear dismisses the UI, not the stored token. The bound is by count, not elapsed time.

**Scope.** The unit is one preview application. Existing skip/overwrite choices stand. A lost response after commit requires a reload; replay cannot duplicate that import. Existing partial imports are not repaired. Import does not write external credentials or launch servers. The frontend already retains the preview on an apply error. No existing Spock model covers this SQLite transaction.

**Verification.** `cargo test --locked --manifest-path src-tauri/Cargo.toml import` passed 14 tests. `bun run check:commit`, `bun run check:push`, `bun run build` and `git diff --check origin/dev` passed. 576 frontend tests, 933 Rust unit tests plus one integration test, 8/8 Spock models, agent contracts and version checks passed. React Doctor flagged two lifecycle warnings: deactivation intentionally discards the preview and the loading reset is guarded inside `finally` so stale requests cannot clear a newer request. Code and tests +250/−38, net +212.

## Follow-up wave 5 — credential writes (D5)

2026-12-20 · base `2b569a2` (MCP import #378 merged) · `harden/credential-writes`

**Evidence.** Wave 4 showed Settings can invoke `save_custom_provider` while `set_api_key` is pending (mocked IPC). With fake keys in an isolated config directory, the Rust built-in/custom save pair lost one key in 32/32 simultaneous trials and 0/32 serial controls. Both saves reported success. The mixed save/delete regression also failed before the fix. Replaying the pair after the fix lost 0/32 in each schedule. These are synchronized trials, not estimates of desktop incidence.

**Ownership.** `keychain::update_credential` holds one process-wide mutex from before reading the map through atomic replacement. Provider keys and namespaced secrets share that map, so their saves and deletions must share the lock. UI guards cannot coordinate the two panels. Readers see a complete snapshot. Same-key mutations follow lock acquisition order. External writers and separate processes are outside this guarantee. No format change or recovery of previously lost keys.

**Independent review.** No blocking findings. Named the lock consistently with the MCP store and expanded the test to include a registered custom provider alongside a built-in provider, both deletion paths and an unrelated retained key. Four isolated rounds reduce scheduling sensitivity; the barrier synchronizes starts, not file reads.

**Verification.** 20 targeted Rust tests passed. Commit and push gates, build and diff checks passed: 576 frontend tests, 934 Rust unit tests plus one integration test, 8/8 Spock models, agent contracts and version checks. No existing model covers credential file writes. Code and tests +67/−21, net +46.

## Follow-up wave 6 — transcript recovery (D8)

2026-12-20 · base `95c5965` (credential writes #379 merged) · `harden/transcript-recovery`

**Evidence.** Three regressions failed before the fix. A rejected `get_session` showed the new-chat greeting in AppShell and allowed the hook to invoke `complete_streaming` for the existing task. A malformed transcript in SQLite produced a successful empty page. The frontend tests mock IPC; the Rust test uses the in-memory store.

**Ownership.** Conversation parses the stored array once for paging and returns its existing transcript error on invalid JSON or a non-array. Export projections retain their fallback. The session manager validates first pages, evicts failed requests by identity and publishes cursors and totals only for the current selection. Failed or pending history blocks send, retry, fork and loading earlier pages. The inline retry reopens the same task. A valid empty page unlocks the composer. A background reply cannot substitute for an incomplete first read.

**Independent review.** Retained the retry target across session-list refreshes, rejected malformed message rows, and made the 84- and 240-message development fixtures return real pages matching their totals. Shared the UI action guard and cache failure handling. Tests cover a disappearing list row, same-task recovery, malformed and missing responses, and a late failure after selecting another task.

**Scope.** No migration or repair of damaged history. A persistent read error stays visible; an IPC call that never settles remains pending. The existing role/text heuristic for merging identical live replies is deferred. No Spock action changed: the histories model covers saved turn outcomes and slicing, not frontend read readiness.

**Verification.** 139 targeted frontend and four targeted Rust tests passed. Commit and push gates, build and diff checks passed: 579 frontend tests, 935 Rust unit tests plus one integration test, 8/8 Spock models, agent contracts and version checks. React Doctor reported no changed-file issues. Code and tests +280/−99, net +181.

## Follow-up wave 7 — model preferences and session agents (D3)

2026-12-20 · base `b39f6dd` (transcript recovery #380 merged) · `harden/preference-consistency`

**Evidence.** Four mocked IPC regressions failed before the fix. A read rejection or malformed stored value triggered migration over unknown preferences. A picker edit issued a whole-snapshot write before the first read resolved. After a rejected agent clear, the next send used General instead of the saved reviewer. The audit also forced reversed writes; this demonstrates a frontend ordering gap, not observed desktop IPC timing.

**Ownership.** The picker applies choices immediately but orders reads, legacy migration and writes in one hook. Only a missing SQLite row permits migration. Failed reads block writes until a later edit retries the read. Failed writes roll back, with later choices reapplied to the last confirmed snapshot. Session rows supply the displayed agent, sends and retries. Persisted tasks publish changes only after success; pending saves disable actions for that task. A list already in flight cannot undo a confirmed change, including a clear.

**Independent review.** Distinguished inaccessible local storage from missing legacy data and displayed the loaded preferences with pending edits before writes settle. Removed the redundant draft agent input and shared the reviewer fixture. Tests include delayed hydration, a queued edit after rejection, legacy recovery and stale list delivery.

**Scope.** Ordering is per mounted desktop shell. Independent windows are not coordinated. A hung command can still delay later writes. Invalid saved data is preserved, not repaired. No schema or IPC contract change. Session model and variant rollback remain separate. No existing Spock model covers these frontend schedules.

**Verification.** 164 targeted frontend tests passed. Commit and push gates, build and diff checks passed: 586 frontend tests, 935 Rust unit tests plus one integration test, 8/8 Spock models, agent contracts and version checks. React Doctor reported no changed-file issues. Code and tests +319/−96, net +223.

## Follow-up wave 8 — autonomy policy snapshots (D9)

2026-12-20 · base `2789429` (preference consistency #381 merged) · `harden/autonomy-snapshots`

**Decision: defer.** The follow-up wave 4 audit forced an old Ask response to arrive after a successful Auto update in mocked IPC. The hook accepted that stale response. The corresponding native tests below found no settled disagreement. This does not establish an ordering guarantee. Keep the broker authoritative and revisit if a desktop trace shows a mismatch or the IPC transport or command execution model changes.

**Setup.** Temporary macOS 26.3 debug harness with Tauri 2.12.6 and Wry 0.57.2. A separate app identifier and a fresh in-memory `ApprovalBroker` replaced normal startup. The webview mounted the real React provider under Strict Mode and used the production policy commands. No provider sessions, shell commands or pending approvals were involved. No IPC delays or response reordering were injected.

| Schedule | Trials | Result |
|---|---:|---|
| After initial load, call refresh then set mode without awaiting the first call | 100 | No reversed completions or stale snapshots |
| Set opposite modes back to back | 100 | No reversed completions; final mode matched the second request |
| Set mode and add/remove a fixture deny rule, in both orders | 100 per order | No reversed completions or stale snapshots |
| Reset broker to Ask, remount provider, click the real TopBar toggle on the next timer task | 200 | Provider reported loading at every click; broker and display settled on Auto every time |

**Measurement.** For the paired calls, alternate the target mode each trial, record promise completion order, await both, read the broker again and compare the full policy with the rendered hook state after 5 ms. For the TopBar runs, use AppShell's toggle expression, await the mode update, read the broker again and compare the mode and button text after 10 ms. Neither series needed a delayed recheck. The separate control run passed 62 tests across the policy hook, AppShell, TopBar and SettingsStudio.

**Limits.** One host, one webview, synthetic interactions. The loading flag does not prove that a read had captured the old value at click time. These checks cover settled UI state, not transient renders, other platforms, failed IPC, or resolution of real approvals. The temporary harness was removed. No production, policy or model changes.

**Review and verification.** Independent evidence and standards reviews found no blockers. The repository records the procedure and counts but does not include the temporary probes or raw logs for exact replay. The push gate (including 8/8 Spock models), frontend build and restored desktop debug build passed.

## Follow-up wave 9 — restored transcripts (D8)

2026-12-20 · base `c31924b` · `harden/transcript-reconciliation`

**Confirmed display bug.** Open a saved task, send another question, return from the overview while it runs, receive the same answer again, then archive, restore and reopen. The AppShell regression with mocked IPC displayed two answers before archive and only one after restore on the base. A separate temporary SQLite `SessionStore` probe wrote the two successive transcripts and verified all four rows survived archive and restore under the original ID. The frontend reused its first read, hiding the entire second turn regardless of reply text.

**Fix.** When synchronizing a nonempty focused transcript to the session list, `useSessionManager` evicts that session's cached first page. Background completions already evict theirs. Hover prefetch still serves the first selection. A restored task with no in-memory messages now reads the saved transcript.

**Still deferred.** The earlier hook probe supplied a running task with its messages manually emptied. In AppShell, a session-list refresh during the run preserved the prompt and reselecting the task issued no second `get_session`. Sends are blocked during initial loading, and archive skips running tasks. No normal path tested put a first-page read in flight alongside a live completion for that task. The role/text overlap heuristic remains unverified; revisit with a trace showing both operations for the same ID.

**Review and verification.** Independent spec review distinguished the metadata refresh from a transcript read. Standards review found no violations; the stateful archive fixture stays local. The regression passed with the fix. Commit and push gates, build and React Doctor changed-file checks passed: 587 frontend tests, 935 Rust unit tests plus one integration test, 8/8 Spock models. No modeled action or field changed.

## Follow-up wave 10 — model discovery (D4)

2026-12-20 · base `e6b34bb` · `harden/model-discovery`

**Confirmed race.** With two configured providers, click Sync and hide Anthropic before OpenAI finishes fetching. The visibility change starts an ordinary availability read. It can return the previous OpenAI list from a still-valid cache. That newer request supersedes Sync, so the UI keeps one OpenAI model even after Sync discovers a second. A temporary Rust `ModelRegistry::get_or_fetch` probe returned `old` during a forced fetch of `new`. The AppShell regression used real Settings controls with mocked IPC matching that schedule and failed on the base.

**Fix.** `useModelAvailability` tracks the active Sync promise. A provider change supersedes the old settings snapshot immediately but waits for Sync to settle before reading availability. Only the latest waiting request reads again, including after a rejection. A second Sync click remains a no-op. Waiting at the snapshot boundary also covers providers that have not yet started fetching.

**Limits.** Ordering is per mounted hook. A stalled Sync delays later availability reads. The UI has one guarded forced-refresh entry point. No ordinary desktop path was found that aborts a Rust fetch leader or launches multiple simultaneous forced requests from that hook. Those separate audit probes do not justify changing Rust cache or cancellation behavior.

**Review and verification.** Independent behavior and standards reviews found no blockers; clarified the provider fixture name. Both the Settings regression and rejection recovery test passed. 70 targeted tests, 589 frontend tests, 935 Rust unit tests plus one integration test, 8/8 Spock models, commit and push gates, build and React Doctor changed-file checks passed. No modeled action or field changed.

## Residual-risk audit after follow-up wave 10

2026-12-20 · `dev` at `9dd9efe` (#384 merged) · `audit/hardening-closeout`

**Decision: keep open for two focused fixes.** The original nine ranks are covered by waves 1–5, verification notes (#376), workspace snapshots (#377) and quality gates (#375). The remaining work below meets the original lost-work cutoff. Reassess closure after both fixes; do not expand either into a general subsystem rewrite.

### 1. Skill optimization results (D7)

**Lost rejection history.** In AppShell, open the command palette → Optimize skill, enter a skill with a hold-out task and click Optimize. Leave the command pending, close the panel, reopen it and optimize the same skill. Two `optimize_skill_from_sessions` calls were pending before either was released. `useStagedSkills` owns `optimizing` only for the life of the panel. The Rust command runs asynchronously and both runs can reach `skill_opt.rs::conclude_optimization`.

For each of 32 distinct skill names in a temporary workspace, release two threads at a barrier. Each calls `record_rejected_edits` with a distinct append edit, current score 1 and candidate score 0. Join both successful calls and read back with `load_rejected_edits`. **32/32 trials retained only one of two records.** Each rename is atomic, but both writers can read the same prior array. The barrier synchronized starts, not the individual reads and writes. This does not measure frequency during real model calls.

**Wrong score beside an adoptable candidate.** No concurrency required. Call `conclude_optimization` for one skill with means 0.5 → 1.0, then for a different candidate with 0.5 → 0.0. The staged file still matched the accepted candidate byte for byte. `list_staged_skills` returned `staged=true`, `has_rejected=true` and `candidate_mean=0.0`. Both branches write the same report; `SkillOptPanel` places the latest scores beside the earlier staged diff and Adopt button. The gate itself rejected the second candidate correctly.

**Acceptance.** Preserve both successful rejection records for the same workspace and skill. Verify the score shown with an adoptable diff belongs to that candidate or is absent, including after a later rejection. Retain explicit adoption and the strict gate in ADR 0011. A panel-only busy flag cannot protect the stored artifacts.

### 2. Manual MCP server drafts (D6)

**Newer draft discarded.** In `McpSettingsPanel`, add a URL and click Add and connect. Let creation and trust succeed, hold `set_mcp_server_enabled` pending, then click Add and paste a second URL. The second value was present before the first request resolved. After success the editor was gone. `saveDraft` clears the current draft and editing ID unconditionally after awaiting its own operation. The native enable command awaits `McpRuntime::connect_and_report`, so no out-of-order IPC delivery is required.

**Acceptance.** A completed save must not erase later input or another server's edit. Cover creation and editing, failure with retry, and the normal unchanged-draft success case. This probe showed unsaved input loss, not deletion of a saved server or a rollback failure in the separate import transaction.

### Remaining dispositions and evidence limits

- **D1–2:** #332 is closed as completed, but `lib.rs` still installs `store: None` on session-store initialization failure. Do not infer an in-memory fallback from issue status. Keep storage policy and portable agent identity as product decisions. `ArchivedSessionExportItem` still omits the workspace-local agent binding.
- **D3–5, D8–9:** Retain the prior limits: model/variant rollback beyond the tested case, discovery cancellation and multiple forced fetches, cross-process credential writes, a live completion during first-page loading, and native policy response reversal. No new reproduction for those schedules. The earlier reload/run recovery and workspace-write limitations remain recorded in waves 2–3.
- **D10:** [#384 CI](https://github.com/ChristianPerez34/gospel/actions/runs/50684153066) spent 7m39s of 9m14s in push checks. One aggregate timing cannot attribute a bottleneck to the two 1.1s waits or justify sharding. X1–4 remain outside this audit.
- **Method:** Four temporary probes on the merged base. `bun run test` exercised AppShell and the MCP panel with mocked IPC; `cargo test --lib` exercised the real skill artifact functions on disk. The two layers were tested separately, without a live optimizer or MCP endpoint. The probes were removed after recording the failures. No runtime or protocol changes in this audit.
- **Verification:** Independent evidence and standards reviews found no blockers. After removing the probes, the build and push checks passed: 589 frontend tests, 935 Rust unit tests plus one integration test, and 8/8 Spock models. These passing suites do not cover the new failures.

## Follow-up wave 11 — skill optimization results (D7)

2026-12-20 · base `6796066` (#385 merged) · `harden/skill-results`

**Regression.** Four checks failed on the base: one of two concurrent rejections disappeared, malformed history was silently replaced, a rejection changed an accepted candidate's scores, and manual restaging inherited unrelated scores. The paired test now verifies two distinct records for each of 32 synchronized starts.

**Fix.** Reuse the workspace path lock around the entire `rejected.json` read/append/replace operation, including direct commands. Only a missing file starts an empty buffer. Optimization conclusions serialize publication at the staged skill path after model calls finish. A rejection updates the report only when no candidate is staged. Accepted reports include a digest of the staged text; listing compares it with the bytes used for the preview. Missing, legacy or mismatched reports leave staged scores blank. No migration, automatic adoption or selection gate change.

**Limits and review.** Independent review confirmed the one-process boundary: different desktop processes sharing a workspace can still race. The lock protects publication, not duplicate model work. Stage and report remain separate atomic replacements; an interruption can leave a candidate without a matching score. The standards review suggested sharing digest computation between writer and reader; implemented.

**Verification.** 39 skill optimization tests passed, including rejection-only scores, legacy reports and existing adoption and path checks. Commit and push checks, build, 589 frontend tests, 938 Rust unit tests plus one integration test and 8/8 Spock models passed. No existing model covers skill artifacts.

## Follow-up wave 12 — manual MCP drafts (D6)

2026-12-20 · base `ea1b682` (#386 merged) · `harden/mcp-draft-preservation`

**Regression.** With the enable command held pending, a new draft or further typing in the same draft disappeared when the original connection finished. A delayed update also closed a different server's editor. All three panel tests failed on the base.

**Fix.** The editor tracks its submitted draft separately from current input. Only a successful save of the still-current revision closes it. A new editor owns its own save. If creation succeeds, later edits target the returned server ID. A failed update retains input for retry. Creation, trust and enable remain separate backend operations.

**Review.** Independent review caught an incomplete recovery: updating a partially created row alone did not approve or enable it. After trust or enable fails, **Approve and connect** now saves the displayed configuration to that ID, then requests trust and enable. Tests verify both failure points, corrected input, command order and a single creation. Ordinary edits do not take this approval path. Re-review found no blockers. Split the draft scenarios and grouped editor copy by mode after standards and React Doctor feedback.

**Verification and scope.** 38 targeted tests with mocked IPC, 595 frontend tests, 938 Rust unit tests plus one integration test, 8/8 Spock models, build, commit and push checks passed. React Doctor reported no changed-file issues. No modeled action changed. Recovery requires a returned creation ID and a mounted editor; this is not durable draft storage or a guarantee of remote endpoint health.

**Closure assessment.** The audit's two lost-work paths now have regression coverage. After integration, close the campaign at the original cutoff. Keep the inventory's product decisions and unconfirmed schedules deferred until a policy decision or a new reproduction warrants work.
