# Gospel command execution

`run_shell_command` invokes a program directly without implicit shell parsing.
`run_git_command` and `run_github_cli_command` invoke Git and `gh`. All three
start in the active workspace. Empty invocations are blocked in either mode.

Trace registration in `src-tauri/src/harness_profile.rs`, then `CommandPolicy`
and `CommandApproval` in `shell_tools.rs`. `BrokerCommandApproval` in `lib.rs`
routes approval requests with run and workspace scope to `ApprovalBroker`
in `approval_broker.rs`. Check `spec/command_policy.spock` for modeled decisions.

## Approval boundaries

- In Ask, read-only commands run directly. Mutating and destructive commands
  require approval. Eligible workspace-scoped commands can be always allowed;
  workspace escapes need per-request approval.
- Ask rejects restricted commands without prompting. Examples include recursive
  root deletion, shell metacharacters or secret-like paths, shell interpreters or
  low-level disk tools through `run_shell_command`, `git push --force`, `git reset
  --hard`, `git clean`, `gh repo delete` and `gh auth token`.
- [Auto](../adr/0014-auto-mode-runs-all-commands.md) allows even restricted,
  destructive and workspace-escaping command and skill-script requests. Saved
  “Always deny” matches still prompt. Switching to Auto approves pending command
  requests across sessions except deny matches; switching to Ask denies pending
  restricted commands.
- Separate external-path requests always require per-request approval. MCP tools
  need explicit server/tool allow rules in either mode.
