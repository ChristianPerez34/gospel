# Gospel | Step 0: decisions and risks

**Paused for scope review.** 2026-12-13, audit only. No wave selected or started. The [hotspot inventory](hotspot-inventory.md) contains the evidence and dispositions. Ranks are proposals, not observed incidents.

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
