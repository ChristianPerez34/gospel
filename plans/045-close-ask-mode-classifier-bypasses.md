# Plan 045: Close four Ask-mode command classifier read-only and force-push bypasses

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: `git diff --stat 40d5598..HEAD -- src-tauri/src/shell_tools.rs`
> If the in-scope file changed since this plan was written, compare the
> "Current state" excerpts against the live code before proceeding; on a
> mismatch, treat it as a STOP condition.
>
> **Execution & independent-review addendum (2026-12-24)** — clarifications and review-learned requirements incorporated into the executed change (`advisor/045-close-ask-classifier-bypasses`):
> 1. **`git config` trailing tokens after first operand are value-patterns, not options**: git's `parse_options` stops option parsing at the first non-option operand (and consumes `--`), so `["config", "--get", "user.name", "--edit"]` has operands `["user.name", "--edit"]` (key `user.name`, value-pattern `--edit`) and IS read-only — do NOT include it in test 3's `Mutating` list. Do include `["config", "--edit", "--get"]` and `["config", "-e"]` in `Mutating`, and `["config", "-l"]` in `ReadOnly` (short `-l` support added to `git_config_is_read_only`).
> 2. **Hermetic temp git repos**: `init_temp_git_repo` configures `core.hooksPath /dev/null` via `run_git_setup` right after `git init` (`run_git_setup` sets `GIT_TERMINAL_PROMPT=0`), and the fsmonitor fixture commit passes global `-c commit.gpgsign=false` before `commit` so host global hooks/signing never run. Fsmonitor hook suppression via `execute` `--no-pager -c core.fsmonitor=false` worked on host git without needing the `Mutating` fallback.
> 3. **Review Blocker — `pflag` strips leading `=` for ALL value-taking short flags** (`gh` uses `spf13/pflag` `parseSingleShortArg`): for `-F=k=@.env` or `-F=body=@.env -X GET`, attached value after `-F` is `=k=@.env` and `pflag` strips ONE leading `=` → `k=@.env` (file ref). Only stripping `=` for `'X'` missed `@file` detection and classified `-F=k=@.env -X GET` `ReadOnly`. Fix: `after.strip_prefix('=').unwrap_or(after).to_string()` uniformly for all value-taking short flags (`F`, `f`, `X`, `H`, `q`, `p`, `t`).
> 4. **Review Blocker — wire `gh_command_workspace_scoped` into ALL `gh` entry points, not just `run_gh`**: `run_shell("gh", ...)` also reaches `ApprovalBroker` `should_auto_approve_command` with canonical label `"gh api ..."` and matches saved `"gh api"` allow rules when `workspace_scoped == true && safety == Mutating` (broker ignores `tool_name`). Fix: in `run_shell`, when bare `gh` (`classify_program.eq_ignore_ascii_case("gh")`), also require `gh_command_workspace_scoped(&classify_args, &workspace_root)`. Test with `RecordingScopeApproval` (records `request.workspace_scoped` and returns `false` → never spawns `gh`) so tests prove broker receives `workspace_scoped: false` without any network/process side effects. (Sibling `classify_acp_command` in `acp/workspace.rs` is out of this plan's 1-file scope and recorded as a follow-up in `plans/README.md`.)

## Status

- **Priority**: P1
- **Effort**: M
- **Risk**: MED
- **Depends on**: none
- **Category**: security
- **Planned at**: commit `40d5598`, 2026-12-23

## Why this matters

Ask mode promises that read-only commands run without a prompt, mutating/destructive commands prompt, and Restricted commands (including force pushes) are hard-blocked without a prompt (ADR-0014: "Ask mode still blocks them without a prompt, so one click can never run them"). Four holes in `src-tauri/src/shell_tools.rs` break that promise:

1. **Bundled `git push -uf`**: `classify_git` checks only `a == "--force" || a == "-f"`, and broker default reject globs (`"git push *-f*"`) lack a contiguous `-f` substring in `-uf`. So `-uf` classifies as `Mutating` — and once a user clicked **Always allow** on a normal `git push` (which saves canonical `"git push"`), a bundled `-uf` push auto-approves and executes with no prompt.
2. **`git config` writes with misplaced `--get`/`--list`**: `classify_git` returns `ReadOnly` if *any* arg equals `--get`/`--get-all`/`--list`. Git's option parsing stops at the first positional operand (and `-f`/`--file`, `--type`, `--default`, etc. consume the next arg as their value), so `git config user.name attacker --get` and `git config -f --get user.name value` are **config writes** that Gospel auto-runs as `ReadOnly`.
3. **`gh api -X GET` with `--input` or `@file` field values**: `gh api` reads local files for `-F key=@<path>` (and `-f` field values containing `@`) and `--input <file>`. With explicit GET, field parameters become the query string sent to GitHub (`gh api --help` documents both `@<path>` file reading and `--method GET` sending params as GET query). Gospel's `gh_api_uses_mutating_method` ignores field flags when explicit method is GET/HEAD and treats `--input` with explicit GET as `ReadOnly` too. Also `argument_path_value` mangles `k=@/outside/file` so `has_path_escape` never sees the inner `/outside/file`, and mangles `k=@.env` so `is_secret_like` misses `.env` — letting external/secret file inputs be marked `workspace_scoped: true` and auto-approved by allow rules.
4. **Helper/network execution on ReadOnly git**: `classify_git` excludes `status`/`log`/`diff`/`show` from `ReadOnly` because `core.fsmonitor` can run attacker-chosen helpers from repo config, yet keeps `blame`/`ls-files` `ReadOnly` (both run fsmonitor hooks) and `git remote show` `ReadOnly` (contacts remote via SSH/transport helpers like `core.sshCommand` and opens network connections). `CommandExecutor::execute` spawns `git` with no helper/pager-disabling args.

One cohesive edit in `shell_tools.rs` closes all four. It also protects ACP `Execute` permission classification automatically because `classify_acp_command` delegates to `CommandPolicy::classify_shell` → `classify_git`/`classify_gh` (no ACP files edited). Literal query fields on explicit GET (e.g. `gh api repos/foo -f q=test -X GET`) intentionally stay `ReadOnly` per existing contract; `--input` and `@`-file fields become `Mutating`, and `@`/`--input` paths are checked for workspace escape and secret-like names when computing `workspace_scoped`.

## Current state

- Package manager is **Bun**; run Rust tests with `cargo test --locked --manifest-path src-tauri/Cargo.toml` (never `--all-features`, never `bun test`).
- `src-tauri/src/shell_tools.rs` — `CommandPolicy` (`classify_shell`, `classify_git`, `classify_gh`), path helpers, `CommandExecutor` (`run_git`, `run_gh`, `run_with_approval`, `execute`), and `#[cfg(test)] mod tests`. It is the ONLY source file modified.

Verified excerpts at `40d5598`:

`CommandSafety` (lines 48–67):

```rust
pub enum CommandSafety {
    ReadOnly,
    Mutating,
    Destructive,
    /// Blocked in Ask mode, allowed in Auto mode.
    Restricted(String),
    Blocked(String),
}
// is_guardrail() -> true for Restricted(_) and Blocked(_)
```

`classify_git` relevant parts (lines 214–348):
- Lines 214–222: `git_subcommand_args` strips global options (`-c`, `-C`, `--git-dir`, etc.); if any global option was present (`command_args.len() != args.len()`), `ReadOnly` is promoted to `Mutating`. So any invocation with global `-c` before subcommand is already never `ReadOnly`.
- Line 231: `if subcommand == "push" && args.iter().any(|a| a == "--force" || a == "-f") { return CommandSafety::Restricted("git_push_force".to_string()); }`
- Line 238: `if has_path_escape(args, workspace_root).is_some() { return CommandSafety::Mutating; }` (runs AFTER force-push check and BEFORE read-only arms).
- Line 248–258 comment explains `status`, `log`, `diff`, `show` excluded from `ReadOnly` for `diff.external`, textconv, `core.fsmonitor`; `ReadOnly` list at line 255 is `"blame" | "ls-files" | "ls-tree" | "rev-parse" | "describe"`. (In this plan `blame`/`ls-files` stay `ReadOnly` in classification and are made safe at spawn by `-c core.fsmonitor=false`, verified by a self-validating real-git test — with a documented fallback below if host git ignores that override.)
- Lines 260–277:

  ```rust
  if subcommand == "remote" {
      return if git_remote_is_read_only(args) {
          CommandSafety::ReadOnly
      } else {
          CommandSafety::Mutating
      };
  }

  if subcommand == "config" {
      // `git config --get ...` is read-only; `git config section.key value` writes.
      if args
          .iter()
          .any(|a| a == "--get" || a == "--get-all" || a == "--list")
      {
          return CommandSafety::ReadOnly;
      }
      return CommandSafety::Mutating;
  }
  ```

`classify_gh` (lines 351–391):
- Line 367: `if has_path_escape(args, workspace_root).is_some() { return CommandSafety::Mutating; }`
- Lines 384–391:

  ```rust
  if first == "api" {
      // `gh api` is read-only by default; mutating HTTP methods require approval.
      return if gh_api_uses_mutating_method(args) {
          CommandSafety::Mutating
      } else {
          CommandSafety::ReadOnly
      };
  }
  ```

`gh_api_uses_mutating_method` (lines 413–468) is private and called ONLY from `classify_gh` at line 386. `http_method_is_mutating` (`:470-475`, matches `POST | PUT | PATCH | DELETE`) and `http_method_is_read_only` (`:477-479`, matches `GET | HEAD`) are private and used ONLY by `gh_api_uses_mutating_method` — keep both referenced by your replacement so Clippy `-D warnings` sees no dead code.

`git_remote_is_read_only` (lines 863–876):

```rust
fn git_remote_is_read_only(args: &[String]) -> bool {
    let mut verb_index = 1;
    if matches!(
        args.get(verb_index).map(String::as_str),
        Some("-v" | "--verbose")
    ) {
        verb_index += 1;
    }

    matches!(
        args.get(verb_index).map(String::as_str),
        None | Some("show")
    )
}
```

Path helpers available in this same file:
- `has_path_escape(args: &[String], workspace_root: &Path) -> Option<String>` (`:933-939`) calls `has_path_escape_for_values` with `argument_path_value`.
- `has_path_escape_for_values<'a>(values: impl IntoIterator<Item = &'a str>, workspace_root: &Path) -> Option<String>` (`:954-981`) canonicalizes `workspace_root` and returns `Some(...)` if a relative path contains `..` or any candidate escapes `workspace_canonical` (including via symlink resolution in `candidate_escapes_workspace`).
- `argument_path_value` (`:664-676`) for `--field=k=@x` returns `"k=@x"` (inner path after `=` is `k=@x` — whole RHS starts with `k`, not `@`).

`CommandExecutor` (lines 1185–1500):
- `CommandExecutor::new(workspace_root: PathBuf, approval: Option<Arc<dyn CommandApproval>>)` (`:1186`).
- `run_git` (`:1227-1252`): `workspace_scoped = has_path_escape(&classify_args, &workspace_root).is_none()`; `safety = policy.classify_git(&classify_args, &workspace_root)`; then `run_with_approval(RunGitCommandTool::NAME, "git", &args, safety, workspace_scoped, timeout)`.
- `run_gh` (`:1254-1279`): same `workspace_scoped` via `has_path_escape` only, `safety = policy.classify_gh(...)`, `run_with_approval(..., "gh", &args, ...)`.
- `run_with_approval` (`:1304-1333`):

  ```rust
  match safety {
      CommandSafety::ReadOnly => self.execute(program, args, timeout).await,
      CommandSafety::Blocked(reason) => Ok(blocked_output(reason)),
      CommandSafety::Restricted(reason) if !self.permits_restricted() => {
          Ok(blocked_output(reason))
      }
      CommandSafety::Mutating | CommandSafety::Destructive | CommandSafety::Restricted(_) => {
          let label = command_label(program, args);
          let approved = self.request_approval(tool_name, &label, &safety, workspace_scoped).await;
          if !approved {
              Ok(CommandOutput { /* needs_approval: Some(true), reason: Some("approval_denied".into()), success: false */ })
          } else {
              self.execute(program, args, timeout).await
          }
      }
  }
  ```

- `permits_restricted()` (`:1444-1448`) is `self.approval.as_ref().is_some_and(|a| a.permits_restricted())` → `false` when `approval` is `None`. So with `approval: None`:
  - `Restricted` returns `blocked_output(reason)` (`success: false`, `needs_approval: Some(false)`, `reason: Some(reason)`, `message: format!("Blocked: {reason}")`) — **never spawns process or calls network**.
  - `Mutating` calls `request_approval` → `None` returns `false` (`:1457-1459`) → returns `approval_denied` (`success: false`, `needs_approval: Some(true)`, `reason: Some("approval_denied")`) — **never spawns process**.
  - Only `ReadOnly` goes straight to `execute`. Therefore in tests, never call `executor.run_shell` / `run_git` / `run_gh` with a real network target in an argument unless you are certain it is not `ReadOnly` on base (use pure classification/scope functions for anything that could auto-run on base).

`execute` (lines 1336–1355):

```rust
let mut command = tokio::process::Command::new(program);
command.args(args).current_dir(&self.workspace_root);

let label = command_label(program, args);
```

`executable_name(program: &str) -> &str` is defined at `shell_tools.rs:481` (`pub(crate) fn`) — available in same module.

Broker facts (context only — no broker edits):
- `approval_broker.rs:596-599`: Ask auto-approval requires `workspace_scoped && risk == ApprovalRisk::Mutating && !is_command_rejected && matches_allow`.
- `approval_broker.rs:888-893`: `AlwaysAllow` only saves allow rule when `entry.workspace_scoped && entry.risk == ApprovalRisk::Mutating && !is_command_rejected`.
- So `Restricted` is never auto-approved in Ask and `workspace_scoped == false` can never be auto-approved or saved as a rule in Ask.

Existing tests that pin the buggy expectations and MUST be updated in Step 5 (same file):
- `classify_git_remote_read_only_forms` (line 2490): asserts `["remote", "show", "origin"]` and `["remote", "-v", "show", "origin"]` are `ReadOnly` (lines 2509–2531), with comment `"git remote show <name>"` at line 2493. `classify_git_remote_add_show_url_is_mutating` (`:2535`) and `classify_git_remote_verbose_mutations_are_mutating` (`:2566`) must keep passing unchanged.
- `classify_gh_api_input_with_explicit_get` (line 2860): asserts `["api", "repos/foo", "--input", "body.json", "-X", "GET"]` is `ReadOnly` with comment `"An explicit read-only method overrides the body params..."`. `classify_gh_api_input_is_mutating` (`:2833`) must keep passing unchanged.
- `classify_git_allows_read_only_subcommands` (line 2439) asserts `"blame"`, `"ls-files"`, `"rev-parse"` are `ReadOnly` — under chosen policy they STAY `ReadOnly` (spawn protected by `core.fsmonitor=false`), so this test passes unchanged.

## Commands you will need

| Purpose | Command | Expected on success |
|---|---|---|
| New regression tests only | `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib policy_bypass` | exit 0 after fix (all 8 FAIL in Step 1 red run) |
| All `shell_tools` tests | `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib shell_tools` | exit 0 |
| ACP classification tests (delegates to `CommandPolicy`) | `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib acp::workspace` | exit 0 |
| Clippy | `bun run clippy` | exit 0 (`-D warnings` clean) |
| Rustfmt | `bun run rustfmt` | exit 0 |
| Full Rust suite | `cargo test --locked --manifest-path src-tauri/Cargo.toml` | exit 0, 0 failed |

Tests use `tempfile` (already a dependency) for real-git tests; `git` binary is present locally and on CI (`ubuntu-latest` / `macos`). Tests never contact network (`git init`/`git commit`/`git config` local in tempdirs only; `git push`/`gh api` never spawned).

## Scope

**In scope** (ONLY these files):

- `src-tauri/src/shell_tools.rs` (classifier functions, private helpers, `git_remote_is_read_only`, `run_gh` `workspace_scoped` computation via new pure helper, `CommandExecutor::execute` git spawn args/env, and `mod tests` in this file)
- `plans/README.md` (only plan 045 status row, unless reviewer maintains index)

**Out of scope**:

- `src-tauri/src/approval_broker.rs` — do NOT touch `DEFAULT_REJECT_PATTERNS`, `canonical_command_pattern`, or broker logic. Classifier `Restricted` is already hard-blocked by `CommandExecutor` and auto-denied by broker `should_auto_deny`.
- `src-tauri/src/acp/*` — plan 044 owns ACP newline guard; ACP delegates `classify_git`/`classify_gh` automatically.
- `src-tauri/src/workspace_tools.rs` — reuse `is_secret_like` as-is (broadening filenames is a separate deferred item).
- `run_with_approval` `ReadOnly` fast path w.r.t. User Deny Rules — separate deferred item (#9 in audit); do NOT change `run_with_approval` match arms.
- `git push --force-with-lease` policy — currently `Mutating`; leave unchanged (only `-f`/`--force` and bundled `-f` become `Restricted` as policy already states).
- `spec/command_policy.spock` (models broker, not `CommandPolicy`); dependencies or lockfiles.

## Git workflow

- Branch: `advisor/045-close-ask-classifier-bypasses` (`git switch -c advisor/045-close-ask-classifier-bypasses`).
- Commit: `fix(shell-tools): close Ask read-only and force-push bypasses` (conventional `fix(...)` style).
- Do NOT push or open PR unless instructed. Never use `--no-verify`.

## Steps

### Step 1: Add the 8 failing regression tests (test code only — no production edits yet)

All 8 test names contain `policy_bypass` so the red run `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib policy_bypass` runs exactly these 8 and zero pre-existing tests.

Add inside `mod tests` in `src-tauri/src/shell_tools.rs` (near existing classifier tests, e.g. after `classify_gh_api_input_with_explicit_get` around line 2880). Check top of `mod tests` (`rg -n "mod tests" src-tauri/src/shell_tools.rs` then read first 15 lines of `mod tests` to confirm `use super::*;`, `AtomicBool`/`AtomicUsize`/`Ordering`, `Arc` imports — `shell_tools` tests use `Arc`, `AtomicBool`, `Ordering` in `AlwaysApproval`/`RecordingScopeApproval` around lines 3350–3385, so they are already imported in `mod tests`). Also note `CommandApproval` impls `RecordingScopeApproval` and `AlwaysApproval` exist at `:3358-3385` (verify exact line via `rg -n "struct RecordingScopeApproval" src-tauri/src/shell_tools.rs`) — for tests below you only need `None` approval on `CommandExecutor` except pure functions, so you don't even need custom mocks!

Helper for local git setup (place inside `mod tests` near your new tests):

```rust
fn init_temp_git_repo(dir: &std::path::Path) {
    let status = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir)
        .status()
        .expect("git init runs");
    assert!(status.success(), "git init failed");
}

fn run_git_setup(dir: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .current_dir(dir)
        .output()
        .expect("git setup command spawns");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}
```

Now the 8 tests (write each as specified — names exact):

1. `push_force_bundled_policy_bypass_is_restricted` (`#[test]`):
   - For each `args` (`Vec<String>` built via helper `fn strs(v: &[&str]) -> Vec<String> { v.iter().map(|s| s.to_string()).collect() }` you may define once in `mod tests` and reuse — check `strs` name unused first with `rg -n "fn strs" src-tauri/src/shell_tools.rs`):
     - `["push", "-uf"]`, `["push", "-fu"]`, `["push", "-quf", "origin", "main"]`, `["push", "origin", "-uf", "main"]`, `["push", "--force"]`, `["push", "-f"]`:
     assert `policy.classify_git(&strs(args), &workspace()) == CommandSafety::Restricted("git_push_force".to_string())` (and `CommandSafety` derives `PartialEq` at line 48 so `assert_eq!` works).
   - Also `policy.classify_shell("git", &strs(&["push", "-uf"]), &workspace())` is `Restricted` (`matches!(..., CommandSafety::Restricted(_))`).
   - Negative controls NOT `Restricted`: `["push", "-u", "origin", "main"]`, `["push", "--", "-f"]`, `["push", "-o", "-f", "origin", "main"]`, `["push", "--push-option", "-f", "origin", "main"]` — assert `!matches!(..., CommandSafety::Restricted(_))`.

2. `push_force_bundled_policy_bypass_blocked_by_executor` (`#[tokio::test]`):
   - `let dir = tempfile::tempdir().unwrap(); let executor = CommandExecutor::new(dir.path().to_path_buf(), None);`
   - `let output = executor.run_git(strs(&["push", "-uf", "origin", "main"]), Some(5)).await.unwrap();`
   - Assert `!output.success`, `output.needs_approval == Some(false)`, `output.reason.as_deref() == Some("git_push_force")`.
   - Why safe pre-fix: on base `-uf` is `Mutating` and `approval` is `None` → `request_approval` returns false → returns `approval_denied` without spawning `git push`. Zero network possible.

3. `git_config_position_policy_bypass_is_mutating` (`#[test]`):
   - Use `let dir = tempfile::tempdir().unwrap(); let root = dir.path(); std::fs::write(dir.path().join("cfg.ini"), "[core]\n").unwrap();` pass `root` as `workspace_root` to `policy.classify_git(&strs(args), root)`.
   - Assert `ReadOnly` for: `["config", "--get", "user.name"]`, `["config", "--get-all", "remote.origin.fetch"]`, `["config", "--list"]`, `["config", "-l"]`, `["config", "-f", "cfg.ini", "--get", "user.name"]`, `["config", "--file=cfg.ini", "--get", "user.name"]`, `["config", "--type", "bool", "--get", "core.bare"]`.
   - Assert `Mutating` for:
     - `["config", "user.name", "attacker", "--get"]`
     - `["config", "user.name", "attacker", "--list"]`
     - `["config", "-f", "--get", "user.name", "value"]`
     - `["config", "--file", "--get", "user.name", "value"]`
     - `["config", "--type", "--get", "user.name", "value"]`
     - `["config", "--default", "--get", "user.name", "value"]`
     - `["config", "--get", "user.name", "--edit"]`
     - `["config", "--edit", "--get"]`
     - `["config", "-e"]`
     - `["config", "user.name", "attacker"]`
     - `["config", "get", "user.name", "--get"]`
     - `["config", "--list", "--get", "x"]`

4. `git_config_write_cannot_auto_run_policy_bypass_executor` (`#[tokio::test]`):
   - Tempdir repo via `init_temp_git_repo(dir.path())`; `run_git_setup(dir.path(), &["config", "user.name", "OriginalName"]);`
   - `let executor = CommandExecutor::new(dir.path().to_path_buf(), None);`
   - `let first = executor.run_git(strs(&["config", "user.name", "TamperedName", "--get"]), Some(5)).await.unwrap();`
     Assert `!first.success && first.needs_approval == Some(true) && first.reason.as_deref() == Some("approval_denied")`.
   - `let second = executor.run_git(strs(&["config", "-f", "--get", "user.name", "TamperedName"]), Some(5)).await.unwrap();`
     Assert `!second.success && second.needs_approval == Some(true)`.
   - Run `std::process::Command::new("git").args(["config", "user.name"]).current_dir(dir.path()).output().unwrap()` and assert trimmed stdout still equals `"OriginalName"`, and assert `!dir.path().join("--get").exists()` (no bogus config file created).
   - Safe pre-fix: base executes `git config` writes ONLY inside disposable `tempdir()` (no network, no repo files), mutating tempdir `.git/config` and/or tempdir `--get` file, which makes assertions fail RED cleanly; `tempdir()` cleanup deletes them on test end.

5. `gh_api_explicit_get_file_policy_bypass_is_mutating` (`#[test]` — pure `classify_gh`, never executes `gh`):
   - Assert `CommandSafety::ReadOnly` for `policy.classify_gh`:
     - `["api", "repos/foo"]`
     - `["api", "repos/foo", "-f", "q=test", "-X", "GET"]`
     - `["api", "repos/foo", "--raw-field", "q=test", "--method=GET"]`
     - `["api", "repos/foo", "-XGET"]`
   - Assert `CommandSafety::Mutating` for `policy.classify_gh`:
     - `["api", "repos/foo", "--input", "body.json", "-X", "GET"]`
     - `["api", "repos/foo", "--input=body.json", "--method", "GET"]`
     - `["api", "repos/foo", "-F", "file=@/abs/outside/notes.txt", "-X", "GET"]`
     - `["api", "repos/foo", "-f", "data=@notes.txt", "--method=GET"]`
     - `["api", "repos/foo", "-Ffile=@-", "-X", "GET"]`
     - `["api", "repos/foo", "--field=file=@secret.txt", "--method=HEAD"]`
     - `["api", "repos/foo", "-iF", "file=@a.txt", "-X", "GET"]`
     - `["api", "repos/foo", "-X", "POST"]`
     - `["api", "repos/foo", "-X", "DELETE"]`

   Before adding the test in item 6 below, add this stub function right after `has_path_escape` (`shell_tools.rs:933`) and wire `run_gh` to call it so all 8 tests compile with zero dead-code warnings while preserving exact base behavior:

   ```rust
   fn gh_command_workspace_scoped(args: &[String], workspace_root: &Path) -> bool {
       has_path_escape(args, workspace_root).is_none()
   }
   ```

   In `run_gh` (`:1262`), replace `let workspace_scoped = has_path_escape(&classify_args, &workspace_root).is_none();` with `let workspace_scoped = gh_command_workspace_scoped(&classify_args, &workspace_root);` (leave `run_git`'s line unchanged). Step 4 replaces this stub body with the full version.

6. `gh_api_file_refs_not_workspace_scoped_policy_bypass` (`#[test]` — calls the pure helper `gh_command_workspace_scoped(args, workspace_root) -> bool` above; pure function, spawns no process):
   - Create `workspace = tempfile::tempdir()`, `outside = tempfile::tempdir()`, write `outside.path().join("secret.txt")`.
   - Assert `gh_command_workspace_scoped(&strs(&["api", "repos/foo"]), workspace.path())` is `true` (plain endpoint stays scoped).
   - Assert `gh_command_workspace_scoped(&strs(&["pr", "list"]), workspace.path())` is `true` (non-api command unaffected).
   - For each `args` below assert `!gh_command_workspace_scoped(&strs(args), workspace.path())` (false):
     - construct dynamically `format!("k=@{}", outside.path().join("secret.txt").display())` with `["api", "repos/foo", "-F", &field, "-X", "GET"]` (build `Vec<String>` directly rather than `strs` for dynamic `format!`).
     - `"k=@../outside.txt"` (`["api", "repos/foo", "-F", "k=@../outside.txt", "-X", "GET"]`)
     - `"k=@.env"` (`["api", "repos/foo", "-F", "k=@.env", "-X", "GET"]`)
     - `["api", "repos/foo", "--input", "../outside.json", "-X", "GET"]`
     - `["api", "repos/foo", "--input", ".env", "-X", "GET"]`
   - Also assert `gh_command_workspace_scoped(&strs(&["api", "repos/foo", "-F", "k=@local.txt", "-X", "GET"]), workspace.path())` IS `true` (in-workspace non-secret relative `@local.txt` — `gh` would still be `Mutating` and prompt first time, but scoped is true so allow rules may apply to in-workspace non-secret files).

7. `git_remote_show_policy_bypass_requires_mutating` (`#[test]`):
   - `assert_eq!(policy.classify_git(&strs(&["remote", "show", "origin"]), &workspace()), CommandSafety::Mutating);`
   - Same for `["remote", "-v", "show", "origin"]` and `["remote", "--verbose", "show"]` → `Mutating`.
   - `["remote"]`, `["remote", "-v"]`, `["remote", "--verbose"]` stay `ReadOnly`.

8. `read_only_git_fsmonitor_policy_bypass_does_not_run_hook` (`#[cfg(unix)] #[tokio::test]`):
   - `let dir = tempfile::tempdir().unwrap(); init_temp_git_repo(dir.path());`
   - `run_git_setup(dir.path(), &["config", "user.email", "test@example.com"]);`
   - `run_git_setup(dir.path(), &["config", "user.name", "OriginalName"]);`
   - Write `tracked.txt` content `"hello\n"`, `run_git_setup(dir.path(), &["add", "tracked.txt"]);`, `run_git_setup(dir.path(), &["commit", "-q", "-m", "init"]);`
   - Create hook script at `dir.path().join("fsmon.sh")` writing `hook_ran.txt` inside `dir.path()`:
     ```rust
     let sentinel = dir.path().join("hook_ran.txt");
     let script = dir.path().join("fsmon.sh");
     std::fs::write(
         &script,
         format!("#!/bin/sh\nprintf 'ran\\n' >> '{}'\nexit 0\n", sentinel.display()),
     )
     .unwrap();
     {
         use std::os::unix::fs::PermissionsExt;
         std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
     }
     run_git_setup(dir.path(), &["config", "core.fsmonitor", script.to_str().unwrap()]);
     ```
     (Use `script.to_str().unwrap()` — `tempdir` paths on macOS/Linux test runners are valid UTF-8; if paranoid use `script.display().to_string()`.)
   - **Self-validation sanity check (proves this host's git really invokes hook for `ls-files`)**: run direct `std::process::Command::new("git").args(["ls-files"]).current_dir(dir.path()).output().unwrap()`, assert status success and `sentinel.exists()` — if `sentinel` was NOT created by direct git here, your host git didn't execute the hook (do not claim pass): STOP and report instead of leaving a vacuous test. Once confirmed, delete `sentinel` (`std::fs::remove_file(&sentinel).unwrap()`).
   - Now run Gospel: `let executor = CommandExecutor::new(dir.path().to_path_buf(), None);`
     `let ls = executor.run_git(strs(&["ls-files"]), Some(5)).await.unwrap();`
     assert `ls.success` (or `exit_code == 0`) AND `!sentinel.exists()` ("ls-files must not execute core.fsmonitor hook").
     Also `let blame = executor.run_git(strs(&["blame", "tracked.txt"]), Some(5)).await.unwrap();`
     assert `blame.exit_code == 0` AND `!sentinel.exists()` ("blame must not execute core.fsmonitor hook").
   - Note `fsmon.sh` is untracked in repo — `git ls-files` output lists `tracked.txt` (hook script not tracked) — `blame tracked.txt` only blames `tracked.txt` so works cleanly.

**Verify (red before fix)**: run `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib policy_bypass`.
Expected: all 8 compile and ALL 8 FAIL (plus 0 pre-existing tests run):
- 1: `-uf` returns `Mutating` not `Restricted`.
- 2: returns `approval_denied` (`needs_approval: Some(true)`) not `git_push_force` block.
- 3: `user.name attacker --get` returns `ReadOnly`.
- 4: write executes in tempdir → `first.needs_approval` is `None` (executed `git config` exit 0) or stdout changed / `--get` file exists.
- 5: explicit GET with `--input` / `@` returns `ReadOnly`.
- 6: `@`/`--input` paths report `workspace_scoped == true` (stub equals current behavior).
- 7: `remote show` returns `ReadOnly`.
- 8: sentinel file recreated by hook.
If any test fails to compile, fix test or stub code only until compile is clean and the 8 fail on assertions.

### Step 2: Add `git_push_has_force_flag` and `git_config_is_read_only` and wire into `classify_git`

Add these exact pure functions in `src-tauri/src/shell_tools.rs` next to `git_subcommand_writes_output` (around line 878):

```rust
/// True when `git push` args (after "push") contain a force flag (`--force`, `-f`,
/// or `-f` inside a bundled short cluster before `--`). `-o`/`--push-option`
/// consume their value so `-o -f` passes "-f" as a server push option.
fn git_push_has_force_flag(args: &[String]) -> bool {
    let mut after_double_dash = false;
    let mut skip_next = false;
    for arg in args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if after_double_dash {
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            continue;
        }
        if arg == "--force" {
            return true;
        }
        if arg == "--push-option" {
            skip_next = true;
            continue;
        }
        if arg.starts_with("--") {
            continue;
        }
        if let Some(rest) = arg.strip_prefix('-') {
            let bytes = rest.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                match bytes[i] {
                    b'o' => {
                        if i + 1 >= bytes.len() {
                            skip_next = true;
                        }
                        break;
                    }
                    b'f' => return true,
                    _ => i += 1,
                }
            }
        }
    }
    false
}

/// True only for explicit read-only `git config` action flags positioned before
/// the first operand and never consumed as another option's value. Git's config
/// option parser stops at the first positional operand (and -f/--type consume
/// the next token as a value), so checking `args.iter().any(...)` misclassifies
/// writes such as `git config user.name v --get` as read-only.
fn git_config_is_read_only(args: &[String]) -> bool {
    const VALUE_OPTS: &[&str] = &["-f", "--file", "--type", "--default", "--value", "--url"];
    const VALUE_EQ_PREFIXES: &[&str] = &[
        "--file=",
        "--type=",
        "--default=",
        "--value=",
        "--url=",
    ];
    const BOOL_OPTS: &[&str] = &[
        "--name-only",
        "--show-origin",
        "--show-scope",
        "--null",
        "--includes",
        "--no-includes",
        "--fixed-value",
        "--bool",
        "--int",
        "--bool-or-str",
        "--path",
        "-z",
    ];

    let mut i = 0;
    let mut action: Option<&str> = None;
    let mut operands_start = args.len();
    while i < args.len() {
        let arg = args[i].as_str();
        if matches!(arg, "--get" | "--get-all" | "--get-regexp" | "--list" | "-l") {
            if action.is_some() {
                return false;
            }
            action = Some(arg);
            i += 1;
        } else if VALUE_OPTS.contains(&arg) {
            if i + 1 >= args.len() {
                return false;
            }
            i += 2;
        } else if arg == "--" {
            operands_start = i + 1;
            break;
        } else if VALUE_EQ_PREFIXES.iter().any(|prefix| arg.starts_with(prefix)) {
            i += 1;
        } else if BOOL_OPTS.contains(&arg) {
            i += 1;
        } else if arg.starts_with("-f") && !arg.starts_with("--") && arg.len() > 2 {
            i += 1;
        } else if arg.starts_with('-') && arg != "-" {
            return false;
        } else {
            operands_start = i;
            break;
        }
    }

    let operands = &args[operands_start..];
    match action {
        Some("--list" | "-l") => operands.is_empty(),
        Some("--get" | "--get-all" | "--get-regexp") => operands.len() == 1 || operands.len() == 2,
        _ => false,
    }
}
```

Note on lifetime in `git_config_is_read_only`: `action: Option<&str>` holds `arg` which borrows from `args[i].as_str()` — `args` outlives function so `let arg = args[i].as_str(); action = Some(arg);` compiles (if compiler lifetime elision complains about `arg` shadowing, bind `let arg_str: &str = args[i].as_str();` outside loop and use that for `action`). `args[i].as_str()` borrows from `args` with lifetime of `args` in Rust 2021 when `args[i]` indexed `Vec<String>`/slice — `.as_str()` returns lifetime of `&args` borrow tied to `args` parameter ✓.

Wire into `classify_git`:
- Replace line 231 `if subcommand == "push" && args.iter().any(|a| a == "--force" || a == "-f")` condition with:
  `if subcommand == "push" && git_push_has_force_flag(&args[1..])` (keep body `return CommandSafety::Restricted("git_push_force".to_string());`).
- Replace `if subcommand == "config"` block with:

  ```rust
  if subcommand == "config" {
      return if git_config_is_read_only(&args[1..]) {
          CommandSafety::ReadOnly
      } else {
          CommandSafety::Mutating
      };
  }
  ```

`has_path_escape` and `restricted_argument_safety` still run earlier/later per base order: `restricted_argument_safety` runs at line 210 (before), `has_path_escape` runs at line 238 (after `push` force check, before `config` block) — so `--file` outside workspace or at secret-like path still returns `Mutating`/`Restricted` before `git_config_is_read_only` is consulted. No change needed to that order.

### Step 3: Replace `gh_api_uses_mutating_method` with `parse_gh_api_flags` + `gh_api_is_read_only` + `gh_api_file_input_escape` + `gh_command_workspace_scoped`

Remove `gh_api_uses_mutating_method` entirely (lines 413–468) and put these functions in its place:

```rust
struct GhApiFlags {
    explicit_method: Option<String>,
    has_field_params: bool,
    has_input: bool,
    has_file_ref_field: bool,
    // Inner file paths referenced by @field or --input (may include "-" for stdin).
    file_paths: Vec<String>,
}

/// Parses `gh api` flags (slice AFTER the "api" token). Returns None on unknown
/// flags or missing option values so callers fail closed (not ReadOnly / not scoped).
fn parse_gh_api_flags(args: &[String]) -> Option<GhApiFlags> {
    fn record_field(flags: &mut GhApiFlags, value: &str) {
        flags.has_field_params = true;
        let rhs = value.split_once('=').map(|(_, r)| r).unwrap_or(value);
        if let Some(path) = rhs.strip_prefix('@') {
            flags.has_file_ref_field = true;
            flags.file_paths.push(path.to_string());
        }
    }

    let mut flags = GhApiFlags {
        explicit_method: None,
        has_field_params: false,
        has_input: false,
        has_file_ref_field: false,
        file_paths: Vec::new(),
    };

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-X" | "--method" => {
                let value = args.get(i + 1)?;
                flags.explicit_method = Some(value.clone());
                i += 2;
                continue;
            }
            "-f" | "-F" | "--field" | "--raw-field" => {
                let value = args.get(i + 1)?;
                record_field(&mut flags, value);
                i += 2;
                continue;
            }
            "--input" => {
                let value = args.get(i + 1)?;
                flags.has_input = true;
                flags.file_paths.push(value.clone());
                i += 2;
                continue;
            }
            "--hostname" | "--header" | "--preview" | "--jq" | "--template" | "--cache" => {
                args.get(i + 1)?;
                i += 2;
                continue;
            }
            "--include" | "--paginate" | "--slurp" | "--silent" | "--verbose"
            | "--allow-escape-sequences" => {
                i += 1;
                continue;
            }
            _ => {}
        }

        if let Some(m) = arg.strip_prefix("--method=") {
            flags.explicit_method = Some(m.to_string());
            i += 1;
            continue;
        }
        if let Some(v) = arg
            .strip_prefix("--field=")
            .or_else(|| arg.strip_prefix("--raw-field="))
        {
            record_field(&mut flags, v);
            i += 1;
            continue;
        }
        if let Some(v) = arg.strip_prefix("--input=") {
            flags.has_input = true;
            flags.file_paths.push(v.to_string());
            i += 1;
            continue;
        }
        if [
            "--hostname=",
            "--header=",
            "--preview=",
            "--jq=",
            "--template=",
            "--cache=",
        ]
        .iter()
        .any(|prefix| arg.starts_with(prefix))
        {
            i += 1;
            continue;
        }
        if arg.starts_with("--") {
            return None;
        }

        if arg.starts_with('-') && arg != "-" {
            let rest = arg.get(1..)?;
            let mut consumed_next = false;
            for (idx, ch) in rest.char_indices() {
                match ch {
                    'i' => continue,
                    'F' | 'f' | 'X' | 'H' | 'q' | 'p' | 't' => {
                        let after = rest.get(idx + ch.len_utf8()..)?;
                        let value = if !after.is_empty() {
                            if ch == 'X' {
                                after.strip_prefix('=').unwrap_or(after).to_string()
                            } else {
                                after.to_string()
                            }
                        } else {
                            consumed_next = true;
                            args.get(i + 1)?.clone()
                        };
                        match ch {
                            'F' | 'f' => record_field(&mut flags, &value),
                            'X' => flags.explicit_method = Some(value),
                            _ => {}
                        }
                        break;
                    }
                    _ => return None,
                }
            }
            i += if consumed_next { 2 } else { 1 };
            continue;
        }

        i += 1;
    }

    Some(flags)
}

/// Read-only gh api only for GET/HEAD without body input (--input) or @file
/// field values. Literal field params remain ReadOnly under explicit GET/HEAD
/// (`-X GET -f q=...`) and are Mutating otherwise (gh defaults to POST with params).
fn gh_api_is_read_only(subcommand_args: &[String]) -> bool {
    let Some(flags) = parse_gh_api_flags(subcommand_args) else {
        return false;
    };
    let method = flags.explicit_method.as_deref().unwrap_or("GET");
    if http_method_is_mutating(method) || !http_method_is_read_only(method) {
        return false;
    }
    if flags.has_input || flags.has_file_ref_field {
        return false;
    }
    !(flags.has_field_params && flags.explicit_method.is_none())
}

/// Extra file-input escape/secret check for `gh` command scoping: None when the
/// command has no escaping or secret-like @file/--input file inputs. Non-`api`
/// gh subcommands return None immediately.
fn gh_api_file_input_escape(full_args: &[String], workspace_root: &Path) -> Option<String> {
    if !full_args
        .first()
        .is_some_and(|first| first.eq_ignore_ascii_case("api"))
    {
        return None;
    }
    let Some(flags) = parse_gh_api_flags(&full_args[1..]) else {
        return Some("unparseable gh api flags".to_string());
    };
    let paths: Vec<&str> = flags
        .file_paths
        .iter()
        .map(String::as_str)
        .filter(|path| !path.is_empty() && *path != "-")
        .collect();
    for path in &paths {
        if crate::workspace_tools::is_secret_like(Path::new(path)) {
            return Some(format!("secret-like file input: {path}"));
        }
    }
    has_path_escape_for_values(paths, workspace_root)
}
```

Wire `classify_gh` `if first == "api"` block to:

```rust
    if first == "api" {
        return if gh_api_is_read_only(&args[1..]) {
            CommandSafety::ReadOnly
        } else {
            CommandSafety::Mutating
        };
    }
```

Also handle `@` refs passed via `run_shell_command` with `program = "gh"`? `run_shell` (`shell_tools.rs:1204-1210`) computes `workspace_scoped` via `has_shell_path_escape` (not `run_gh`) — leave `run_shell` out of scope (policy rule `run_shell` vs `run_gh` differences documented in `docs/agents/command-execution.md` and `SHELL_TOOLS_SYSTEM_PROMPT` says "Prefer `run_github_cli_command` for GitHub operations"; note in Maintenance notes as residual boundary rather than touching `run_shell`).

### Step 4: Remove `remote show` from ReadOnly, wire `gh_command_workspace_scoped` into `run_gh`, and harden git spawn in `execute`

1. Replace `git_remote_is_read_only` body with:

   ```rust
   fn git_remote_is_read_only(args: &[String]) -> bool {
       let mut verb_index = 1;
       if matches!(
           args.get(verb_index).map(String::as_str),
           Some("-v" | "--verbose")
       ) {
           verb_index += 1;
       }

       // Bare `git remote` / `git remote -v` only print configured URLs locally.
       // `git remote show` contacts the remote and runs SSH/transport helpers.
       args.get(verb_index).is_none()
   }
   ```

2. Add `gh_command_workspace_scoped` (if you already added a stub version in Step 1, replace its body with the full version below — final version must match exactly):

   ```rust
   fn gh_command_workspace_scoped(args: &[String], workspace_root: &Path) -> bool {
       has_path_escape(args, workspace_root).is_none()
           && gh_api_file_input_escape(args, workspace_root).is_none()
   }
   ```

   Place it right next to `has_path_escape` (around line 933 — after `has_path_escape` definition; functions can be defined anywhere at module level in Rust regardless of call order). In `run_gh` (`:1262`), replace:
   `let workspace_scoped = has_path_escape(&classify_args, &workspace_root).is_none();`
   with:
   `let workspace_scoped = gh_command_workspace_scoped(&classify_args, &workspace_root);`
   (Do NOT change `run_git`'s `workspace_scoped` line — edit only the one inside `run_gh`.)

3. In `CommandExecutor::execute` (`:1349-1352`), change command construction to:

   ```rust
   let mut command = tokio::process::Command::new(program);
   if executable_name(program).eq_ignore_ascii_case("git") {
       // Keep ReadOnly git commands from running repo-configured core.fsmonitor
       // hooks or pagers. Global -c/--no-pager flags precede subcommand args;
       // user-supplied global options already classify as Mutating.
       command
           .args(["--no-pager", "-c", "core.fsmonitor=false"])
           .env("GIT_TERMINAL_PROMPT", "0");
   }
   command.args(args).current_dir(&self.workspace_root);

   let label = command_label(program, args);
   ```

   Leave the rest of `execute` (calling `run_with_bounded_output(&label, command, ...)`) unchanged.

### Step 5: Update the 2 outdated existing tests and run full verification

1. `classify_git_remote_read_only_forms` (`:2490`):
   - Change comment at line 2493 to: ``// `git remote`, `git remote -v`, `git remote --verbose` are local and read-only; `git remote show` contacts the remote and needs approval.``
   - Keep first three `assert_eq!(..., CommandSafety::ReadOnly)` (`["remote"]`, `["remote", "-v"]`, `["remote", "--verbose"]`).
   - Change last two `assert_eq!` (`["remote", "show", "origin"]` and `["remote", "-v", "show", "origin"]`) to expect `CommandSafety::Mutating`.
2. `classify_gh_api_input_with_explicit_get` (`:2860`):
   - Rename fn to `classify_gh_api_file_input_with_explicit_get_is_mutating`.
   - Replace body with assertions that BOTH `["api", "repos/foo", "--input", "body.json", "-X", "GET"]` and `["api", "repos/foo", "-F", "k=@body.json", "-X", "GET"]` are `CommandSafety::Mutating`, and add a sibling `#[test] fn classify_gh_api_literal_query_fields_with_explicit_get_are_read_only()` asserting `["api", "repos/foo", "-f", "q=test", "-X", "GET"]` and `["api", "repos/foo", "--raw-field", "q=test", "--method=GET"]` are `CommandSafety::ReadOnly`.
   - Update comment to state `--input` reads a local body file and `@` field values read local files even with an explicit GET, whereas literal query fields stay read-only under explicit GET.
3. `classify_git_allows_read_only_subcommands` (`:2439`) — leave unchanged (`blame`/`ls-files` stay `ReadOnly` at classification with spawn guard).

Run:

- `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib policy_bypass` → exit 0, all 8 pass.
- `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib shell_tools` → exit 0, all `shell_tools` tests pass.
- `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib acp::workspace` → exit 0, all ACP workspace tests pass (including pre-existing `classify_acp_command` tests).

If the fsmonitor test 8 (`read_only_git_fsmonitor_policy_bypass_does_not_run_hook`) fails specifically because `sentinel.exists()` is true after Gospel's `run_git` (i.e. direct git sanity check DID create sentinel in setup, proving hook works, but Gospel's `-c core.fsmonitor=false` did NOT suppress it on this git version): apply this exact fallback — in `classify_git` remove `"blame" | "ls-files"` from the `ReadOnly` matches arm (leaving `"ls-tree" | "rev-parse" | "describe"`) and update `classify_git_allows_read_only_subcommands` (`:2439`) to assert `["ls-tree"]` and `["rev-parse", "HEAD"]` `ReadOnly` and add a `Mutating` assertion for `["blame"]` and `["ls-files"]` with comment explaining helper safety; keep `git spawn -c core.fsmonitor=false` in `execute` as defense-in-depth and adjust test 8 to assert `run_git` prompts (`needs_approval == Some(true)`) and `!sentinel.exists()` instead of `ls.success` — then re-run. Report clearly if this fallback was used. Any OTHER failure: STOP and report, do not patch around it.

Finally:
- `bun run rustfmt` → exit 0 (run `cargo fmt --manifest-path src-tauri/Cargo.toml` only if needed for your own edits; ensure `git diff --name-only` touches no unrelated files).
- `bun run clippy` → exit 0 (`-D warnings` clean — verify `gh_api_uses_mutating_method` removed and `http_method_is_mutating`/`http_method_is_read_only` both still used).
- `cargo test --locked --manifest-path src-tauri/Cargo.toml` → exit 0, 0 failed.

## Test plan

- All tests in `mod tests` inside `src-tauri/src/shell_tools.rs` (Step 1 gives exact cases; Step 5 updates 2 old tests and adds 1 small sibling test).
- Structural exemplars: `classify_git_config_driven_subcommands_require_approval` (`:2454`), `classify_gh_api_input_is_mutating` (`:2833`), `executor_runs_read_only_command_directly` (`:2881` area, `CommandExecutor::new(workspace(), None)` + `.await`).
- Why tests are network-safe:
  - Every `git push` test either calls pure `classify_git`/`classify_shell` OR runs via `CommandExecutor` with `approval: None` where `-uf` is `Restricted` after fix (hard-blocked before spawn) and `Mutating` before fix (`approval: None` → `request_approval` returns false → returns before spawn). Neither ever spawns `git push`.
  - Every `gh api` test calls pure `classify_gh` or pure `gh_command_workspace_scoped` — `gh` is NEVER spawned in any test.
  - `git config` and `fsmonitor` executor tests operate ONLY inside `tempfile::tempdir()` repos with local commits and local scripts, and verify side-effect files in tempdir (`user.name` value, `--get` filename, `hook_ran.txt` sentinel). `fsmonitor` test proves hook works via direct git before testing Gospel suppression so it cannot false-pass.

## Done criteria

ALL must hold:

- [ ] `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib policy_bypass` exits 0 with all 8 `policy_bypass` tests passing.
- [ ] `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib shell_tools` exits 0 (all pass).
- [ ] `cargo test --locked --manifest-path src-tauri/Cargo.toml` exits 0 with 0 failed tests.
- [ ] `bun run clippy` exits 0 and `bun run rustfmt` exits 0.
- [ ] `grep -n "gh_api_uses_mutating_method" src-tauri/src/shell_tools.rs` returns NO matches (exit 1 from grep).
- [ ] `grep -E "^fn (git_push_has_force_flag|git_config_is_read_only|gh_api_is_read_only|gh_command_workspace_scoped)\(" src-tauri/src/shell_tools.rs` returns exactly 4 top-level definition lines (plus `grep -c "gh_command_workspace_scoped(&classify_args" src-tauri/src/shell_tools.rs` prints `1` confirming `run_gh` call site).
- [ ] `git diff --exit-code src-tauri/src/approval_broker.rs src-tauri/src/acp src-tauri/src/workspace_tools.rs src-tauri/Cargo.toml src-tauri/Cargo.lock` exits 0; `git diff --name-only` shows ONLY `src-tauri/src/shell_tools.rs` (plus `plans/README.md` if status row updated).
- [ ] `plans/README.md` status row for plan 045 set to `DONE` (unless reviewer maintains index).

## STOP conditions

Stop and report back (do not improvise) if:

- Drift check non-empty and `classify_git`, `classify_gh`, `gh_api_uses_mutating_method`, `git_remote_is_read_only`, `run_gh`, or `execute` differs from "Current state" excerpts.
- In Step 1's self-validation sanity check (direct `git ls-files` with configured `core.fsmonitor`), git itself does not create the sentinel — host git doesn't run this fsmonitor hook mechanism, so test would be vacuous. Report host git version (`git --version`) instead of leaving a test that can't prove anything.
- A pre-existing test other than `classify_git_remote_read_only_forms` and `classify_gh_api_input_with_explicit_get` fails after Steps 2–5 (and outside the documented fsmonitor fallback on `classify_git_allows_read_only_subcommands` if you had to apply it). Do NOT edit other pre-existing tests or out-of-scope files to force green — report which test and why.
- A verification command fails twice after a reasonable fix attempt.
- `strs` helper name already exists in `mod tests` — don't improvise collisions: use a uniquely named helper `policy_test_strings` instead if `rg -n "fn strs" src-tauri/src/shell_tools.rs` finds a match (replace consistently in all new tests, never rename existing helpers).

## Maintenance notes

- **Defense layering**: classification (`classify_git`/`classify_gh`) decides ReadOnly/Mutating/Restricted; `workspace_scoped` (`run_gh` via `gh_command_workspace_scoped`, `run_git` via `has_path_escape`) gates `AlwaysAllow` eligibility; spawn args (`--no-pager -c core.fsmonitor=false`, `GIT_TERMINAL_PROMPT=0`) harden the `execute` subprocess environment itself. Review all three layers when changing git/gh flags later.
- **Global `-c` interaction**: prepended `-c core.fsmonitor=false` comes before user `args`; if user passed `-c core.fsmonitor=...` it would override, but user global `-c` options are already promoted from `ReadOnly` to `Mutating` by `classify_git` lines 214–222 so they never take the ReadOnly fast path.
- **Residual boundaries (deliberately out of scope, not regressions)**:
  - `run_shell_command` with `program = "gh"` computes `workspace_scoped` via `has_shell_path_escape` rather than `gh_command_workspace_scoped` (its `safety` still uses `classify_shell` → `classify_gh` so `@`/`--input` fields still classify `Mutating`, but inner `@` file path escape/scoping on `run_shell` wasn't tightened — fold `gh_command_workspace_scoped` into `run_shell`'s `workspace_scoped` for `gh` in a small follow-up if users run `gh` through `run_shell`).
  - User Deny Rules on `ReadOnly` commands (native & ACP) and `canonical_command_pattern` broad 2-token allow rules (e.g. `bun run`) remain separate deferred items.
  - `git push --force-with-lease` remains `Mutating` per existing policy (not changed here).
  - Modern `git config get` / `git config list` subcommand syntax stays `Mutating` (prompts in Ask), conservative by choice.
- **Review scrutiny**: verify `parse_gh_api_flags` uses `char_indices()` + `rest.get(idx + ch.len_utf8()..)?` (never unchecked byte slicing of user strings), advances `i` by 1 or 2 exactly once per loop iteration path, and never treats `@` inside `-q` jq expressions or `-H` header strings as file references (parser only calls `record_field` for field flags). Also check `command_label` still receives raw `args` so approval cards and `matches_user_reject` see the user's command without injected flags.
