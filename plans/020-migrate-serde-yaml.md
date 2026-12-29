# Plan 020: Migrate `serde_yaml` → `yaml_serde` across all 4 YAML parse call sites

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: `git diff --stat 40d5598..HEAD -- src-tauri/Cargo.toml src-tauri/Cargo.lock src-tauri/src/skills.rs src-tauri/src/skill_opt.rs src-tauri/src/agents.rs src-tauri/src/bounty/scope.rs`
> If any in-scope file changed since this plan was written, compare the
> "Current state" excerpts against the live code before proceeding; on a
> mismatch, treat it as a STOP condition.
>
> **Execution note (2026-12-24, on integrated baseline `ecaa15e` after Plan 046)** — verified by advisor before and after execution:
> - `skill_opt.rs` `serde_yaml::from_str` line shifted 950 → **966** from Plan 046's `adopt_skill` additions (`validate_skill_document` body otherwise byte-identical). Other 4 files and `Cargo.toml` unchanged from `40d5598`.
> - Actual baseline filtered counts on `ecaa15e` (plan prose's "34" for skills was a stale estimate): `skills::tests::` **51**, `skill_opt::tests::` **42** (post-046), `agents::tests::` **10**, `bounty::scope::tests::` **19** (→ **20** after adding `parse_error_exposes_line_column_location`). Full baseline lib count on `ecaa15e` was 960 (→ **961** after the 1 new test).
> - Resolved lockfile delta: `yaml_serde` **0.10.7** + new parser backend `libyaml-rs` **0.3.0** (no deps; `libyaml-rs` is Rust/C YAML parser wrapper — no new external crates besides these two), removed `serde_yaml` 0.9.34+deprecated, zero unrelated version changes. For `git diff` scope checks on an integrated baseline, diff against branch start SHA (or `git show --stat HEAD` for single-commit result), not `40d5598`.

## Status

- **Priority**: P2
- **Effort**: M
- **Risk**: MED
- **Depends on**: `plans/046-protect-gospel-policy-and-staged-skill-files.md` (see Dependency reason below — file-overlap avoidance, not a semantic dependency)
- **Category**: migration
- **Planned at**: commit `40d5598`, 2026-12-23 (**refreshed in place**; originally planned at commit `72819cd`, 2026-07-20 as a 1-module migration)

## Why this matters

Gospel parses user/workspace-authored YAML at four trust/input boundaries with `serde_yaml` (`0.9.34+deprecated` in `src-tauri/Cargo.lock`, marked `+deprecated` and unmaintained):
1. `SKILL.md` frontmatter (`skills.rs`) — injected into system preambles.
2. Skill optimization candidate skill documents (`skill_opt.rs`) — validated before staging/adoption.
3. `AGENT.md` custom-agent frontmatter (`agents.rs`) — defines tools/model/orchestration for custom agents.
4. `.gospel/bounty/scope.yaml` (`bounty/scope.rs`) — **human security authorization scope** for network `http_request` (`authorized`, `in_scope` hosts/ports/methods, `allow_private_hosts`, `allow_mutations`, `auth_profiles`). A subtle parse-behavior difference on scope booleans or rule structures could change network scope enforcement.

Replacing `serde_yaml` with the maintained YAML-organization fork `yaml_serde` (`0.10` line; docs verified for `0.10.7` via Context7 `/yaml/yaml-serde` and docs.rs `yaml_serde/0.10.7`) removes the deprecated crate and `serde_yaml`'s own dependency edge from Gospel's compiled graph while keeping schemas and call-site error policies unchanged. Because `yaml_serde` 0.10.x changes the YAML backend/parser wrapper compared with `serde_yaml` 0.9's `unsafe-libyaml` (docs describe `libyaml-rs` wrappers and `IndexMap`-backed `Mapping`), this is a schema-preserving parser migration that must run **all four modules' test suites**, not just `skills::`.

**Why `Depends on` Plan 046 (`skill_opt.rs`)**: purely textual overlap avoidance — Plan 046 rewrites `adopt_skill` (lines 930–944) directly above `validate_skill_document` (`skill_opt.rs:946-955`, which contains `serde_yaml::from_str` at line 950). Running 046 first avoids merge conflicts in the same 25-line region. If Plan 046 was later marked REJECTED or completed upstream before you start, confirm `adopt_skill`/`validate_skill_document` line numbers match the live file under the drift-check rule.

## Current state

- Package manager is **Bun**; Rust package manifest is `src-tauri/Cargo.toml` and lockfile is **`src-tauri/Cargo.lock`** (NOT repo-root `Cargo.lock` — an older draft of this plan wrongly said `Cargo.lock`).
- Repo Rust gates use `--locked` (`scripts/check.sh:22` runs `cargo test --locked --manifest-path src-tauri/Cargo.toml`), so you MUST regenerate and commit `src-tauri/Cargo.lock` once (using Cargo without `--locked` right after editing `Cargo.toml`) before running `--locked` verification commands.

### Dependency and lockfile facts at `40d5598`

- `src-tauri/Cargo.toml:31` (inside `[dependencies]`):

  ```toml
  serde_yaml = "0.9"
  ```

  Pin convention in this manifest: `"MAJOR.MINOR"` (`serde = "1"`, `serde_json = "1"`, `rig = { version = "0.47", ... }`). Use `yaml_serde = "0.10"` (caret resolves to `0.10.7` at planning time — newest `0.10.x` patch line; do NOT bump `0.11` or change unrelated dependencies).

- `src-tauri/Cargo.lock` today:
  - `serde_yaml` package block is `version = "0.9.34+deprecated"` with dependencies `["indexmap 2.14.0", "itoa", "ryu", "serde", "unsafe-libyaml"]` (lines 8766–8777).
  - `"serde_yaml"` appears as an exact dependency string in package `gospel`'s `dependencies` array (around line 3887).
  - **`serde_yaml_ng` (`0.10.0`) and `unsafe-libyaml` (`0.2.11`) ALSO exist in `Cargo.lock` and belong to `lindera` (`lindera 3.0.7` depends on `serde_yaml_ng`, which depends on `unsafe-libyaml`) — NOT to this migration!**
  - Consequence (critical — old plan's Done criteria were impossible because of this):
    - Plain `rg "serde_yaml" src-tauri/` or `rg "serde_yaml" src-tauri/Cargo.lock` will ALWAYS match `serde_yaml_ng` in `Cargo.lock` even after a perfect migration. Use exact patterns (`grep -E '"serde_yaml"|^name = "serde_yaml"$' src-tauri/Cargo.lock` and `rg "serde_yaml" src-tauri/src`) — `serde_yaml_ng` never appears in `src-tauri/src` today (verify in Step 1).
    - NEVER try to remove `serde_yaml_ng`, `unsafe-libyaml`, or `lindera` from `Cargo.lock` or `Cargo.toml` — those belong to `lindera` and must remain.

### The 5 `serde_yaml` occurrences in 4 source files (exact at `40d5598`)

`rg -n "serde_yaml" src-tauri/src` currently returns **exactly 5 lines across 4 files** (zero `serde_yaml_ng` in `src/`):

1. `src-tauri/src/skills.rs:381` — skill frontmatter parse, skip-and-warn policy:

   ```rust
   let frontmatter: SkillFrontmatter = match serde_yaml::from_str(frontmatter_str) {
       Ok(fm) => fm,
       Err(e) => {
           tracing::warn!("YAML parse error in {}: {}", skill_md_path.display(), e);
           return Ok(None);
       }
   };
   ```

2. `src-tauri/src/skill_opt.rs:950` — inside `fn validate_skill_document(name: &str, skill_md: &str) -> Result<(), SkillOptIoError>` (lines 946–955), maps any parse failure to `SkillOptIoError::InvalidName` (no logging):

   ```rust
   fn validate_skill_document(name: &str, skill_md: &str) -> Result<(), SkillOptIoError> {
       let (frontmatter, _) =
           split_skill_document(skill_md).map_err(|_| SkillOptIoError::InvalidName)?;
       let parsed: SkillFrontmatter =
           serde_yaml::from_str(&frontmatter).map_err(|_| SkillOptIoError::InvalidName)?;
       if parsed.name != name {
           return Err(SkillOptIoError::InvalidName);
       }
       Ok(())
   }
   ```

3. `src-tauri/src/agents.rs:200` — `AGENT.md` frontmatter parse, skip-and-warn policy:

   ```rust
   let frontmatter: AgentFrontmatter = match serde_yaml::from_str(frontmatter_str) {
       Ok(frontmatter) => frontmatter,
       Err(error) => {
           tracing::warn!("YAML parse error in {}: {}", origin_label, error);
           return None;
       }
   };
   ```

4. `src-tauri/src/bounty/scope.rs:24-29` — error variant field type (`thiserror`):

   ```rust
   #[error("failed to parse bounty scope file {path}: {source}")]
   Parse {
       path: PathBuf,
       #[source]
       source: serde_yaml::Error,
   },
   ```

   and `src-tauri/src/bounty/scope.rs:351-354` — `BountyScope::load`:

   ```rust
   let file: ScopeFile = serde_yaml::from_str(&raw).map_err(|source| ScopeError::Parse {
       path: path.clone(),
       source,
   })?;
   ```

   `ScopeError::Parse` is constructed ONLY at `scope.rs:351` and never pattern-matched anywhere else in `src-tauri/` (verified with `rg -n "ScopeError::Parse" src-tauri/` — only that one construction line). `ScopeError` derives `#[derive(Error, Debug)]` (`thiserror`) and Display format `"failed to parse bounty scope file {path}: {source}"` stays unchanged.

### Verified `yaml_serde` API facts (do NOT guess)

Checked against Context7 `/yaml/yaml-serde` (0.10.7 README & CLAUDE.md) and docs.rs `yaml_serde/0.10.7/yaml_serde/struct.Error.html`:

- `yaml_serde::from_str` exists at crate root with standard Serde signature `from_str<'de, T>(s: &'de str) -> Result<T, yaml_serde::Error>` where `T: serde::de::Deserialize<'de>` (all 4 call sites already pass `&str`/`&String` and `SkillFrontmatter`, `AgentFrontmatter`, `ScopeFile` are `Deserialize` types — NO schema struct changes).
- `yaml_serde::Error` implements:
  - `std::error::Error` (`core::error::Error` impl documented on docs.rs — works with `thiserror` `#[source]`)
  - `std::fmt::Display` and `std::fmt::Debug`
  - `Send`, `Sync`, `Unpin` auto-traits (compatible with async/tracing usage — none of the 4 sites hold error across `.await`, all sync code)
  - `.location() -> Option<Location>` where `Location` has `.line()` and `.column()` (docs.rs example: `yaml_serde::from_str::<Value>("@invalid_yaml").unwrap_err().location().unwrap()` gives `location.line() == 1`, `location.column() == 1`).
- Cargo.toml usage documented in README: `yaml_serde = "0.10"` with `serde = "1.0"` (default features enabled — `0.10.5+` defines `default = ["std"]`; keep default features enabled — do NOT set `default-features = false`).
- Schemas must NOT change: do NOT touch `SkillFrontmatter`, `AgentFrontmatter`, `ScopeFile`, or any serde field attributes on them.

### Existing test suites in the 4 modules (your regression net)

- `src-tauri/src/skills.rs` — **34** `#[test]`s (skill frontmatter parse + discovery paths).
- `src-tauri/src/skill_opt.rs` — **39** `#[test]`/`#[tokio::test]` tests (module path prefix `skill_opt::tests::`). If Plan 046 landed first, it added 3 more tests here — all must pass.
- `src-tauri/src/agents.rs` — **10** test functions (filter `agents::tests::` — agent frontmatter / discovery tests; verify exact count via test runner output).
- `src-tauri/src/bounty/scope.rs` — ~19 `#[test]`s (module path prefix `bounty::scope::tests::`), including `requires_authorization` (`:701`), `requires_in_scope_rules` (`:716`), `rejects_wildcard_only_host` (`:728`), `decision_order_matches_the_gate_lattice`, and valid-scope `parse_scope(BASE)` cases.
- Verified by audit grep: NO test in these 4 modules asserts verbatim libyaml parser error strings like `"while parsing a block mapping"` or `"did not find expected"`, and no test pattern-matches `ScopeError::Parse { source, .. }` internals. Still run full 4-module suites and never rewrite domain assertions (such as `ScopeError::Unauthorized` vs `ScopeError::Parse` expectations) to paper over a behavioral change — if `scope.yaml` error VARIANT changes for any test input (e.g. `Unauthorized` turning into `Parse` or vice versa), that is a parser semantics difference: STOP (see STOP conditions).

## Commands you will need

| Purpose | Command | Expected on success |
|---|---|---|
| Check call sites before edit | `rg -n "serde_yaml" src-tauri/src` | 5 matches across the 4 listed files (before edit); 0 matches after edit (`rg` exits 1) |
| Resolve lockfile once after Cargo.toml edit | `cargo check --manifest-path src-tauri/Cargo.toml` | exit 0, updates `src-tauri/Cargo.lock` (do NOT pass `--locked` on this ONE step only) |
| Focused tests (after lockfile regen — all use `--locked`) | `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib skills::tests::` and `... --lib skill_opt::tests::` and `... --lib agents::tests::` and `... --lib bounty::scope::tests::` | exit 0 each, all tests pass |
| Clippy (project script) | `bun run clippy` | exit 0 (`cargo clippy ... -- -D warnings`) |
| Rustfmt check | `bun run rustfmt` | exit 0 |
| Full Rust suite (with `--locked` parity to `check:push`) | `cargo test --locked --manifest-path src-tauri/Cargo.toml` | exit 0, 0 failed |
| Commit gate | `bun run check:commit` | exit 0 (runs `biome check .`, `tsc --noEmit`, `rustfmt`, `agent-contracts`) |

Never run `bun test` (wrong test runner for this repo; frontend Vitest not even needed here unless you accidentally touch TS — you must not).

## Scope

**In scope** (the ONLY files you may modify):

- `src-tauri/Cargo.toml` (one dependency line: `serde_yaml = "0.9"` → `yaml_serde = "0.10"`)
- `src-tauri/Cargo.lock` (regenerated by Cargo; commit it together with `Cargo.toml`)
- `src-tauri/src/skills.rs` (`serde_yaml::from_str` → `yaml_serde::from_str` at line 381 — no other changes in this file)
- `src-tauri/src/skill_opt.rs` (`serde_yaml::from_str` → `yaml_serde::from_str` inside `validate_skill_document` — no other changes in this file)
- `src-tauri/src/agents.rs` (`serde_yaml::from_str` → `yaml_serde::from_str` at line 200 — no other changes in this file)
- `src-tauri/src/bounty/scope.rs` (`source: serde_yaml::Error` → `source: yaml_serde::Error` at line 28, `serde_yaml::from_str` → `yaml_serde::from_str` at line 351, PLUS one new unit test at end of existing `mod tests` — no other changes)
- `plans/README.md` (only plan 020 status row, unless reviewer maintains index)

**Out of scope** (do NOT touch):

- Root `Cargo.lock` (does not exist), `lindera`, `serde_yaml_ng`, or `unsafe-libyaml` entries in `Cargo.lock` (they stay — owned by `lindera`).
- Any frontmatter/scope schema struct or serde attribute (`SkillFrontmatter`, `AgentFrontmatter`, `ScopeFile`, scope rule structs) — field names, defaults, `deny_unknown_fields` if present, types unchanged.
- Error-handling policy changes: `skills.rs` still warns and returns `Ok(None)` on parse error; `agents.rs` still warns and returns `None`; `skill_opt.rs` still maps to `SkillOptIoError::InvalidName` without logging; `scope.rs` still maps to `ScopeError::Parse` with identical `path` and Display template.
- Any other dependency version bump (`rig`, `serde`, `indexmap`, etc. — let Cargo add only `yaml_serde` and whatever new transitive crates `yaml_serde` itself requires, and remove `serde_yaml` if nothing else needs it; if Cargo bumps UNRELATED existing crates in `Cargo.lock`, STOP and inspect — avoid `cargo update` broad runs!).
- Other `serde_yaml` mentions in historical docs/`plans/*.md` (historical plan docs are not source — leave them).

## Git workflow

- Branch: `advisor/020-migrate-serde-yaml` (same branch name as original plan; if branch already exists locally and is merged/dead, use `advisor/020-migrate-serde-yaml-refresh` — check with `git branch --list 'advisor/020*'`).
- Commit style: `chore(deps): migrate serde_yaml to yaml_serde across YAML parsers` (conventional style matching repo `git log`, includes `Cargo.lock`).
- Commit hooks run `bun run check:commit`. Never use `--no-verify`. Do NOT push or open a PR unless instructed.

## Steps

### Step 1: Pre-flight checks on call sites and test counts

1. Run `rg -n "serde_yaml" src-tauri/src` → verify exactly **5** matches at `skills.rs:381`, `skill_opt.rs:950`, `agents.rs:200`, `bounty/scope.rs:28`, `bounty/scope.rs:351` (or same lines after Plan 046 shifted line numbers slightly — paths and surrounding code must match excerpts). Also run `rg -n "serde_yaml_ng" src-tauri/src` → 0 matches (exit 1).
2. Run `rg -n "ScopeError::Parse" src-tauri/src` → only `bounty/scope.rs:351` construction site.
3. Run `git branch --list 'advisor/020*'` to pick branch name per Git workflow.

Do NOT run `cargo update` or edit `Cargo.lock` by hand.

### Step 2: Swap dependency and all 5 source occurrences

1. In `src-tauri/Cargo.toml`, replace the single line `serde_yaml = "0.9"` with `yaml_serde = "0.10"` (leave everything else in `Cargo.toml` untouched).
2. Make ONLY these source edits:
   - `src-tauri/src/skills.rs`: `serde_yaml::from_str(frontmatter_str)` → `yaml_serde::from_str(frontmatter_str)` (inside line 381 `match` — keep `match` and `Err(e)` arm unchanged).
   - `src-tauri/src/skill_opt.rs`: `serde_yaml::from_str(&frontmatter)` → `yaml_serde::from_str(&frontmatter)` inside `validate_skill_document` (keep `.map_err(|_| SkillOptIoError::InvalidName)?` unchanged).
   - `src-tauri/src/agents.rs`: `serde_yaml::from_str(frontmatter_str)` → `yaml_serde::from_str(frontmatter_str)` (keep `Err(error)` arm unchanged).
   - `src-tauri/src/bounty/scope.rs`:
     - field type `source: serde_yaml::Error,` → `source: yaml_serde::Error,` (keep `#[source]` attribute above it unchanged).
     - `let file: ScopeFile = serde_yaml::from_str(&raw)` → `let file: ScopeFile = yaml_serde::from_str(&raw)` (keep `.map_err(|source| ScopeError::Parse { ... })` unchanged).

Verify source references clean:
- `rg -n "serde_yaml" src-tauri/src` → exit 1, NO output (0 matches — `"yaml_serde"` does not contain substring `"serde_yaml"`).
- `rg -n "yaml_serde" src-tauri/src` → exactly **5** lines across the 4 `.rs` files.

Regenerate lockfile once (this and ONLY this Cargo invocation omits `--locked`):
- `cargo check --manifest-path src-tauri/Cargo.toml` → exit 0 (Cargo resolves `yaml_serde` `0.10.x`, compiles new YAML backend crates — first build may compile `libyaml-rs`/its C wrapper via `cc`, taking a minute on cold cache — and removes `serde_yaml` from `gospel`'s dependency list).

Inspect lockfile changes before continuing:
- `grep -E '"serde_yaml"|^name = "serde_yaml"$' src-tauri/Cargo.lock` → NO output (exit 1 from grep).
- `grep -A 3 '^name = "yaml_serde"$' src-tauri/Cargo.lock` → shows `name = "yaml_serde"` and `version = "0.10..."` (expect `0.10.7` or compatible `0.10.x`; if it resolved something outside `0.10.x` such as `0.11`, STOP — manifest pin `"0.10"` shouldn't allow that; report version).
- `grep -E '"serde_yaml_ng"|^name = "serde_yaml_ng"$' src-tauri/Cargo.lock` → STILL has matches (expected — `lindera` needs it; do NOT touch).
- `git diff --stat src-tauri/Cargo.lock` → inspect `git diff src-tauri/Cargo.lock` summary: only `serde_yaml` block removed, `"serde_yaml"` line in `gospel`'s deps replaced by `"yaml_serde"`, and `yaml_serde` + its own transitive crates (e.g. `libyaml-rs`) added/updated — NO broad version bumps of `tauri`, `rig`, `tokio`, `serde` core versions unrelated to `yaml_serde`/`libyaml-rs`. If Cargo unexpectedly bumped unrelated crates (rare unless lockfile was stale — baseline `cargo test --locked` passed so lockfile was consistent), STOP and report the diff.

### Step 3: Add parser error location test in `bounty/scope.rs`

In `src-tauri/src/bounty/scope.rs` inside its existing `#[cfg(test)] mod tests` (exemplar: `requires_authorization` at lines 701–711 which uses `tempdir()`, `SCOPE_FILE_RELATIVE_PATH`, `std::fs::create_dir_all`, `std::fs::write`, `BountyScope::load`), append this test near `requires_authorization` or at the end of `mod tests`:

```rust
    #[test]
    fn parse_error_exposes_line_column_location() {
        let workspace = tempdir().unwrap();
        let path = workspace.path().join(SCOPE_FILE_RELATIVE_PATH);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "@invalid_yaml").unwrap();

        match BountyScope::load(workspace.path()) {
            Err(ScopeError::Parse { source, .. }) => {
                let location = source
                    .location()
                    .expect("syntax error must expose a location");
                assert_eq!(location.line(), 1);
                assert!(location.column() >= 1);
                assert!(!source.to_string().is_empty());
            }
            _ => panic!("expected ScopeError::Parse for invalid YAML scope"),
        }
    }
```

(Match indentation of sibling tests in `mod tests` — inside `mod tests` functions are indented 4 spaces, body 8 spaces. `tempdir` and `SCOPE_FILE_RELATIVE_PATH` are already in scope in `scope.rs` tests — verify via `grep -n "use tempfile" src-tauri/src/bounty/scope.rs` — `requires_authorization` uses `tempdir().unwrap()` and `SCOPE_FILE_RELATIVE_PATH` so both are in scope.)

Verify:
- `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib parse_error_exposes_line_column_location` → exit 0, `1 passed`.

### Step 4: Run ALL four module test cohorts (not just skills)

Run each command separately with `--locked` and confirm exit 0 and all tests pass:

1. `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib skills::tests::` → all skills tests pass (34 baseline at `40d5598`).
2. `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib skill_opt::tests::` → all skill_opt tests pass (39 baseline, plus any added by Plan 046 if merged).
3. `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib agents::tests::` → all `agents.rs` tests pass (baseline 10 test fns — check count in runner output; filter `agents::tests::` targets `src-tauri/src/agents.rs`'s `mod tests` — confirm via `grep -n "mod tests" src-tauri/src/agents.rs` and if its test module has a different path use that exact module path so 0 tests filtered out does NOT count as passing: each filtered command MUST print a non-zero `running N tests` line with `N >= 10` for `agents`).
4. `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib bounty::scope::tests::` → all bounty scope tests pass (non-zero `N >= 19`, includes gate lattice and auth-profile tests — zero-match filter printing `running 0 tests` is NOT acceptable; verify `N` non-zero for all 4 commands!).

**Error-variant parity rule (critical for `bounty/scope.rs`)**: all existing scope tests like `requires_authorization` (`Err(ScopeError::Unauthorized)`) and `requires_in_scope_rules` (`Err(ScopeError::EmptyInScope)`) parse VALID YAML and then apply domain validation. If any of them now returns `ScopeError::Parse` instead (meaning `yaml_serde` parsed a valid `scope.yaml` document differently), **STOP** — do NOT change `ScopeError` mapping or test expectations to make `Parse` pass.

### Step 5: Formatting, Clippy, full suite, commit gate

Run from repo root:

- `bun run rustfmt` → if fails only on your edits in `src-tauri/src/bounty/scope.rs` (or line wrap on swapped lines), run `cargo fmt --manifest-path src-tauri/Cargo.toml` and check `git status --short` — rustfmt must not modify any file outside the 4 in-scope `.rs` files (baseline rustfmt was clean at `40d5598`; if any unrelated file gets reformatted, STOP and report — do not blindly checkout files). Re-run `bun run rustfmt` → exit 0.
- `bun run clippy` → exit 0 (zero warnings under `-D warnings`).
- `cargo test --locked --manifest-path src-tauri/Cargo.toml` → exit 0, 0 failed across unit tests + `keychain_test` integration binary (use `--locked` to prove `Cargo.lock` is committed and consistent with `Cargo.toml`).
- `cargo tree --locked --manifest-path src-tauri/Cargo.toml -e normal | grep "serde_yaml v"` → NO output (`grep` exit 1, zero `serde_yaml v...` packages in compiled normal dependency graph). Confirm `yaml_serde` IS present via `cargo tree --locked --manifest-path src-tauri/Cargo.toml -e normal | grep "yaml_serde v"` → at least 1 match (`yaml_serde v0.10...`).
- `bun run check:commit` → exit 0.
- Commit all 6 in-scope files (`Cargo.toml`, `Cargo.lock`, 4 `.rs` files) together so hooks run `check:commit` on the complete change (or commit and update `plans/README.md` row separately if reviewer instructed — never leave `Cargo.toml` without `Cargo.lock` in same commit because push gate uses `--locked`).

## Test plan

- New test: `parse_error_exposes_line_column_location` in `src-tauri/src/bounty/scope.rs` `mod tests` (given verbatim in Step 3) — modelled on `requires_authorization` (`scope.rs:701`) and docs.rs `Error::location` contract. Asserts:
  - malformed YAML maps to `ScopeError::Parse` (not `Unauthorized`/`Missing`),
  - `yaml_serde::Error::location()` returns `Some` with `line() == 1`, `column() >= 1`,
  - `Display` message non-empty (used by `{source}` in `ScopeError` Display and `http_tool` error text).
- Existing regression net (all must pass UNCHANGED — zero edits to any pre-existing test body or assertion):
  - `skills::tests::` — skill frontmatter valid/malformed/edge schemas and discovery.
  - `skill_opt::tests::` — `validate_skill_document` valid/invalid frontmatter names and YAML errors mapping to `InvalidName`.
  - `agents::tests::` — `AgentFrontmatter` parsing and discovery validation.
  - `bounty::scope::tests::` — valid `scope.yaml` parsing (`parse_scope` cases), domain reject variants (`Unauthorized`, `EmptyInScope`, `InvalidRule`), auth profile `env:`/`keychain:` reference parsing, port/method/host rules.
  - Full `cargo test --locked` for cross-module effects (e.g. `harness_profile.rs` tests loading agents/skills, `bounty::http_tool` scope tests).

## Done criteria

ALL must hold (run each yourself — no assumed passes):

- [ ] `rg "serde_yaml" src-tauri/src` exits 1 (0 matches across `src-tauri/src`).
- [ ] `rg -c "yaml_serde::from_str" src-tauri/src` lists `skills.rs` (1), `skill_opt.rs` (1), `agents.rs` (1), `bounty/scope.rs` (1) = 4 files / 4 `from_str` sites, and `grep -F "source: yaml_serde::Error" src-tauri/src/bounty/scope.rs` finds 1 line.
- [ ] `grep -E '"serde_yaml"|^name = "serde_yaml"$' src-tauri/Cargo.lock` exits 1 (no matches); `grep -A 3 '^name = "yaml_serde"$' src-tauri/Cargo.lock` shows `version = "0.10.x"`.
- [ ] `grep -E '"serde_yaml_ng"|^name = "serde_yaml_ng"$' src-tauri/Cargo.lock` still exits 0 (untouched — `lindera` still uses it). `unsafe-libyaml` is NOT required to disappear from `Cargo.lock` (it is `serde_yaml_ng`'s dependency too — verify with `cargo tree -e normal` check below that `serde_yaml` is gone from Gospel's graph).
- [ ] `cargo tree --locked --manifest-path src-tauri/Cargo.toml -e normal | grep "serde_yaml v"` outputs nothing (`grep` exit 1), while `cargo tree --locked --manifest-path src-tauri/Cargo.toml -e normal | grep "yaml_serde v"` outputs `yaml_serde v0.10...`.
- [ ] All 4 filtered test commands in Step 4 exit 0 with non-zero test counts (`N >= 10` on agents, `N >= 19` on scope, `N >= 34` on skills, `N >= 39` on skill_opt or higher if 046 merged).
- [ ] `cargo test --locked --manifest-path src-tauri/Cargo.toml` exits 0 with 0 failed tests.
- [ ] `bun run clippy` exits 0, `bun run rustfmt` exits 0, and `bun run check:commit` exits 0.
- [ ] `git diff --name-only` (or `git show --stat HEAD` once committed) lists ONLY these 6 project files (plus `plans/README.md` if status row updated): `src-tauri/Cargo.toml`, `src-tauri/Cargo.lock`, `src-tauri/src/skills.rs`, `src-tauri/src/skill_opt.rs`, `src-tauri/src/agents.rs`, `src-tauri/src/bounty/scope.rs`. (`src-tauri/Cargo.lock` IS modified — expected; root `Cargo.lock` must NOT exist or be created.)
- [ ] `src-tauri/Cargo.toml` and `src-tauri/Cargo.lock` are committed in the SAME commit (required so `cargo test --locked` passes on a clean checkout).
- [ ] `plans/README.md` status row for plan 020 updated to `DONE` (unless reviewer maintains index).

## STOP conditions

Stop and report back (do not improvise) if:

- Pre-flight `rg -n "serde_yaml" src-tauri/src` does NOT match the expected 4 files (e.g. a new YAML call site appeared elsewhere since `40d5598`, or Plan 046 changes left `serde_yaml` somewhere unexpected) — list the files and report rather than migrating an unplanned file or leaving half migrated.
- Live code at the 5 sites differs from excerpts in error-handling behavior (do not silently re-apply excerpts over newer code; report drift).
- `Cargo.lock` regeneration tries to update unrelated major/minor package versions (any package outside `serde_yaml`/`yaml_serde`/`libyaml*`/directly-required parser deps changing version) — do NOT accept a lockfile-wide churn; report `git diff src-tauri/Cargo.lock`.
- `yaml_serde` resolved version's `Error` lacks `location()` or `std::error::Error` impl (compile failure on `#[source]` or `source.location()` that cannot be resolved without changing `ScopeError`'s public error shape) — do NOT remove `#[source]` or switch `ScopeError::Parse` to `String` source without reporting first (changing `#[source]` field to `String` alters error-chain behavior and is outside approved scope — STOP instead of improvising it).
- ANY existing scope test returns a different `ScopeError` variant than before (e.g. `Unauthorized` became `Parse` or `InvalidRule` became `Parse`), or any valid `SKILL.md`/`AGENT.md` that parsed under `serde_yaml` fails under `yaml_serde` — this signals YAML scalar-resolution/schema behavior change. Report the exact input snippet and both behaviors; never weaken a test assertion or change `ScopeFile` serde attributes to hide it.
- A step's verification fails twice after a reasonable fix attempt, or `--locked` test fails with "lock file needs to be updated" — if lockfile wasn't fully regenerated with `cargo check` because of interrupted step, run `cargo check --manifest-path src-tauri/Cargo.toml` once cleanly and re-inspect `Cargo.lock` diff before re-running `--locked`.

## Maintenance notes

- **Why `yaml_serde = "0.10"` and not `serde_yml` / `serde_yaml` alternatives**: `serde_yaml` 0.9 is deprecated upstream; `serde_yml` was evaluated and excluded in the original 2026-07-20 selection as a deprecated compatibility shim; `yaml_serde` is published under the YAML organization and exposes drop-in `from_str` + Serde `Error`. Docs verified on `0.10.7` (README uses `yaml_serde = "0.10"` with default features; `libyaml-rs` backend and `IndexMap`-backed `Mapping`).
- **Parser diagnostics**: `yaml_serde::Error::location()` returns `Option<Location>` (not all errors carry a location, e.g. some custom serde validation errors — so keep `Display` logging as primary diagnostic and only use `.location()` in tests/optional detail where present, never `.unwrap()` on `location()` in production paths). Step 3's test only unwraps for the known syntax-error input `"@invalid_yaml"` whose docs.rs example guarantees a location.
- **Error semantics in `bounty/scope.rs`**: `ScopeError::Parse` `#[source]` field changes concrete type to `yaml_serde::Error`; any downstream code reading `ScopeError::to_string()` sees `"failed to parse bounty scope file <path>: <yaml_serde Display>"` (`http_tool.rs` wraps `ScopeError` into tool error text). Error wording inside `<yaml_serde Display>` differs slightly from `serde_yaml` — nothing in `src-tauri/src` matches on that parser message text (grep-verified). Note: scope-parse errors are NOT user-secret-bearing strings (`scope.yaml` contains host rules and `env:` variable NAMES, not secret values — secrets are resolved at request time by `http_tool.rs`).
- **Reviewer scrutiny**:
  - Diff on the 4 `.rs` files should be tiny (1 line each in `skills.rs`/`skill_opt.rs`/`agents.rs`, 2 lines + 1 new test in `bounty/scope.rs`) and contain ZERO schema field/serde-attribute edits.
  - `Cargo.lock` diff must remove `serde_yaml` package and its `"serde_yaml"` dep edge while keeping `serde_yaml_ng` untouched — and `Cargo.toml`/`Cargo.lock` must be in the same commit.
  - Confirm filtered test counts were non-zero (common trap: running `-- skill_opt::` vs wrong module path and seeing `0 tests passed` green).
- **Deferred follow-ups (not part of this migration)**: adding schema hardening to `ScopeFile` (e.g. rejecting unknown fields via `deny_unknown_fields`) or changing YAML boolean/coercion policy is a policy/schema decision and intentionally untouched here. YAML parser is now maintained by the YAML organization; watch advisories on `yaml_serde`/`libyaml-rs` alongside other deps.
