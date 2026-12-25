# Plan 044: Reject newline-containing ACP shell strings from read-only auto-approval

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: `git diff --stat 40d5598..HEAD -- src-tauri/src/acp/workspace.rs`
> If the in-scope file changed since this plan was written, compare the
> "Current state" excerpts against the live code before proceeding; on a
> mismatch, treat it as a STOP condition.

## Status

- **Priority**: P1
- **Effort**: S
- **Risk**: LOW
- **Depends on**: none
- **Category**: security
- **Planned at**: commit `40d5598`, 2026-12-23

## Why this matters

ACP external agents (Factory Droid, Devin, Gemini CLI) request permission for `ToolKind::Execute` tool calls carrying a `command` string that the external agent executes **through a shell**. ADR-0020 says read-only shell commands auto-resolve while mutating commands route through the Approval Broker. Gospel's `classify_acp_command` approximates shell splitting with `split_compound_commands` + `shell_words::split`. Those disagree on newline (`\n`, `\r`): `split_compound_commands` only splits on `;`, `|`, and `&` outside quotes, and `shell_words` consumes unquoted `\n`/`\r` as ordinary whitespace. So a multi-line command like `"ls\ntouch pwned"` tokenizes as `program = "ls"` with args `["touch", "pwned"]` — treated as `ls` on two relative filenames. `CommandPolicy::classify_shell("ls", ...)` returns `CommandSafety::ReadOnly` (its metacharacter check never sees `\n` because `shell_words` already ate it). `is_read_only_execute` then returns `true`, and `request_permission` auto-selects `allow_once`/`allow_always` without calling the broker, **even in Ask mode**. The external agent's shell executes every line.

Returning `RequiresApproval { risk: CommandRisk::Mutating, workspace_scoped: false }` for any command containing `\n` or `\r` routes multi-line commands to `ApprovalBroker`. With that exact verdict (`Mutating`, non-workspace-scoped):
- In **Ask** mode, broker `should_auto_deny` is `false` (only `Restricted` auto-denies in Ask) and `should_auto_approve` is `false` (`workspace_scoped` is `false`), so the user is **prompted** with the full multi-line command in `summary` (`ApprovalRequest::command` sets `summary = command`). It is never auto-approved and `AlwaysAllow` never persists a rule (`approval_broker.rs:888-893` requires `entry.workspace_scoped`).
- In **Auto** mode, broker `should_auto_approve` returns `!matches_user_reject`, so it auto-approves through the broker unless a saved User Deny Rule matches — matching ADR-0014 ("Auto mode runs every command... except those matching a User Deny Rule").

Single-line read-only commands (`ls -la`, `cat foo.txt && rg pattern notes.txt`) keep auto-approving unchanged.

## Current state

- Package manager is **Bun**; run backend tests with `cargo test --locked --manifest-path src-tauri/Cargo.toml`.
- `src-tauri/src/acp/workspace.rs` — ACP workspace containment, path policy, and ACP command classification. The ONLY source file you modify. Its `#[cfg(test)] mod tests` is at lines 291–379 of the same file.

Verified excerpts at `40d5598`:

Imports at line 13–19 (note `serde_json::Value` imported; `json!` macro is NOT imported — write `serde_json::json!` fully qualified in tests):

```rust
use agent_client_protocol::v1::schema::{RequestPermissionRequest, ToolKind};
...
use serde_json::Value;
```

`classify_acp_command` (lines 95–150):

```rust
/// ... existing doc comment at lines 95-98 ...
pub fn classify_acp_command(command: &str, workspace_root: Option<&Path>) -> AcpCommandVerdict {
    let root = workspace_root.unwrap_or_else(|| Path::new("."));
    let mut worst_safety: Option<CommandSafety> = None;
    let mut all_scoped = workspace_root.is_some();
    let mut any_segment = false;

    for segment in split_compound_commands(command) {
        let Ok(parts) = shell_words::split(segment) else {
            return AcpCommandVerdict::RequiresApproval {
                risk: CommandRisk::Mutating,
                workspace_scoped: false,
            };
        };
        // ... classifies each segment via CommandPolicy.classify_shell ...
    }
    // ... combines into worst_safety; if !any_segment returns Restricted ...
    match worst_safety.unwrap_or(CommandSafety::ReadOnly) {
        CommandSafety::ReadOnly => AcpCommandVerdict::ReadOnly,
        CommandSafety::Mutating => AcpCommandVerdict::RequiresApproval {
            risk: CommandRisk::Mutating,
            workspace_scoped: all_scoped,
        },
        // ... Destructive / Restricted / Blocked arms ...
    }
}
```

`AcpCommandVerdict` (defined above line 99 — variants used by existing tests at `:299-325`):

```rust
AcpCommandVerdict::ReadOnly
AcpCommandVerdict::RequiresApproval { risk: CommandRisk, workspace_scoped: bool }
```

It implements `Debug` and `PartialEq`/`Eq` (existing tests call `assert_eq!` on it at lines 298 and 319).

`is_read_only_execute` (lines 257–276):

```rust
pub fn is_read_only_execute(
    params: &RequestPermissionRequest,
    workspace_root: Option<&Path>,
) -> bool {
    if params.tool_call.fields.kind != Some(ToolKind::Execute) {
        return false;
    }
    let command = params
        .tool_call
        .fields
        .raw_input
        .as_ref()
        .and_then(|v| {
            v.get("command")
                .or_else(|| v.get("cmd"))
                .and_then(Value::as_str)
        })
        .unwrap_or("");
    classify_acp_command(command, workspace_root) == AcpCommandVerdict::ReadOnly
}
```

How downstream code consumes our verdict (context — do NOT modify these files):

- `src-tauri/src/acp/turn.rs:560-577` (`AcpTurnHandler::request_permission`): if `is_read_only_execute` true, selects `allow_once`/`allow_always` from `request.options` and returns immediately. Otherwise builds request via `build_approval_request` and awaits `self.approval_broker.request_with_decision(approval)` (if `approval_broker` is `None`, returns `Cancelled` — safe deny).
- `build_approval_request` in this same file (`src-tauri/src/acp/workspace.rs:192-206`):

  ```rust
  let (risk, workspace_scoped) = match classify_acp_command(command, workspace_root) {
      AcpCommandVerdict::ReadOnly => (CommandRisk::Mutating, false),
      AcpCommandVerdict::RequiresApproval { risk, workspace_scoped } => (risk, workspace_scoped),
  };
  return ApprovalRequest::command(
      agent_provider,
      command,
      format!("{agent_name} requested permission: {title}"),
      risk,
      run_id,
  )
  .with_workspace_scope(workspace_scoped);
  ```

  (`ApprovalRequest::command` sets `summary = command` and converts `CommandRisk` to broker `ApprovalRisk` via `.into()`; `.with_workspace_scope(false)` sets `workspace_scoped: false`.)
- Broker `request_with_decision` (`src-tauri/src/approval_broker.rs:782-800`) checks `should_auto_deny` then `should_auto_approve` (`:577-609`): `should_auto_deny` is `kind == Command && risk == Restricted && mode != Auto`; `should_auto_approve` for `Command` in Ask requires `workspace_scoped && risk == Mutating && !rejected && allow`, and in Auto requires `!matches_user_reject`. So `Mutating` + `workspace_scoped: false` prompts in Ask and auto-approves in Auto unless user-denied — verified.

Decided tradeoffs to honor:

- ADR-0014 (`docs/adr/0014-auto-mode-runs-all-commands.md`): Ask prompts for mutating/destructive and hard-blocks Restricted; Auto runs every command through broker except User Deny Rules. Our verdict follows that exactly — do NOT return an error directly from `request_permission` (would skip broker Auto/User-Deny semantics and edit `turn.rs`).
- `command_policy.spock` models `ApprovalBroker`, NOT `classify_acp_command` — no Spock spec change is needed (`spock spec/` is still a cheap sanity check).

## Commands you will need

| Purpose | Command | Expected on success |
|---|---|---|
| ACP workspace tests | `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib acp::workspace` | exit 0 after Step 2 (new tests FAIL in Step 1 before fix) |
| All ACP tests | `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib acp::` | exit 0 |
| Clippy (warnings denied) | `bun run clippy` | exit 0, zero warnings |
| Rustfmt check | `bun run rustfmt` | exit 0 |
| Full Rust suite | `cargo test --locked --manifest-path src-tauri/Cargo.toml` | exit 0, 0 failed |

`.githooks/pre-commit` runs `bun run check:commit` on commit. Never use `--no-verify`.

## Scope

**In scope** (the ONLY files you may modify):

- `src-tauri/src/acp/workspace.rs` (newline guard + doc comment on `classify_acp_command`, plus tests inside its existing `#[cfg(test)] mod tests`)
- `plans/README.md` (only to update plan 044's status row, unless a reviewer maintains the index)

**Out of scope**:

- `src-tauri/src/acp/turn.rs` (`request_permission`, `write_text_file` — untouched; plan 043 edits `turn.rs` independently).
- `src-tauri/src/approval_broker.rs` (`split_compound_commands` is shared with broker pattern matching — do NOT change it; put guard in `classify_acp_command`).
- `src-tauri/src/shell_tools.rs` (`run_shell_command` executes programs directly without a shell; separate deferred plan).
- `spec/*.spock` (not modeling `classify_acp_command`).
- Single-line command classification results — must remain identical to base.
- Dependencies or lockfiles.

## Git workflow

- Branch: `advisor/044-acp-newline-readonly-bypass` (`git switch -c advisor/044-acp-newline-readonly-bypass`).
- Single commit: `fix(acp): require approval for multiline shell commands`.
- Do NOT push or open a PR unless instructed. Never use `--no-verify`.

## Steps

### Step 1: Add failing regression tests

In `src-tauri/src/acp/workspace.rs`, inside `#[cfg(test)] mod tests` (line 291, after `destructive_and_restricted_never_scoped` ending at line 378), add the following verbatim (all schema types used were verified against `agent-client-protocol-schema` 1.21.2, which this crate re-exports at `agent_client_protocol::v1::schema`):

```rust
    fn execute_permission_params(command: &str) -> RequestPermissionRequest {
        use agent_client_protocol::v1::schema::{
            SessionId, ToolCallId, ToolCallUpdate, ToolCallUpdateFields,
        };
        RequestPermissionRequest::new(
            SessionId::new("sess-test"),
            ToolCallUpdate::new(
                ToolCallId::new("tc-1"),
                ToolCallUpdateFields::default()
                    .kind(ToolKind::Execute)
                    .raw_input(serde_json::json!({ "command": command })),
            ),
            Vec::new(),
        )
    }

    #[test]
    fn multiline_acp_commands_are_not_read_only_and_not_scoped() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("foo.txt"), "x").unwrap();
        for command in [
            "ls\ntouch pwned",
            "pwd\nrm -rf /",
            "ls -la\r\ntouch pwned",
            "echo hello\nid",
            "cat foo.txt\ncp a /tmp/out",
            "ls\n\"quoted second\"",
            "ls\rcd ..",
        ] {
            assert_eq!(
                classify_acp_command(command, Some(dir.path())),
                AcpCommandVerdict::RequiresApproval {
                    risk: CommandRisk::Mutating,
                    workspace_scoped: false,
                },
                "multiline command {command:?} must require unscoped approval"
            );
        }
        // Single-line read-only behavior is unchanged.
        assert_eq!(
            classify_acp_command("ls -la", Some(dir.path())),
            AcpCommandVerdict::ReadOnly
        );
        assert_eq!(
            classify_acp_command("cat foo.txt", Some(dir.path())),
            AcpCommandVerdict::ReadOnly
        );
    }

    #[test]
    fn multiline_execute_permission_request_is_not_auto_approved() {
        let dir = tempfile::tempdir().unwrap();
        let multiline = execute_permission_params("ls\ntouch pwned");
        assert!(!is_read_only_execute(&multiline, Some(dir.path())));

        let single = execute_permission_params("ls -la");
        assert!(is_read_only_execute(&single, Some(dir.path())));
    }
```

Also assert the broker-facing approval request built from a multi-line permission request never auto-approves in Ask by adding this small assertion to `multiline_execute_permission_request_is_not_auto_approved` (uses `build_approval_request` in same file and `super::AcpBackend` — check module path: inside `acp::workspace::tests`, `super::super::AcpBackend` or `crate::acp::AcpBackend` — use `crate::acp::AcpBackend::FactoryDroid`, fully qualified, always compiles):

```rust
        let req = build_approval_request(
            &multiline,
            Some(dir.path()),
            Some("run-1"),
            crate::acp::AcpBackend::FactoryDroid,
        );
        assert_eq!(req.risk, crate::approval_broker::ApprovalRisk::Mutating);
        assert!(!req.workspace_scoped);
```

(`ApprovalRequest` fields `risk: ApprovalRisk` and `workspace_scoped: bool` are both `pub` at `approval_broker.rs:72, 74`, and `ApprovalRisk` derives `PartialEq, Eq` at `approval_broker.rs:41` so `assert_eq!` compiles.)

**Verify (red)**: `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib acp::workspace` → compiles cleanly and the TWO new tests fail (`multiline_acp_commands_are_not_read_only_and_not_scoped` and `multiline_execute_permission_request_is_not_auto_approved`) because base code returns `ReadOnly`. All 6 pre-existing tests in `acp::workspace` pass. If a builder method or field doesn't compile, check exact types in schema file `~/.cargo/registry/src/*/agent-client-protocol-schema-1.21.2/src/v1/tool_call.rs` and fix test fixture ONLY (not production code) until it compiles and fails on the `assert_eq!`/`assert!` logic.

### Step 2: Add newline guard at the very top of `classify_acp_command`

In `src-tauri/src/acp/workspace.rs`, immediately after the signature line of `classify_acp_command` (before `let root = ...`) insert:

```rust
    // The ACP backend executes `command` through a shell, so every newline-
    // separated line runs. shell_words consumes unquoted \n/\r as whitespace
    // and would merge later lines into the first command's arguments, hiding
    // them from metacharacter checks and per-segment classification. Route
    // multi-line strings to broker approval (prompt in Ask, broker policy in
    // Auto) instead of read-only auto-approval.
    if command.contains('\n') || command.contains('\r') {
        return AcpCommandVerdict::RequiresApproval {
            risk: CommandRisk::Mutating,
            workspace_scoped: false,
        };
    }
```

And append one sentence to the doc comment right above `classify_acp_command`: `Multi-line commands containing \n or \r always require broker approval with workspace_scoped: false.`

**Verify (green)**: `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib acp::workspace` → exit 0, all 8 tests (6 existing + 2 new) pass.

### Step 3: Full ACP tests, formatting, Clippy, and full backend suite

Run from repo root:

- `bun run rustfmt` → exit 0 (if only your new lines need formatting, run `cargo fmt --manifest-path src-tauri/Cargo.toml` and confirm `git diff --name-only` only shows `src-tauri/src/acp/workspace.rs` among source files, then re-run `bun run rustfmt`).
- `bun run clippy` → exit 0 (`-D warnings` clean).
- `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib acp::` → exit 0, all ACP tests pass.
- `cargo test --locked --manifest-path src-tauri/Cargo.toml` → exit 0, 0 failed.
- Optional if `spock` on PATH: `spock spec/` → 8 models pass (spec untouched).

## Test plan

- Location: `#[cfg(test)] mod tests` inside `src-tauri/src/acp/workspace.rs` (exact code given in Step 1).
- Structural exemplar: neighboring `read_only_commands_auto_approve` (`:296`) and `destructive_and_restricted_never_scoped` (`:369`) — sync `#[test]` fns with `tempfile::tempdir().unwrap()`.
- Cases:
  - LF, CRLF, bare `\r`, quoted second line, workspace read + restricted second line (`rm -rf /`), escaping `cp` — all return unscoped `Mutating` approval (never `ReadOnly`, never auto-approvable by allow rules).
  - `is_read_only_execute` returns `false` on a real schema `RequestPermissionRequest` with `ToolKind::Execute` and multi-line `command`, and `true` on `"ls -la"`.
  - `build_approval_request` produces broker `ApprovalRisk::Mutating` with `workspace_scoped == false` → broker prompts in Ask and never saves an allow rule.
  - Single-line controls (`"ls -la"`, `"cat foo.txt"`) stay `ReadOnly`.

## Done criteria

ALL must hold:

- [ ] `cargo test --locked --manifest-path src-tauri/Cargo.toml --lib acp::workspace` exits 0 with 8 passed tests.
- [ ] `cargo test --locked --manifest-path src-tauri/Cargo.toml` exits 0 with 0 failed tests.
- [ ] `bun run clippy` exits 0 and `bun run rustfmt` exits 0.
- [ ] `grep -F "if command.contains('\n') || command.contains('\r')" src-tauri/src/acp/workspace.rs` finds exactly 1 line.
- [ ] `git diff --exit-code src-tauri/src/acp/turn.rs src-tauri/src/shell_tools.rs src-tauri/src/approval_broker.rs src-tauri/Cargo.toml src-tauri/Cargo.lock` exits 0 (none of those modified), and `git diff --name-only` lists only `src-tauri/src/acp/workspace.rs` (plus `plans/README.md` if status row updated).
- [ ] `plans/README.md` status row for plan 044 set to `DONE` (unless reviewer maintains index).

## STOP conditions

Stop and report back if:

- Drift check is non-empty and `classify_acp_command` / `is_read_only_execute` / `build_approval_request` logic differs from excerpts.
- `ApprovalRequest` `risk` or `workspace_scoped` fields are not publicly readable in your checkout (inspect `approval_broker.rs` — do NOT modify `approval_broker.rs` to widen them; assert via broker behavior or drop only those two field assertions if blocked and report).
- After Step 2, ANY pre-existing test in `acp::workspace`, `shell_tools`, or `acp::` fails — do not edit pre-existing tests or out-of-scope files to force green; report which test failed and why.
- A verification command fails twice after a reasonable fix attempt.

## Maintenance notes

- Why not `Restricted` risk for multiline: `Restricted` in Ask is auto-denied by the broker without letting the user approve a legitimate multi-line read sequence (`ls\npwd`). `Mutating` with `workspace_scoped: false` prompts the user in Ask with the full multi-line command (`summary` is `command` via `ApprovalRequest::command`), blocks allow-rule auto-approval and persistence, and follows Auto/User Deny Rules through the broker per ADR-0014.
- Why `turn.rs` needs no edit: `request_permission` (`turn.rs:560-577`) already routes everything failing `is_read_only_execute` into `build_approval_request` + `broker.request_with_decision`. Putting the guard in `classify_acp_command` also covers any future caller of `classify_acp_command` or `is_read_only_execute`.
- Reviewer should confirm guard runs BEFORE `split_compound_commands` (splitting first would never separate `\n` segments anyway, but running first avoids tokenizing lines together at all) and that doc comment matches behavior.
- Related deferred items intentionally NOT in this diff: User Deny Rules on single-line ACP/native `ReadOnly` commands, native `shell_tools.rs` classifier bypasses, and ACP `write_text_file` canonical-target check.
