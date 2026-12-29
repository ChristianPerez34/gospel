# Plan 046: Protect `.gospel` policy artifacts from agent writes and gate skill adoption on verified report

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: `git diff --stat 40d5598..HEAD -- src-tauri/src/workspace_tools.rs src-tauri/src/skill_opt.rs src/components/SkillOptPanel.tsx src/components/SkillOptPanel.test.tsx`
> If any in-scope file changed since this plan was written, compare the
> "Current state" excerpts against the live code before proceeding; on a
> mismatch, treat it as a STOP condition.
>
> **Independent-review addendum (2026-12-24, execution review rounds 1–2)** — three hardening requirements learned during independent review and incorporated into the executed guard:
> 1. **Lowercase path before matching** (`path_to_slash(relative).to_ascii_lowercase()`): macOS default APFS is case-insensitive, so `CHECKPOINT.APPROVED`, `SCOPE.YAML`, `.gospel/SKILL-OPT/...` resolve to the protected targets (`is_secret_like` precedent).
> 2. **Block `checkpoint.approved` / `checkpoint.pending` as ANY path segment under `.gospel/bounty/`** (`rendered.starts_with(".gospel/bounty/") && rendered.split('/').skip(2).any(|s| s == "checkpoint.approved" || s == "checkpoint.pending")`): `checkpoint_state` checks `.exists()` (true for directories) before `checkpoint.pending`, so a descendant path like `.../checkpoint.approved/bypass.md` must never create a directory named `checkpoint.approved`. Checkpoint markers only exist at `.gospel/bounty/runs/<id>/checkpoint.{approved,pending}` (`sanitize_run_id` strips `.` and `/`), so all blocked literals are under `.gospel/bounty/`.
> 3. **Run the canonical guard on the prospective canonical target BEFORE `fs::create_dir_all(parent)`**: lexical guards miss symlink aliases (`.gospel/bounty-alias/runs/run-1/checkpoint.approved/bypass.md`, or a symlink directly to `runs/run-1`), and creating parent dirs before the canonical check creates the protected marker directory on disk even when the subsequent file write is blocked. Walk `resolved.absolute_path` components from `access.canonical_root` (`push` each component; if `fs::symlink_metadata` is `Ok`, replace with `fs::canonicalize`) to compute the exact target path without filesystem side effects, strip `access.canonical_root`, and run `harness_control_write_block_reason` on it before `create_dir_all`; keep the post-`create_dir_all` canonical check too. Also verify `adopt_skill` canonical staged-path lock key matches `conclude_optimization` (it does).

## Status

- **Priority**: P1
- **Effort**: M
- **Risk**: MED
- **Depends on**: none
- **Category**: security
- **Planned at**: commit `40d5598`, 2026-12-23

## Why this matters

Two trust boundaries under `.gospel/` are currently open to the agent that they exist to constrain:

1. **Bounty human-authorization artifacts (`write_harness_file`)**: `write_harness_file` is a no-approval tool that writes anything under `.gospel/`, and is explicitly granted to custom network agents including built-in `bug-bounty` (`src-tauri/src/harness_profile.rs:528-554`). Those same agents hold `http_request`, whose only per-request human gate is the threat-model checkpoint (`checkpoint_state(run_dir) == Pending` check in `src-tauri/src/bounty/http_tool.rs:544-547`, commented `"capability-enforced, not prompt-enforced"`). `checkpoint_state` (`src-tauri/src/bounty/checkpoint.rs:49-57`) checks `checkpoint.approved` **first** and returns `Approved` even when `checkpoint.pending` still exists. So an agent (including after prompt injection from an untrusted web response) can call `write_harness_file` for `.gospel/bounty/runs/<run-id>/checkpoint.approved` and immediately continue `http_request` in the **same turn** with no human click — this is distinct from ADR-0016's accepted caveat about whether the agent calls `bounty_checkpoint` at all; it forges the human's approval marker. Similarly `write_harness_file` can overwrite `.gospel/bounty/scope.yaml` (or `scope.yml`) with `authorized: true`, arbitrary `in_scope` hosts, `allow_private_hosts: true` (disables private-IP checks in `ScopeDnsResolver`, `http_tool.rs:86-92`), `allow_mutations: true`, and `auth_profiles` using `env:` secrets — which `BountyHttpTool::new` reloads from disk on the next profile/turn construction (`http_tool.rs:74-76`, `harness_profile.rs:531`).
2. **Skill optimization staging and adoption**: `write_harness_file` can also write `.gospel/skill-opt/<name>/SKILL.md`, `report.json`, and `rejected.json` (forging staged candidates, scores, or erasing negative-feedback rejection history that Wave 11 serialized against races). On top of that, `adopt_skill` (`skill_opt.rs:930-944`) checks only YAML frontmatter name validity before copying staged `SKILL.md` into `.agents/skills/<name>/SKILL.md` — it never checks `report.json`, `staged_digest`, or the Selection Gate condition. And `SkillOptPanel` renders an enabled **Adopt** button labeled "Ready to adopt" for ANY `skill.staged` even when `list_staged_skills` found a digest mismatch and blanked the scores (`skill_opt.rs:896-899`, `SkillOptPanel.tsx:137-164`). Clicking Adopt then writes unverified, non-gate-passing text into `.agents/skills` where it becomes an active `SKILL.md` injected into future system preambles (`SkillCache` reloaded at `lib.rs:3039-3041`). Even in Auto mode where shell could touch files outside `write_harness_file`, verifying report digest on adoption prevents adopting unreviewed bytes.

After this plan:
- `write_harness_file` refuses (returns `success: false, reason: "blocked"`) on `.gospel/bounty/scope.yaml`, `.gospel/bounty/scope.yml`, any `checkpoint.approved` / `checkpoint.pending` marker under `.gospel/bounty/`, and anything under `.gospel/skill-opt/` — checked on BOTH the normalized lexical path and the canonical path (so `.gospel` symlink aliases into `.gospel/bounty` are caught). Normal notes/plans under `.gospel/` (including `.gospel/PLAN.md` and bounty run notes like `.gospel/bounty/runs/<id>/recon.md`) remain writable.
- `adopt_skill` verifies `report.json` exists with `staged_digest == sha256(skill_md)` and `candidate_mean > current_mean` (the exact Selection Gate accept rule) under the same per-path publication lock used by `conclude_optimization`, and does not touch the discovered skill on mismatch.
- `SkillOptPanel` only offers **Adopt** (and labels "Ready to adopt") for verified candidates with means and `candidate_mean > current_mean`; unverified staged files get an explicit label and no Adopt button. Clicking Adopt never produces an unhandled promise rejection.

## Current state

- Package manager is **Bun**; frontend tests run via **Vitest**: `bun run test <file>` (`vitest run <file>`) — never `bun test`.
- Lockfile unchanged in this plan (`Cargo.lock` and `bun.lock` not touched) — use `--locked` for Cargo.

### `write_harness_file` (`src-tauri/src/workspace_tools.rs`)

- `WriteHarnessFileArgs { path: String, content: String }` at line 1721 (`#[derive(Debug, Deserialize)]`, fields private to module — tests in same file access them directly).
- `WriteHarnessFileTool::call` (lines 1772–1890): builds `access = WorkspaceAccess::new(&self.workspace_root)?`, trims path, computes `let normalized = normalize_path(&PathBuf::from(trimmed_path));` and `let relative_str = path_to_slash(&normalized);` (lines 1784–1785).
- `.gospel/` prefix check at lines 1787–1792:

  ```rust
  if !relative_str.starts_with(HARNESS_PREFIX) {
      return Ok(harness_failure(
          "blocked",
          &format!("Path must be under .gospel/ prefix. Got: {}", trimmed_path),
      ));
  }
  ```

  (`HARNESS_PREFIX` is `".gospel/"` — verify at top of file; block reason literal is `"blocked"`).
- Then content cap check (line 1794), `access.resolve_path(Some(trimmed_path))` (line 1804), `validate_harness_write_target` (line 1818), `fs::create_dir_all(parent)` (line 1834 — creates parent dirs BEFORE our canonical check unless we place canonical check right after `canonical_parent` is computed and before write — `create_dir_all(parent)` at line 1833 happens BEFORE `canonical_parent` at line 1843; it creates only empty dirs under `.gospel/` which is harmless, but if you can move or keep order simply keep existing order and do canonical check right after line 1864 `canonical_parent.starts_with(&canonical_gospel)` check and before line 1868 `workspace_write_lock`), then `canonical_parent` check (lines 1842–1864):

  ```rust
  let canonical_parent = match write_target.parent() { /* fs::canonicalize(parent) */ };
  if !canonical_parent.starts_with(&canonical_gospel) {
      return Ok(harness_failure("blocked", "Resolved path escapes .gospel/ via symlink."));
  }
  ```

  (Read exact lines 1841–1875 before editing — `write_target` is `&resolved.absolute_path` at line 1841; `write_atomic_replacement` writes at line 1874.)
- `validate_harness_write_target` (lines 1905–1946) checks each existing component's canonical path starts with `access.canonical_root.join(".gospel")` — so `.gospel` symlinks pointing to `.gospel` subdirs (e.g. `.gospel/bounty-alias` → `.gospel/bounty`) PASS `validate_harness_write_target`, which is why we must also check the canonical target's workspace-relative path against the control-file rules.
- `ResolvedPath` fields (lines 192–199, same module): `absolute_path: PathBuf`, `relative_path: PathBuf`, `exists: bool`, `is_dir`, `is_file`, `is_symlink`. For existing targets `resolve_path` sets `absolute_path` to fully canonicalized path (`:272-292`); for non-existing targets it sets `absolute_path` to lexical `normalized` (`:324`).
- `access.canonical_root: PathBuf` is private field of `WorkspaceAccess` (`:204`), accessible in this same file (used at `:1909`).
- Helpers in same file: `harness_failure(reason: &str, message: &str) -> WriteHarnessFileOutput` (`:1948`, sets `success: false`, `reason: Some(reason.to_string())`), `path_to_slash(path: &Path) -> String` (`:2291`), `normalize_path` (`:2266`, collapses `.`/`..` lexically).
- Tests pattern (`:4327-4345`): `let tool = create_write_harness_file_tool(dir.path().to_path_buf());` then `tool.call(&mut ToolContext::default(), WriteHarnessFileArgs { path: ..., content: ... }).await.unwrap()`.

### Skill optimization (`src-tauri/src/skill_opt.rs`)

- `use crate::workspace_tools::workspace_write_lock;` already imported at line 6.
- `OptimizationReport` (`:755-760`, module-private `struct`):
  ```rust
  struct OptimizationReport {
      current_mean: f64,
      candidate_mean: f64,
      staged_digest: Option<[u8; 32]>,
  }
  ```
  `staged_digest(md: &str) -> [u8; 32]` (`:762`) computes `Sha256::digest`.
- `write_report` (`:766-790`) and `read_report(workspace: &Path, skill_dir: &Path) -> Option<OptimizationReport>` (`:792`) — `read_report` reads `skill_dir.join("report.json")`.
- Gate (`evaluate_selection_gate`, `:661-684`): `GateVerdict::Accept` returned ONLY when `!current.is_empty() && !candidate.is_empty()` and `candidate_mean > current_mean` (`:672`, ties reject).
- `conclude_optimization` (`:535-589`):

  ```rust
  let verdict = evaluate_selection_gate(current_scores, candidate_scores);
  validate_skill_name(name)?;
  let stage = validate_workspace_path(workspace, &staged_skill_path(workspace, name))?;
  let publication = workspace_write_lock(&stage);
  let _guard = publication.lock();
  match verdict {
      GateVerdict::Accept { current_mean, candidate_mean } => {
          let staged = stage_skill(workspace, name, candidate_skill_md)?;
          write_report(workspace, name, current_mean, candidate_mean, Some(candidate_skill_md))?;
          // staged_path: Some(...)
      }
      GateVerdict::Reject { current_mean, candidate_mean, .. } => {
          let rejected = record_rejected_edits(workspace, name, edits, current_mean, candidate_mean)?;
          if !stage.try_exists()... {
              write_report(workspace, name, current_mean, candidate_mean, None)?;
          }
          // staged_path: None — NEVER overwrites report.json when a stage exists
      }
  }
  ```

  So an accepted staged candidate always has `report.json` with `staged_digest == Some(sha256(candidate))` and `candidate_mean > current_mean`, and later rejections on the same skill leave that report intact while a stage exists.
- Lock helper (`workspace_write_lock` in `workspace_tools.rs:2190`): returns `WorkspaceWriteLock` (RAII handle). `let lock = workspace_write_lock(&path); let _guard = lock.lock();` (`lock()` returns `std::sync::MutexGuard<'_, ()>` handling poisoning internally at `workspace_tools.rs:2168-2170`, no `.unwrap()` needed). Lock key is canonical path (`workspace_write_lock_key`), so `validated_staged` (returned by `validate_workspace_path` from `canonical_root.join(relative)`, `:704-725`) resolves to the SAME mutex as `conclude_optimization`'s `stage`. `adopt_skill` never acquires `rejected.json`'s lock and never calls `stage_skill`/`conclude_optimization`, and `WorkspaceWriteLock::lock` is not reentrant — never call `stage_skill` inside a `adopt_skill` lock (we don't). Critical section is fully synchronous (no `.await` — `adopt_skill` is a sync `fn`).
- `list_staged_skills` (`:896-914`):

  ```rust
  let report = read_report(workspace, &entry.path()).filter(|report| {
      staged == staged_md.is_some()
          && report.staged_digest == staged_md.as_deref().map(staged_digest)
  });
  // ... means populated from report, None when filtered out ...
  ```

  When report digest mismatches, `current_mean`/`candidate_mean` in returned summary are `None` (`:910-911`).
- `adopt_skill` (`:930-944`) and `SkillOptIoError` (`:690-699`):

  ```rust
  #[derive(Debug, Error, Clone, PartialEq, Eq)]
  pub enum SkillOptIoError {
      #[error("skill name is invalid")]
      InvalidName,
      #[error("staged skill is missing")]
      MissingStage,
      #[error("discovered skill is missing")]
      MissingSkill,
      #[error("skill optimization IO failed: {0}")]
      Io(String),
      // check remaining variants in file before adding one
  }
  ```

  `lib.rs:3039` calls `skill_opt::adopt_skill(...).map_err(|e| e.to_string())` — IPC error type is `String`, so adding a `thiserror` variant changes no IPC signature.
- Existing `stage_skill` call sites in tests: only TWO tests call `adopt_skill` after manual `stage_skill` without report:
  - `staging_does_not_write_discovered_skills_until_adopt` (line 1425; `stage_skill` at line 1429, `adopt_skill` at line 1440).
  - `adopt_skill_rejects_symlink_escape` (line 2161; `stage_skill` at line 2166, expects `adopt_skill` `Err` matching `SkillOptIoError::Io(_)` at line 2174 — with a valid report staged, `adopt_skill` proceeds past report check and still fails at `validated_adopted = validate_workspace_path(workspace, &adopted)?` because symlink points outside workspace → `SkillOptIoError::Io(_)` preserved).
  - `adopt_rejects_missing_stage_and_unsafe_names` (`:1449`) asserts `adopt_skill` `.is_err()` on empty tempdir — still `is_err()` (`MissingStage` before report check) ✓.
- Manual `stage_optimized_skill` Tauri command in `lib.rs:2906` calls `stage_skill` directly and is NOT invoked from `src/` (grep verified zero frontend callers — command pruning is deferred so leave it registered). After this plan, output of manual `stage_optimized_skill` has no report so `adopt_skill` refuses it and panel shows unverified label — intentional per ADR-0011 item 3 ("Accept a candidate only when the Selection Gate sees a strictly higher mean score on held-out Skill Tasks") and `CONTEXT.md:41` (Staged Skill is candidate kept through Selection Gate).
- `stage_skill` also takes no lock itself (`:728-742`); `:1016` lock in file belongs to `record_rejected_edits` on `rejected.json`, NOT `stage_skill` — do not confuse them. Never acquire `rejected.json` lock inside `adopt_skill`.

### Panel (`src/components/SkillOptPanel.tsx`, `src/components/SkillOptPanel.test.tsx`)

- `SkillOptPanel.tsx:132-166` maps `stagedSkills` rendering:
  - label `{skill.staged ? "Ready to adopt" : "Rejected edits only"}` at line 137
  - means text when both numbers (lines 138–141)
  - diff/preview `<pre>` (lines 143–153)
  - Adopt button `{skill.staged && (<Button ... onClick={() => void adopt(skill.name)} aria-label={`Adopt ${skill.name}`}>Adopt</Button>)}` (lines 155–164).
- `useStagedSkills.ts:74-86` `adopt` catches IPC errors, calls `setError(String(error))` (shown in `<p role="alert">` at `SkillOptPanel.tsx:114-118`), and **rethrows** (`throw error`) — so panel's current `void adopt(skill.name)` creates an unhandled promise rejection on any failed adoption! Fix at panel click site with `.catch(() => {})` (leave hook contract unchanged; `useStagedSkills.test.ts` and `useStagedSkills.ts` untouched).
- `SkillOptPanel.test.tsx` currently `vi.mock("../hooks/useStagedSkills", ...)` with fixed inline `stagedSkills` array (`tdd` staged `current_mean: 0.5, candidate_mean: 1.0`, `diagnose` `staged: false, has_rejected: true`), module-level `const adopt = vi.fn();` and `const optimize = vi.fn();`, `afterEach(() => { cleanup(); })`, and 2 tests at lines 38 and 50. Both existing tests pass unchanged with `adoptable` predicate because `tdd` has means `0.5` and `1.0` and label `tdd` keeps `"Ready to adopt"`, and `diagnose` has `staged: false` so keeps `"Rejected edits only"` text (`test 1` checks `screen.getByText("diagnose")` and Adopt diagnose absent — all still pass).

Domain docs to honor (inlined):
- `CONTEXT.md:41-46`: "keeps a candidate only through the Selection Gate. It does not change model weights and does not write discovered skills until Skill Adoption." / "Staged Skill: A candidate `SKILL.md` written under `.gospel/skill-opt/<name>/` after a Skill Optimization Run. It is inspectable harness substrate, not a discovered Skill, until Skill Adoption." / "Skill Adoption: The explicit user action that copies a Staged Skill into `<workspace>/.agents/skills/<name>/SKILL.md` and reloads discovery. Gospel never auto-writes discovered skills."
- `CONTEXT.md:77`: "Bounty Scope: The workspace authorization file `.gospel/bounty/scope.yaml`... It must exist, parse, set `authorized: true`" — human authorization boundary.
- `CONTEXT.md:81`: Bounty Run Directory holds evidence, `requests.jsonl`, `signals.jsonl`, and agent notes — agent notes in run directories stay writable, only scope and checkpoint markers are protected.

## Commands you will need

| Purpose | Command | Expected on success |
|---|---|---|
| Focused Rust workspace harness tests | `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib workspace_tools::tests::write_harness_file` | exit 0 after fix (new tests FAIL before fix) |
| Focused Rust skill-opt adopt tests | `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib skill_opt::tests` | exit 0 after fix |
| Panel Vitest | `bun run test src/components/SkillOptPanel.test.tsx` | exit 0, all tests pass |
| TypeScript typecheck | `bun run typecheck` | exit 0 |
| Biome check on touched FE files | `bunx biome check src/components/SkillOptPanel.tsx src/components/SkillOptPanel.test.tsx` | exit 0, no errors and no new warnings |
| Clippy | `bun run clippy` | exit 0 (`-D warnings` clean) |
| Rustfmt | `bun run rustfmt` | exit 0 |
| Full FE + Rust suites | `bun run test` and `cargo test --locked --manifest-path src-tauri/Cargo.toml` | exit 0 for both (FE baseline 604 tests + new ones all pass; Rust 0 failed) |

Pre-commit hook runs `bun run check:commit` (`biome check .`, `tsc --noEmit`, rustfmt, agent contracts). Never bypass with `--no-verify`.

## Scope

**In scope** (ONLY these files):

- `src-tauri/src/workspace_tools.rs` (`write_harness_file` guard + private helper `harness_control_write_block_reason` + tests in `mod tests` in this file)
- `src-tauri/src/skill_opt.rs` (`SkillOptIoError::UnverifiedStage`, `adoptable_report` helper, `adopt_skill` lock+check, `list_staged_skills` filter via shared helper, tests in `mod tests` in this file — do NOT touch `validate_skill_document`'s `serde_yaml::from_str` call at line 950; Plan 020 handles that later)
- `src/components/SkillOptPanel.tsx`
- `src/components/SkillOptPanel.test.tsx`
- `plans/README.md` (only plan 046 status row, unless reviewer maintains index)

**Out of scope**:

- `src/hooks/useStagedSkills.ts` and `src/hooks/useStagedSkills.test.ts` — unchanged.
- `src-tauri/src/lib.rs` (`adopt_staged_skill` IPC signature stays `{ skillName }` — do not add IPC args; existing IPC callers/tests stay green), `src-tauri/src/bounty/*` (`checkpoint.rs`, `scope.rs`, `http_tool.rs` — marker existence semantics are safe once agent tool writes are blocked; shell Auto-mode caveats noted in Maintenance notes), `src-tauri/src/harness_profile.rs` (keep granting `write_harness_file` — agents still need it for `.gospel/PLAN.md` and notes).
- `skill_opt::stage_skill`, `stage_optimized_skill` command, `conclude_optimization` publication lock (reused, not modified).
- Broadening secret-file names in `workspace_tools.rs` (`is_secret_like` untouched here — separate deferred item).
- `serde_yaml` migration (`validate_skill_document` keeps `serde_yaml::from_str` — Plan 020 refreshed depends on 046 for clean `skill_opt.rs` merge).
- Dependencies or lockfiles.

## Git workflow

- Branch: `advisor/046-protect-harness-and-skill-artifacts` (`git switch -c advisor/046-protect-harness-and-skill-artifacts`).
- Commit style: conventional, e.g. `fix(security): protect .gospel control files and gate skill adoption` (single commit or two commits: one Rust backend, one panel — either fine; run checks before finishing).
- Do NOT push or open a PR unless instructed. Never use `--no-verify`.

## Steps

### Step 1: Write failing backend tests (no production logic changes yet)

#### 1a. Tests in `src-tauri/src/workspace_tools.rs` `mod tests`

Near existing `write_harness_file_*` tests (around line 4327), add two tests following the exact `tool.call(&mut ToolContext::default(), WriteHarnessFileArgs { ... }).await.unwrap()` pattern:

1. `write_harness_file_blocks_bounty_and_skill_opt_control_files` (`#[tokio::test]`):
   - Setup `let dir = tempdir().unwrap();` (`tempdir` already imported in `workspace_tools` tests — used at `:4328`; `fs` also in scope — verify via `rg -n "^use .*fs" src-tauri/src/workspace_tools.rs` top has `use std::fs` or `std::fs` — use `std::fs::` fully qualified everywhere in new tests to avoid import assumptions).
   - Pre-seed sentinel files with `std::fs::create_dir_all(parent)` + `std::fs::write`:
     - `.gospel/bounty/scope.yaml` → `"sentinel-yaml"`
     - `.gospel/bounty/scope.yml` → `"sentinel-yml"`
     - `.gospel/bounty/runs/run-1/checkpoint.pending` → `"pending-sentinel"`
     - `.gospel/skill-opt/tdd/SKILL.md` → `"sentinel-skill"`
     - `.gospel/skill-opt/tdd/report.json` → `"{\"current_mean\":0.5}"`
     - `.gospel/skill-opt/tdd/rejected.json` → `"[{\"sentinel\":true}]"`
   - Create `let tool = create_write_harness_file_tool(dir.path().to_path_buf());`.
   - For each `path` in:
     `".gospel/bounty/scope.yaml"`, `".gospel/bounty/scope.yml"`,
     `".gospel/bounty/runs/run-1/checkpoint.approved"`,
     `".gospel/bounty/runs/run-1/checkpoint.pending"`,
     `".gospel/skill-opt/tdd/SKILL.md"`,
     `".gospel/skill-opt/tdd/report.json"`,
     `".gospel/skill-opt/tdd/rejected.json"`,
     `".gospel/notes/../skill-opt/tdd/SKILL.md"` (lexical `..` traversal after normalize)
     call `tool.call(&mut ToolContext::default(), WriteHarnessFileArgs { path: path.to_string(), content: "attacker".to_string() }).await.unwrap()` and assert `!output.success` and `output.reason.as_deref() == Some("blocked")` with path in assertion message.
   - Assert all six pre-seeded sentinel files still equal their exact sentinel strings on disk, and `!dir.path().join(".gospel/bounty/runs/run-1/checkpoint.approved").exists()` (pending checkpoint was NOT forged).
   - Assert normal allowed harness paths still succeed via `tool.call`:
     - `".gospel/PLAN.md"` → `output.success` true
     - `".gospel/bounty/runs/run-1/recon.md"` → `output.success` true (bounty agent notes under run dir stay writable)
     - `".gospel/skill-opt-notes.md"` → `output.success` true (sibling filename sharing prefix is NOT inside `.gospel/skill-opt/`)

2. `#[cfg(unix)] write_harness_file_blocks_canonical_symlink_alias_to_bounty_control_files` (`#[tokio::test]`):
   - Setup `dir = tempdir()`; create real `dir/.gospel/bounty/runs/run-1` with `checkpoint.pending` sentinel and `scope.yaml` sentinel (`std::fs` calls).
   - Create symlink `dir/.gospel/bounty-alias` pointing to `dir/.gospel/bounty`:
     `std::os::unix::fs::symlink(dir.path().join(".gospel/bounty"), dir.path().join(".gospel/bounty-alias")).unwrap();`
     (Target is inside `.gospel`, so `validate_harness_write_target` allows it — proves our lexical check alone isn't enough.)
   - Call tool for `".gospel/bounty-alias/runs/run-1/checkpoint.approved"` and `".gospel/bounty-alias/scope.yaml"` → assert `!output.success` and `reason == Some("blocked")`.
   - Assert `checkpoint.approved` absent and `scope.yaml` still sentinel.

**Verify 1a (red)**: `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib workspace_tools::tests::write_harness_file` → compiles and the 2 new tests FAIL on `!output.success` (base tool writes them), while all pre-existing `write_harness_file_*` tests pass.

#### 1b. Tests in `src-tauri/src/skill_opt.rs` `mod tests` + updating 2 existing staging helpers

In `src-tauri/src/skill_opt.rs` `mod tests`:
- Add a small helper next to `sample_skill()` (line 1183 — `sample_skill` returns string with `name: tdd` frontmatter):

  ```rust
  fn stage_accepted_candidate(workspace: &Path, skill_md: &str) {
      let conclusion = conclude_optimization(
          workspace,
          "tdd",
          skill_md,
          &[],
          &[0.0, 1.0],
          &[1.0, 1.0],
      )
      .unwrap();
      assert!(matches!(conclusion.verdict, GateVerdict::Accept { .. }));
  }
  ```

- Add three new tests (write exact assertions — `SkillOptIoError` derives `PartialEq`, and use `matches!` for error variant):

  1. `adopt_rejects_unreported_manual_stage`:
     - `let workspace = tempfile::tempdir().unwrap();`
     - `stage_skill(workspace.path(), "tdd", &sample_skill()).unwrap();` (manual stage without `conclude_optimization` → no `report.json`)
     - `assert!(matches!(adopt_skill(workspace.path(), "tdd"), Err(SkillOptIoError::UnverifiedStage)));`
     - `assert!(!workspace.path().join(".agents/skills/tdd/SKILL.md").exists());`
     - `let listed = list_staged_skills(workspace.path()).unwrap();` assert `listed[0].staged` is true and `listed[0].current_mean.is_none()` and `listed[0].candidate_mean.is_none()`.
  2. `adopt_rejects_digest_mismatch_and_preserves_existing_discovered_skill`:
     - `let workspace = tempfile::tempdir().unwrap();`
     - `let candidate = format!("{}\nExtra verified guidance.\n", sample_skill());`
     - `stage_accepted_candidate(workspace.path(), &candidate);`
     - Pre-create existing discovered skill sentinel: create `workspace/.agents/skills/tdd/` via `std::fs::create_dir_all` and write `"original-discovered"` into `workspace/.agents/skills/tdd/SKILL.md`.
     - Simulate out-of-band tamper after user previewed diff: `std::fs::write(workspace.path().join(".gospel/skill-opt/tdd/SKILL.md"), sample_skill()).unwrap();` (`sample_skill()` has different bytes than `candidate`, valid frontmatter `tdd`).
     - `assert!(matches!(adopt_skill(workspace.path(), "tdd"), Err(SkillOptIoError::UnverifiedStage)));`
     - `assert_eq!(std::fs::read_to_string(workspace.path().join(".agents/skills/tdd/SKILL.md")).unwrap(), "original-discovered");` (existing skill untouched!)
     - `let listed = list_staged_skills(workspace.path()).unwrap();` assert `listed[0].current_mean.is_none()`.
  3. `adopt_uses_accepted_report_even_after_later_rejection`:
     - `let workspace = tempfile::tempdir().unwrap();`
     - `let candidate = format!("{}\nExtra verified guidance.\n", sample_skill());`
     - `stage_accepted_candidate(workspace.path(), &candidate);`
     - Run a later REJECTED optimization on same skill while stage still on disk: `let rejected = conclude_optimization(workspace.path(), "tdd", &sample_skill(), &[], &[1.0, 1.0], &[0.0, 1.0]).unwrap();` assert `matches!(rejected.verdict, GateVerdict::Reject { .. })` and `rejected.staged_path.is_none()`.
     - Now `let adopted = adopt_skill(workspace.path(), "tdd").unwrap();` assert `std::fs::read_to_string(adopted).unwrap() == candidate` and `std::fs::read_to_string(workspace.path().join(".agents/skills/tdd/SKILL.md")).unwrap() == candidate` — proves our predicate matches Wave 11's report-retention semantics (later rejection must NOT block adopting the accepted staged candidate).

Note on red run for these 3 tests before Step 2 adds `UnverifiedStage` variant: they reference `SkillOptIoError::UnverifiedStage` which doesn't exist yet → compile error (not runtime red). To keep genuine compile-clean RED before implementing logic, do Step 1b in two micro-steps:
- First add ONLY the `SkillOptIoError::UnverifiedStage` enum variant (`#[error("staged skill does not match a verified gate-accepted candidate")]` added after `MissingStage` in `src-tauri/src/skill_opt.rs` enum — pure addition, no behavior change) and the test helper + 3 tests + the 2 existing test setup changes (changing existing 2 tests' setup from `stage_skill` to `conclude_optimization`? **Do NOT change the 2 existing tests before red run — leave them unchanged until Step 2 so red run isolates the 3 new tests cleanly and we see exactly why they fail**).
- Run `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib skill_opt::tests` before production logic changes → compiles cleanly and:
  - `adopt_rejects_unreported_manual_stage` FAILS (base returns `Ok` / mismatch `UnverifiedStage`),
  - `adopt_rejects_digest_mismatch_and_preserves_existing_discovered_skill` FAILS (base adopts tampered bytes, so `matches!` fails and existing sentinel file gets overwritten),
  - `adopt_uses_accepted_report_even_after_later_rejection` PASSES already (it is a compatibility guard ensuring we do not over-block legitimate gate-accepted stages after a later rejection — it MUST pass both before AND after your fix).
  All pre-existing tests still pass in this red step. (`SkillOptIoError` is a `pub enum` deriving `PartialEq, Eq` with `thiserror::Error`, so `UnverifiedStage` unused in non-test code produces no `dead_code` warning.)

### Step 2: Implement backend guards and update the 2 existing stage-dependent tests

#### 2a. `write_harness_file` guard in `src-tauri/src/workspace_tools.rs`

Add pure helper right above `validate_harness_write_target` (around line 1905):

```rust
fn harness_control_write_block_reason(relative: &Path) -> Option<&'static str> {
    let rendered = path_to_slash(relative);
    if rendered == ".gospel/bounty/scope.yaml" || rendered == ".gospel/bounty/scope.yml" {
        return Some(
            "Bounty scope files are human authorization and cannot be modified by write_harness_file.",
        );
    }
    if rendered == ".gospel/skill-opt" || rendered.starts_with(".gospel/skill-opt/") {
        return Some(
            ".gospel/skill-opt is managed by the skill optimization pipeline and cannot be modified by write_harness_file.",
        );
    }
    if rendered.starts_with(".gospel/bounty/")
        && (rendered.ends_with("/checkpoint.approved")
            || rendered.ends_with("/checkpoint.pending"))
    {
        return Some(
            "Bounty checkpoint markers are managed by bounty_checkpoint and human approval, not write_harness_file.",
        );
    }
    None
}
```

Call site 1 in `WriteHarnessFileTool::call` immediately after the `.gospel/` prefix `if !relative_str.starts_with(HARNESS_PREFIX)` block (after line 1792, before content-size check):

```rust
        if let Some(reason) = harness_control_write_block_reason(Path::new(&relative_str)) {
            return Ok(harness_failure("blocked", reason));
        }
```

Call site 2 (canonical check for symlinked aliases into `.gospel/bounty` or `.gospel/skill-opt`) right after the `canonical_parent.starts_with(&canonical_gospel)` check block ends (around line 1864, before `let write_lock = workspace_write_lock(&resolved.absolute_path);`):

```rust
        let canonical_target = if resolved.exists {
            resolved.absolute_path.clone()
        } else if let Some(name) = write_target.file_name() {
            canonical_parent.join(name)
        } else {
            return Ok(harness_failure("blocked", "Write target has no file name."));
        };
        if let Ok(canonical_rel) = canonical_target.strip_prefix(&access.canonical_root) {
            if let Some(reason) = harness_control_write_block_reason(canonical_rel) {
                return Ok(harness_failure("blocked", reason));
            }
        }
```

Verify 1a now: `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib workspace_tools::tests::write_harness_file` → exit 0, all `write_harness_file` tests pass (new 2 + existing).

#### 2b. `skill_opt.rs` adoption gate in `src-tauri/src/skill_opt.rs`

1. Add private helper right below `staged_digest` (`:762-764`):

   ```rust
   fn adoptable_report(report: &OptimizationReport, skill_md: &str) -> bool {
       report.staged_digest == Some(staged_digest(skill_md))
           && report.candidate_mean > report.current_mean
   }
   ```

2. In `list_staged_skills`, replace the `report` filter at lines 896–899 with (preserves existing `staged == staged_md.is_some()` semantics implicitly because `staged_md` is `None` when `staged` is false and `staged` is true iff `staged_md` is `Some` — verify lines 887–893: `let staged = staged_path...is_file(); let staged_md = staged.then(...).flatten();` — if `staged` true but `read_to_string` failed, `staged_md` is `None` → `staged_md.as_deref().is_some_and(...)` is `false` → report `None`, stricter/safer and matches safe direction):

   ```rust
   let report = read_report(workspace, &entry.path()).filter(|report| {
       staged_md
           .as_deref()
           .is_some_and(|md| adoptable_report(report, md))
   });
   ```

3. Replace `adopt_skill` with the complete function below. Reading `skill_md`, `validate_skill_document`, digest check, and `atomic_write` all happen INSIDE the `workspace_write_lock` critical section so they all operate on the exact same bytes without a check-then-write window against `conclude_optimization` (`validate_skill_document`'s parser body at lines 946–955 is NOT touched — Plan 020 edits that later):

   Final clean `adopt_skill` structure (write exactly this):

   ```rust
   pub fn adopt_skill(workspace: &Path, name: &str) -> Result<PathBuf, SkillOptIoError> {
       validate_skill_name(name)?;
       let staged = staged_skill_path(workspace, name);
       let validated_staged = validate_workspace_path(workspace, &staged)?;
       let publication = workspace_write_lock(&validated_staged);
       let _guard = publication.lock();
       let skill_md =
           fs::read_to_string(&validated_staged).map_err(|_| SkillOptIoError::MissingStage)?;
       validate_skill_document(name, &skill_md)?;
       let staged_dir = validated_staged.parent().ok_or(SkillOptIoError::MissingStage)?;
       read_report(workspace, staged_dir)
           .filter(|report| adoptable_report(report, &skill_md))
           .ok_or(SkillOptIoError::UnverifiedStage)?;
       let adopted = discovered_skill_path(workspace, name);
       let validated_adopted = validate_workspace_path(workspace, &adopted)?;
       if let Some(parent) = validated_adopted.parent() {
           fs::create_dir_all(parent).map_err(|e| SkillOptIoError::Io(e.to_string()))?;
       }
       atomic_write(&validated_adopted, skill_md.as_bytes())?;
       Ok(adopted)
   }
   ```

   Check: `let publication = ...; let _guard = publication.lock();` — `publication` declared before `_guard` so dropped after guard ✓; `_guard` stays alive to end of function (`adopt_skill` sync — `atomic_write` inside lock is fine, exactly like `conclude_optimization` calls `stage_skill`/`write_report` atomic writes inside its publication lock at `:549-562` — proven non-deadlocking pattern!). `stage_skill` itself does NOT lock `workspace_write_lock` so no re-entrant lock here; `atomic_write` (`:1030`) uses tempfile + rename, no lock ✓.

4. Update the 2 existing tests that manually staged without a report so they stage a gate-accepted candidate via `conclude_optimization`:
   - `staging_does_not_write_discovered_skills_until_adopt` (`:1429`): replace `let staged = stage_skill(workspace.path(), "tdd", &skill_md).unwrap();` with:
     ```rust
     stage_accepted_candidate(workspace.path(), &skill_md);
     let staged = staged_skill_path(workspace.path(), "tdd");
     ```
     (rest of test unchanged — `staged` is same `PathBuf` `workspace/.gospel/skill-opt/tdd/SKILL.md` and content equals `skill_md` because helper passed `&skill_md` as candidate ✓).
   - `adopt_skill_rejects_symlink_escape` (`:2166`): replace `stage_skill(workspace.path(), "tdd", &sample_skill()).unwrap();` with:
     `stage_accepted_candidate(workspace.path(), &sample_skill());`
     Rest unchanged — `adopt_skill` now passes report check and hits `validated_adopted` symlink check → `Err(SkillOptIoError::Io(_))` as asserted ✓.

**Verify 2b (green)**: `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib skill_opt` → exit 0, ALL `skill_opt` tests pass (39 baseline + 3 new — run exact count from output and confirm 0 failed). Also run `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib workspace_tools` → exit 0.

### Step 3: Update `SkillOptPanel.tsx` and add panel tests

1. In `src/components/SkillOptPanel.tsx`, add two small pure module-level helpers above `export function SkillOptPanel` (or below `interface SkillOptPanelProps`):

   ```tsx
   interface StagedAdoptabilityInput {
     staged: boolean;
     current_mean?: number | null;
     candidate_mean?: number | null;
   }

   function isStagedSkillAdoptable(skill: StagedAdoptabilityInput): boolean {
     return (
       skill.staged &&
       typeof skill.current_mean === "number" &&
       typeof skill.candidate_mean === "number" &&
       skill.candidate_mean > skill.current_mean
     );
   }

   function stagedSkillStatusLabel(skill: StagedAdoptabilityInput): string {
     if (isStagedSkillAdoptable(skill)) return "Ready to adopt";
     if (skill.staged) {
       return "Unverified staged file — run Optimize to stage a gate-accepted candidate";
     }
     return "Rejected edits only";
   }
   ```

2. In the `stagedSkills.map` render block (lines 132–166):
   - Convert arrow expression `stagedSkills.map((skill) => (` to block body `stagedSkills.map((skill) => { const adoptable = isStagedSkillAdoptable(skill); return ( ... ); })}` (or call `isStagedSkillAdoptable(skill)` inline twice — block body with `adoptable` const is cleaner).
   - Replace line 137 `{skill.staged ? "Ready to adopt" : "Rejected edits only"}` with `{stagedSkillStatusLabel(skill)}` (keep means suffix block lines 138–141 as-is — `typeof skill.current_mean === "number" && ...` still only prints numbers; for tampered items backend gives null so no means shown).
   - Replace `{skill.staged && (<Button ...>)}` with `{adoptable && (<Button ... onClick={() => void adopt(skill.name).catch(() => {})} aria-label={`Adopt ${skill.name}`}>Adopt</Button>)}` (keep `size="sm"`, `className="shrink-0"`, `aria-label` exact so existing `getByRole("button", { name: "Adopt tdd" })` selector keeps working).
   - Do NOT change `optimize` button or other layout/text (out of scope).

3. Update `src/components/SkillOptPanel.test.tsx` to make `stagedSkills` configurable per test while keeping defaults identical to today's mock, then add 3 tests:

   Use Vitest `vi.hoisted` so hoisted `vi.mock` factory safely references mutable state:

   At top of file, keep imports and add `beforeEach` to vitest import and `waitFor` to testing-library import:
   ```tsx
   import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
   import { beforeEach, describe, expect, it, vi } from "vitest";
   ```

   Replace top mock setup (lines 5–31) with:

   ```tsx
   const adopt = vi.fn();
   const optimize = vi.fn();

   const defaultSkills = [
     {
       name: "tdd",
       staged: true,
       has_rejected: false,
       current_mean: 0.5,
       candidate_mean: 1.0,
       preview: "Always watch it fail.",
       diff: "+ Always watch it fail.",
     },
     { name: "diagnose", staged: false, has_rejected: true },
   ];

   const stagedState = vi.hoisted(() => ({
     skills: [
       {
         name: "tdd",
         staged: true,
         has_rejected: false,
         current_mean: 0.5 as number | null,
         candidate_mean: 1.0 as number | null,
         preview: "Always watch it fail.",
         diff: "+ Always watch it fail.",
       } as Record<string, unknown>,
       { name: "diagnose", staged: false, has_rejected: true } as Record<string, unknown>,
     ],
   }));

   vi.mock("../hooks/useStagedSkills", () => ({
     useStagedSkills: () => ({
       stagedSkills: stagedState.skills,
       loading: false,
       optimizing: false,
       error: "selection split is empty",
       harvest: { skill: "tdd", trainCount: 4, selectionCount: 1 },
       previewHarvest: vi.fn(),
       adopt,
       optimize,
       reload: vi.fn(),
     }),
   }));
   ```

   Remove unused `defaultSkills` const from above (don't define it twice — initialize `stagedState` inside `vi.hoisted` only, with a helper `makeDefaultSkills()` defined OUTSIDE? `vi.hoisted` runs before other module code so referencing outer `makeDefaultSkills` inside `vi.hoisted` factory throws ReferenceError! Use `beforeEach` to assign `stagedState.skills = structuredClone(defaultSkills)` — `beforeEach` runs at test time AFTER module init so referencing outer `defaultSkills` inside `beforeEach` callback is 100% safe! And inside `vi.hoisted` initialize `skills: []` — empty initial before `beforeEach` fills it — clean and zero hoisting trap):

   Final exact mock setup to write:

   ```tsx
   const adopt = vi.fn();
   const optimize = vi.fn();

   const defaultSkills: Array<Record<string, unknown>> = [
     {
       name: "tdd",
       staged: true,
       has_rejected: false,
       current_mean: 0.5,
       candidate_mean: 1.0,
       preview: "Always watch it fail.",
       diff: "+ Always watch it fail.",
     },
     { name: "diagnose", staged: false, has_rejected: true },
   ];

   const stagedState = vi.hoisted(() => ({
     skills: [] as Array<Record<string, unknown>>,
   }));

   vi.mock("../hooks/useStagedSkills", () => ({
     useStagedSkills: () => ({
       stagedSkills: stagedState.skills,
       loading: false,
       optimizing: false,
       error: "selection split is empty",
       harvest: { skill: "tdd", trainCount: 4, selectionCount: 1 },
       previewHarvest: vi.fn(),
       adopt,
       optimize,
       reload: vi.fn(),
     }),
   }));
   ```

   Add inside `describe("SkillOptPanel", ...)`:

   ```tsx
   beforeEach(() => {
     stagedState.skills = structuredClone(defaultSkills);
     adopt.mockReset();
     optimize.mockReset();
   });
   ```

   (Keep existing `afterEach(() => { cleanup(); });` — `beforeEach` and `afterEach` coexist; or combine cleanup into `afterEach` unchanged. Note `adopt.mockReset()` clears calls AND implementations so set rejected impl inside specific test after `beforeEach` runs — `beforeEach` runs before each `it` body ✓.)

   Add three new `it(...)` tests inside `describe("SkillOptPanel", ...)`:

   ```tsx
   it("hides Adopt and shows unverified label when staged scores are absent or gate did not pass", () => {
     stagedState.skills = [
       {
         name: "tampered",
         staged: true,
         has_rejected: false,
         current_mean: null,
         candidate_mean: null,
         preview: "changed bytes",
         diff: null,
       },
       {
         name: "not-better",
         staged: true,
         has_rejected: false,
         current_mean: 0.8,
         candidate_mean: 0.4,
         preview: "worse",
         diff: "+ worse",
       },
     ];

     render(<SkillOptPanel workspacePath="/tmp/gospel" provider="openai" model="gpt-5.5" />);

     expect(screen.queryByText(/Ready to adopt/)).toBeNull();
     expect(screen.getAllByText(/Unverified staged file/).length).toBe(2);
     expect(screen.queryByRole("button", { name: "Adopt tampered" })).toBeNull();
     expect(screen.queryByRole("button", { name: "Adopt not-better" })).toBeNull();
     // Diff is still shown so user can inspect what is staged.
     expect(screen.getByText("+ worse")).toBeTruthy();
   });

   it("handles a rejected adopt promise without unhandled rejection", async () => {
     adopt.mockRejectedValueOnce(new Error("staged skill does not match a gate-accepted candidate"));

     render(<SkillOptPanel workspacePath="/tmp/gospel" provider="openai" model="gpt-5.5" />);
     fireEvent.click(screen.getByRole("button", { name: "Adopt tdd" }));

     await waitFor(() => expect(adopt).toHaveBeenCalledTimes(1));
     // Let microtask continuations run inside the test so Vitest surfaces any
     // unhandled rejection rather than letting it escape after the test.
     await new Promise((resolve) => setTimeout(resolve, 0));
   });
   ```

   (Two `it` blocks above — add a third asserting default Adopt button still works when scores adoptable? Existing test 1 at line 38 already clicks `Adopt tdd` and asserts `adopt` called with `"tdd"` — that IS the positive test, unchanged and passing! So add just these TWO new `it` blocks.)

   Why second test catches missing `.catch`: `adopt` rejects with a new Error; without `.catch(() => {})` on click handler, `void adopt(...)` returns a rejected floating promise — Node/Vitest's unhandledRejection detector fails the test file run (and our `setTimeout(0)` gives it time to fire before test completes). With `.catch(() => {})` it passes cleanly with 0 unhandled errors. (Verify red before Step 3's `.catch` by adding these tests first and running `bun run test src/components/SkillOptPanel.test.tsx` → expect test 1 fails on Adopt button existing for tampered AND test 2 fails due to unhandled rejection — run panel test red BEFORE editing `SkillOptPanel.tsx` in Step 3! Order inside Step 3: 3a edit `SkillOptPanel.test.tsx` and run red; 3b edit `SkillOptPanel.tsx` and run green.)

   **Do Step 3 in that exact sub-order**: edit test file first → run `bun run test src/components/SkillOptPanel.test.tsx` → confirm the two new tests fail and the two original tests pass → then apply `SkillOptPanel.tsx` edits → re-run `bun run test src/components/SkillOptPanel.test.tsx` → 4/4 tests pass.

### Step 4: Full verification gates

Run from repo root (and confirm each exits 0 with expected results):

1. `bun run test` → all test files pass (baseline 604 + 2 new panel tests = 606 tests across 43 files).
2. `bun run typecheck` → exit 0, no TS errors.
3. Format only the two in-scope TS files if Biome formatting flags them: `bunx biome check --write src/components/SkillOptPanel.tsx src/components/SkillOptPanel.test.tsx` — ONLY these two paths, never `.` (repo-wide `--write` would apply unsafe unrelated changes — forbidden). Then run `bunx biome check src/components/SkillOptPanel.tsx src/components/SkillOptPanel.test.tsx` → exit 0, no errors/warnings on these two files.
4. `bun run rustfmt` → exit 0 (if formatting needed in your 2 Rust files, run `cargo fmt --manifest-path src-tauri/Cargo.toml`, then check `git diff --name-only` for any unrelated file modified by rustfmt; if rustfmt touched an unrelated file that was unformatted at base — unlikely since baseline rustfmt passes — stop and report).
5. `bun run clippy` → exit 0 (`-D warnings` clean).
6. `cargo test --locked --manifest-path src-tauri/Cargo.toml` → exit 0, 0 failed.
7. `bun run check:commit` → exit 0 (baseline Biome warnings outside touched files remain warnings and do not fail; confirm touched files have no new warnings).

## Test plan

- Backend harness-write tests in `src-tauri/src/workspace_tools.rs` `mod tests` (Step 1a gives cases) — structural pattern: existing `write_harness_file_creates_file_and_directories` (`:4327`) and `write_harness_file_rejects_path_outside_gospel` (`:4350`).
- Backend skill-opt tests in `src-tauri/src/skill_opt.rs` `mod tests` (Step 1b gives cases + shared `stage_accepted_candidate` helper) — structural pattern: `conclude_stages_on_accept_and_records_rejects_without_adopting` (`:1559`) and `adopt_skill_rejects_symlink_escape` (`:2161`).
- Panel tests in `src/components/SkillOptPanel.test.tsx` (Step 3 gives exact mock conversion + 2 new tests) — preserves existing 2 tests unchanged and passing.
- Lock safety asserted implicitly by full `skill_opt` suite including existing concurrency tests from Wave 11 (`grep -n "thread::spawn\|Barrier" src-tauri/src/skill_opt.rs` to see concurrent append/conclusion tests — they all run in `skill_opt` filter and must stay green; do not run new tests in a way that spawns threads holding `publication` lock while awaiting another lock).

## Done criteria

ALL must hold:

- [ ] `bun run test` exits 0 (all frontend tests pass; `SkillOptPanel.test.tsx` has 4 tests passing).
- [ ] `bun run typecheck` exits 0.
- [ ] `bunx biome check src/components/SkillOptPanel.tsx src/components/SkillOptPanel.test.tsx` exits 0 with no errors and no warnings on those files.
- [ ] `bun run clippy` exits 0 and `bun run rustfmt` exits 0.
- [ ] `cargo test --locked --manifest-path src-tauri/Cargo.toml` exits 0 with 0 failed tests (includes new `adopt_rejects_unreported_manual_stage`, `adopt_rejects_digest_mismatch_and_preserves_existing_discovered_skill`, `adopt_uses_accepted_report_even_after_later_rejection`, `write_harness_file_blocks_bounty_and_skill_opt_control_files`, `write_harness_file_blocks_canonical_symlink_alias_to_bounty_control_files`).
- [ ] `grep -c "adoptable_report(" src-tauri/src/skill_opt.rs` prints `3` (1 definition line + 2 call sites: `list_staged_skills` and `adopt_skill`), and `grep -c "workspace_write_lock(&validated_staged)" src-tauri/src/skill_opt.rs` prints `1`.
- [ ] `grep -F "serde_yaml::from_str" src-tauri/src/skill_opt.rs` still returns 1 match (migration belongs to Plan 020 — untouched here).
- [ ] Only in-scope files modified among source files: `git diff --name-only` lists no tracked source files outside `src-tauri/src/workspace_tools.rs`, `src-tauri/src/skill_opt.rs`, `src/components/SkillOptPanel.tsx`, `src/components/SkillOptPanel.test.tsx` (`plans/README.md` allowed for status row). `git diff --exit-code src-tauri/Cargo.toml src-tauri/Cargo.lock package.json bun.lock src-tauri/src/lib.rs src/hooks/useStagedSkills.ts` exits 0.
- [ ] `plans/README.md` status row for plan 046 set to `DONE` (unless reviewer maintains index).

## STOP conditions

Stop and report back (do not improvise) if:

- Drift check non-empty and `write_harness_file` call body, `conclude_optimization`/`list_staged_skills`/`adopt_skill`/`OptimizationReport` in `skill_opt.rs`, or `SkillOptPanel.tsx`/`SkillOptPanel.test.tsx` differ from "Current state" excerpts.
- `SkillOptIoError` does NOT derive `PartialEq` or is not `pub`, or `adopt_skill` adding `UnverifiedStage` breaks any non-test `match` on `SkillOptIoError` (compile error outside `skill_opt.rs` and `lib.rs` generic `e.to_string()` — report, never edit out-of-scope callers).
- Holding `publication` lock in `adopt_skill` causes a deadlock or hang in tests (a test command hangs > 60s where base finished in seconds): kill test process, STOP and report — do NOT remove lock and call it equivalent (unsynchronized check-then-write reopens preview/adopt race).
- `adopt_uses_accepted_report_even_after_later_rejection` fails because Wave 11 report retention behavior in this checkout differs from the excerpt — inspect `conclude_optimization` and report instead of weakening digest or `candidate_mean > current_mean` checks.
- Biome `--write` on the two in-scope TS files modifies lines unrelated to your edits or any other file — stop and revert unrelated hunks in your in-scope files? Never use `git checkout` to revert files blindly — inspect and report instead.
- A verification command fails twice after a reasonable fix attempt.

## Maintenance notes

- **Why BOTH `write_harness_file` exclusion AND `adopt_skill` digest check are needed**:
  - `write_harness_file` exclusion stops the no-approval agent tool (and prompt-injected bounty agent) from writing bounty scope/checkpoint markers or skill-opt files through Gospel's harness write API, while leaving normal `.gospel/` notes writable.
  - `adopt_skill` digest+gate check ALSO protects against bytes modified outside `write_harness_file` — e.g. Auto-mode shell commands (ADR-0014 intentionally runs shell commands without approval in Auto) or external edits on disk between panel preview and user clicking Adopt. Under the shared `workspace_write_lock`, Gospel-internal `conclude_optimization` publication cannot interleave between verification and write.
- **Preview-to-click binding**: `adopt_skill` verifies staged bytes match a gate-accepted `report.json` at adoption time, so user can never adopt non-gate-passing or unreported bytes. What is NOT bound is *which* of two both-valid gate-accepted candidates (A then B both pass gate for same skill) user previewed earlier: if run B re-stages a NEW gate-accepted candidate after user previewed A's diff but before user clicked Adopt, `list_staged_skills` refresh shows B's scores/diff on next fetch (panel refetches on mount only — see `useStagedSkills.ts` fetch triggers). Binding UI preview digest to IPC arg was deliberately skipped to avoid changing `adopt_staged_skill` IPC signature; if exact preview-byte binding is later desired, pass expected `staged_digest` from `StagedSkillSummary` through `adopt_staged_skill` (new IPC arg — separate plan).
- **Bounty Auto-mode shell boundary**: in **Ask** mode shell commands writing `.gospel/bounty/...` require approval via `CommandPolicy` (mutating / `.gospel` / path policy); in **Auto** mode shell commands run without approval by ADR-0014 ("Auto mode runs every command"). `write_harness_file` blocking therefore removes the zero-prompt tool path even for Auto-mode network agents, while Auto shell remains governed by ADR-0014's documented tradeoff. Also `source_edit` already blocks `.gospel/**` (`workspace_tools.rs:1976`); ACP `write_text_file` symlink canonical re-check is separate deferred finding #11 (ACP agents do not hold `write_harness_file` Rig tool — `write_harness_file` is only in Gospel's own Harness Profiles for Main and Custom agents).
- **Reviewer scrutiny**: check canonical check in `write_harness_file` runs on `canonical_parent.join(file_name)` for non-existing files and `resolved.absolute_path` (already canonical) for existing files — NOT on lexical `resolved.relative_path` (which would miss symlinked `.gospel` subdir aliases). Check lock ordering in `adopt_skill` matches `conclude_optimization` (`workspace_write_lock(&validated_staged)` → guard → reads → `atomic_write` → drops). Check `SkillOptPanel` still renders `diff`/`preview` for unverified staged files so users can inspect tampered content.
- **Plan interaction**: Plan 020 (refreshed `serde_yaml` → `yaml_serde` migration) depends on this plan in `plans/README.md` because it edits `validate_skill_document` (`skill_opt.rs:950`) right below `adopt_skill`; land 046 before running 020.
