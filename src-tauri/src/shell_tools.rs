use crate::text_utils::truncate_text_bytes;
use rig::tool::{Tool, ToolContext, ToolExecutionError};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::ffi::OsStr;
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;

const COMMAND_OUTPUT_CAP: usize = 32 * 1024;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);

pub const SHELL_TOOLS_SYSTEM_PROMPT: &str = r#"
## Shell, Git, and GitHub CLI Tools

You can run commands in the active workspace with `run_shell_command`, `run_git_command`, and `run_github_cli_command`. `run_shell_command` starts a program directly with its arguments; it does not parse shell syntax itself.

### Safety Rules

- Read-only commands run directly in either mode.
- In Ask mode, mutating and destructive commands require approval, and restricted commands are blocked. Restricted commands include shell interpreters, shell metacharacters, secret-like arguments, `gh auth token`, recursive root deletion, low-level disk tools, force pushes, hard resets, `git clean`, and `gh repo delete`.
- In Auto mode, every command runs without approval, including destructive and restricted commands and commands outside the workspace. Only commands matching a deny rule the user saved still require approval.
- External-path requests always require per-request approval; MCP tools need explicit server/tool allow rules.
- Empty command invocations are always blocked.
- Do not attempt to bypass these rules with encoded characters or indirect invocation.

### Guidance

- Prefer `run_git_command` for git operations instead of `run_shell_command`.
- Prefer `run_github_cli_command` for GitHub operations instead of `run_shell_command`.
- Always verify important claims with live workspace tools when possible.
- Never claim you cannot run a command the task needs unless you called the tool with that exact command and it failed; any such claim must include the reason the tool returned.
- In Ask mode, a command that requires approval is still available: calling the tool is what asks the user for that approval.
- When a command is blocked or denied, report the reason to the user and ask how to proceed.
"#;

#[derive(Debug, Error)]
pub enum ShellToolError {
    #[error("workspace unavailable: {0}")]
    WorkspaceUnavailable(String),
    #[error("command execution failed: {0}")]
    Execution(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandSafety {
    ReadOnly,
    Mutating,
    Destructive,
    /// Blocked in Ask mode, allowed in Auto mode.
    Restricted(String),
    Blocked(String),
}

impl CommandSafety {
    /// Wrapper classification (`env`, path-qualified `git`/`gh`) may promote
    /// a result to Mutating but must never downgrade a guardrail.
    fn is_guardrail(&self) -> bool {
        matches!(
            self,
            CommandSafety::Blocked(_) | CommandSafety::Restricted(_)
        )
    }
}

/// Per-workspace policy used to classify commands before execution.
///
/// Phase 1 ships with conservative hard-coded rules. Later phases can extend
/// this struct to load allowlists/denylists from `.gospel/shell-policy.json`.
#[derive(Debug, Clone, Default)]
pub struct CommandPolicy;

impl CommandPolicy {
    /// Shared safety checks for both top-level and `env`-wrapped shell commands.
    fn common_shell_safety(
        &self,
        executable: &str,
        program: &str,
        args: &[String],
        workspace_root: &Path,
    ) -> Option<CommandSafety> {
        let executable_lower = executable.to_ascii_lowercase();

        // Shell interpreters reintroduce the shell parsing that direct execution avoids.
        if is_shell_interpreter(&executable_lower) {
            return Some(CommandSafety::Restricted("shell_interpreter".to_string()));
        }

        if contains_shell_metacharacter(program) {
            return Some(CommandSafety::Restricted("shell_metacharacter".to_string()));
        }
        if let Some(safety) = restricted_argument_safety(args) {
            return Some(safety);
        }

        if executable_lower == "env" {
            return Some(self.classify_env_shell_wrapper(args, workspace_root));
        }

        if is_restricted_shell_pattern(&executable_lower, args) {
            return Some(CommandSafety::Restricted("dangerous_command".to_string()));
        }

        None
    }

    pub fn classify_shell(
        &self,
        program: &str,
        args: &[String],
        workspace_root: &Path,
    ) -> CommandSafety {
        let program = program.trim();
        if program.is_empty() {
            return CommandSafety::Blocked("empty_program".to_string());
        }

        let executable = executable_name(program);
        let executable_lower = executable.to_ascii_lowercase();
        let program_is_bare_name = executable == program;

        if let Some(safety) = self.common_shell_safety(executable, program, args, workspace_root) {
            return safety;
        }

        let promote_git_gh_safety = |safety: CommandSafety| {
            if program_is_bare_name || safety.is_guardrail() {
                safety
            } else {
                CommandSafety::Mutating
            }
        };

        if executable_lower == "git" {
            return promote_git_gh_safety(self.classify_git(args, workspace_root));
        }

        if executable_lower == "gh" {
            return promote_git_gh_safety(self.classify_gh(args, workspace_root));
        }

        if executable_lower == "find" {
            if let Some(safety) = classify_find_action(args) {
                return safety;
            }
        }

        // Workspace-escaping paths are never read-only.
        if has_shell_path_escape(&executable_lower, args, workspace_root).is_some() {
            return CommandSafety::Mutating;
        }

        // Small read-only allowlist runs directly.
        if program_is_bare_name
            && is_read_only_shell_program(&executable_lower, args, workspace_root)
        {
            return CommandSafety::ReadOnly;
        }

        CommandSafety::Mutating
    }

    fn classify_env_shell_wrapper(&self, args: &[String], workspace_root: &Path) -> CommandSafety {
        if let Some(split_args) = parse_env_split_args(args) {
            let Some((program, wrapped_args)) = split_args.split_first() else {
                return CommandSafety::Mutating;
            };
            return self.classify_wrapped_shell_command(program, wrapped_args, workspace_root);
        }

        let Some((program, wrapped_args)) = parse_env_wrapped_command(args) else {
            return CommandSafety::Mutating;
        };
        self.classify_wrapped_shell_command(program, wrapped_args, workspace_root)
    }

    fn classify_wrapped_shell_command(
        &self,
        program: &str,
        args: &[String],
        workspace_root: &Path,
    ) -> CommandSafety {
        let executable = executable_name(program);
        let executable_lower = executable.to_ascii_lowercase();

        if let Some(safety) = self.common_shell_safety(executable, program, args, workspace_root) {
            return safety;
        }

        let wrapped_safety = match executable_lower.as_str() {
            "git" => self.classify_git(args, workspace_root),
            "gh" => self.classify_gh(args, workspace_root),
            _ => CommandSafety::Mutating,
        };
        if wrapped_safety.is_guardrail() {
            wrapped_safety
        } else {
            CommandSafety::Mutating
        }
    }

    pub fn classify_git(&self, args: &[String], workspace_root: &Path) -> CommandSafety {
        if args.is_empty() {
            return CommandSafety::Blocked("empty_git_command".to_string());
        }

        if let Some(safety) = restricted_argument_safety(args) {
            return safety;
        }

        let command_args = git_subcommand_args(args);
        if command_args.len() != args.len() {
            // Global options may change Git's execution context or configuration.
            // Preserve the approval requirement even for read-only subcommands.
            return match self.classify_git(command_args, workspace_root) {
                CommandSafety::ReadOnly => CommandSafety::Mutating,
                safety => safety,
            };
        }
        let subcommand = args[0].to_ascii_lowercase();

        if subcommand == "reset" && args.iter().any(|a| a == "--hard") {
            return CommandSafety::Restricted("git_reset_hard".to_string());
        }
        if subcommand == "clean" {
            return CommandSafety::Restricted("git_clean".to_string());
        }
        if subcommand == "push" && git_push_has_force_flag(&args[1..]) {
            return CommandSafety::Restricted("git_push_force".to_string());
        }
        if subcommand == "checkout" && args.iter().any(|a| a == "-f" || a == "--force") {
            return CommandSafety::Destructive;
        }

        if has_path_escape(args, workspace_root).is_some() {
            return CommandSafety::Mutating;
        }

        if matches!(subcommand.as_str(), "diff" | "show" | "log")
            && git_subcommand_writes_output(&args[1..])
        {
            return CommandSafety::Mutating;
        }

        // Read-only subcommands. `status`, `log`, `diff`, and `show` are NOT
        // here: they honor repo/local config (`diff.external`, textconv
        // drivers, core.fsmonitor) that can execute attacker-chosen helper
        // programs from a copied workspace, so they stay Mutating and require
        // approval.
        if matches!(
            subcommand.as_str(),
            "blame" | "ls-files" | "ls-tree" | "rev-parse" | "describe"
        ) {
            return CommandSafety::ReadOnly;
        }

        if subcommand == "remote" {
            return if git_remote_is_read_only(args) {
                CommandSafety::ReadOnly
            } else {
                CommandSafety::Mutating
            };
        }

        if subcommand == "config" {
            return if git_config_is_read_only(&args[1..]) {
                CommandSafety::ReadOnly
            } else {
                CommandSafety::Mutating
            };
        }

        if subcommand == "stash" {
            return if matches!(
                args.get(1).map(|s| s.as_str()),
                Some("list" | "show" | "-h" | "--help")
            ) {
                CommandSafety::ReadOnly
            } else {
                CommandSafety::Mutating
            };
        }

        if subcommand == "tag" {
            return if args
                .iter()
                .any(|a| a == "-d" || a == "--delete" || a == "-f" || a == "--force")
            {
                CommandSafety::Destructive
            } else if args
                .iter()
                .skip(1)
                .any(|a| a == "-l" || a == "--list" || a.starts_with("-n"))
            {
                CommandSafety::ReadOnly
            } else if args.iter().skip(1).any(|a| !a.starts_with('-')) {
                // Creating a tag is mutating.
                CommandSafety::Mutating
            } else {
                CommandSafety::ReadOnly
            };
        }

        if subcommand == "branch" {
            return if args
                .iter()
                .any(|a| a == "-D" || a == "-d" || a == "--delete" || a == "-M" || a == "-m")
            {
                CommandSafety::Destructive
            } else if args.len() > 1 && !args[1].starts_with('-') {
                CommandSafety::Mutating
            } else {
                CommandSafety::ReadOnly
            };
        }

        // Mutating subcommands.
        if matches!(
            subcommand.as_str(),
            "add"
                | "commit"
                | "checkout"
                | "switch"
                | "restore"
                | "merge"
                | "rebase"
                | "pull"
                | "fetch"
                | "push"
                | "init"
                | "clone"
                | "cherry-pick"
        ) {
            return CommandSafety::Mutating;
        }

        // Destructive subcommands.
        if matches!(subcommand.as_str(), "reset" | "revert" | "rm") {
            return CommandSafety::Destructive;
        }

        CommandSafety::Mutating
    }

    pub fn classify_gh(&self, args: &[String], workspace_root: &Path) -> CommandSafety {
        if args.is_empty() {
            return CommandSafety::Blocked("empty_gh_command".to_string());
        }

        if let Some(safety) = restricted_argument_safety(args) {
            return safety;
        }

        let first = args[0].to_ascii_lowercase();
        let second = args.get(1).map(|s| s.to_ascii_lowercase());

        if first == "repo" && second.as_deref() == Some("delete") {
            return CommandSafety::Restricted("gh_repo_delete".to_string());
        }

        if has_path_escape(args, workspace_root).is_some() {
            return CommandSafety::Mutating;
        }

        // Read-only top-level commands.
        if matches!(first.as_str(), "status" | "version") {
            return CommandSafety::ReadOnly;
        }

        if first == "auth" {
            return match second.as_deref() {
                Some("status") => CommandSafety::ReadOnly,
                Some("token") => CommandSafety::Restricted("gh_auth_token".to_string()),
                _ => CommandSafety::Mutating,
            };
        }

        if first == "api" {
            return if gh_api_is_read_only(&args[1..]) {
                CommandSafety::ReadOnly
            } else {
                CommandSafety::Mutating
            };
        }

        // Read-only subcommands for pr/issue/run/release/repo.
        if matches!(
            first.as_str(),
            "pr" | "issue" | "run" | "release" | "repo" | "workflow"
        ) && matches!(
            second.as_deref(),
            Some("list")
                | Some("view")
                | Some("status")
                | Some("checks")
                | Some("diff")
                | Some("watch")
        ) {
            return CommandSafety::ReadOnly;
        }

        CommandSafety::Mutating
    }
}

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
            "--include"
            | "--paginate"
            | "--slurp"
            | "--silent"
            | "--verbose"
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
                            after.strip_prefix('=').unwrap_or(after).to_string()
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

fn http_method_is_mutating(method: &str) -> bool {
    matches!(
        method.to_ascii_uppercase().as_str(),
        "POST" | "PUT" | "PATCH" | "DELETE"
    )
}

fn http_method_is_read_only(method: &str) -> bool {
    matches!(method.to_ascii_uppercase().as_str(), "GET" | "HEAD")
}

pub(crate) fn executable_name(program: &str) -> &str {
    program
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(program)
}

fn is_shell_interpreter(program: &str) -> bool {
    matches!(
        program,
        "sh" | "bash"
            | "zsh"
            | "fish"
            | "csh"
            | "ksh"
            | "dash"
            | "cmd"
            | "command"
            | "powershell"
            | "pwsh"
    )
}

fn parse_env_wrapped_command(args: &[String]) -> Option<(&str, &[String])> {
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        if arg == "--" {
            i += 1;
            break;
        }
        if arg == "-u"
            || arg == "--unset"
            || arg == "-S"
            || arg == "--split-string"
            || arg == "-C"
            || arg == "--chdir"
        {
            i += 2;
            continue;
        }
        if arg.starts_with("--unset=") || arg.starts_with("--chdir=") {
            i += 1;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        if looks_like_env_assignment(arg) {
            i += 1;
            continue;
        }
        break;
    }

    args.get(i)
        .map(|program| (program.as_str(), &args[i + 1..]))
}

fn parse_env_split_args(args: &[String]) -> Option<Vec<String>> {
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        if arg == "--" {
            return None;
        }
        if arg == "-u" || arg == "--unset" || arg == "-C" || arg == "--chdir" {
            i += 2;
            continue;
        }
        if arg == "-S" || arg == "--split-string" {
            return args
                .get(i + 1)
                .map(|split| split.split_whitespace().map(str::to_string).collect());
        }
        if let Some(split) = arg.strip_prefix("--split-string=") {
            return Some(split.split_whitespace().map(str::to_string).collect());
        }
        if arg.starts_with("--unset=") || arg.starts_with("--chdir=") {
            i += 1;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        if looks_like_env_assignment(arg) {
            i += 1;
            continue;
        }
        return None;
    }
    None
}

fn looks_like_env_assignment(arg: &str) -> bool {
    let Some((name, _value)) = arg.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
        && !name.as_bytes()[0].is_ascii_digit()
}

fn contains_shell_metacharacter(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            ';' | '|' | '&' | '$' | '`' | '<' | '>' | '\n' | '\r' | '\0'
        )
    })
}

fn is_path_like(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    // Reject whitespace-containing values
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    // Reject other clearly non-path-like free-form values (e.g. containing quotes or JSON-like braces/brackets)
    if s.chars()
        .any(|c| matches!(c, '"' | '\'' | '{' | '}' | '[' | ']'))
    {
        return false;
    }
    true
}

fn is_path_like_extended(value: &str) -> bool {
    if is_path_like(value) {
        return true;
    }

    if value.is_empty() {
        return false;
    }
    if value.starts_with(['"', '\'']) {
        return false;
    }
    if value
        .chars()
        .any(|c| c.is_control() || matches!(c, ';' | '|' | '&' | '$' | '`' | '<' | '>'))
    {
        return false;
    }
    if value
        .chars()
        .any(|c| matches!(c, '"' | '\'' | '{' | '}' | '[' | ']'))
    {
        return false;
    }
    if !value.chars().any(char::is_whitespace) {
        return false;
    }

    let has_separator = value.contains('/') || (cfg!(windows) && value.contains('\\'));
    let starts_with_drive = value.len() >= 2
        && value.as_bytes()[0].is_ascii_alphabetic()
        && value.as_bytes()[1] == b':';
    let starts_with_tilde = value.starts_with('~');
    let starts_with_dot_slash = value.starts_with("./") || value.starts_with("../");

    has_separator || starts_with_drive || starts_with_tilde || starts_with_dot_slash
}

fn restricted_argument_safety(args: &[String]) -> Option<CommandSafety> {
    for arg in args {
        if contains_shell_metacharacter(arg) {
            return Some(CommandSafety::Restricted("shell_metacharacter".to_string()));
        }
        if let Some(value) = argument_path_value(arg) {
            if crate::workspace_tools::is_secret_like(Path::new(value)) {
                return Some(CommandSafety::Restricted(
                    "secret_like_argument".to_string(),
                ));
            }
        }
    }
    None
}

fn argument_path_value(arg: &str) -> Option<&str> {
    let value = if let Some(option) = arg.strip_prefix("--") {
        option.split_once('=').map(|(_, value)| value)
    } else if arg.starts_with('-') {
        arg.split_once('=')
            .map(|(_, value)| value)
            .or_else(|| arg.get(2..))
    } else {
        Some(arg)
    };

    value.filter(|v| is_path_like_extended(v))
}

#[derive(Debug, Clone, Copy, Default)]
struct RmFlags {
    recursive: bool,
    force: bool,
}

/// Parse the flag arguments recognized by `rm` (`--recursive`, `--force`, and
/// the `-r`/`-f` short-flag clusters, as well as GNU long-option abbreviations like
/// `--rec` or `--for`). Unknown long/short flags are ignored — this parser only
/// tracks the flags that matter for the destructive contract.
/// Arguments following a literal `--` are end-of-options markers/operands and
/// are left for the caller to handle.
fn parse_rm_flags(args: &[String]) -> RmFlags {
    let mut flags = RmFlags::default();
    for arg in args {
        if arg == "--" {
            break;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let opt = long.split('=').next().unwrap_or("");
            if !opt.is_empty() && opt.starts_with('r') && "recursive".starts_with(opt) {
                flags.recursive = true;
            } else if !opt.is_empty() && opt.starts_with('f') && "force".starts_with(opt) {
                flags.force = true;
            }
            continue;
        }
        if let Some(rest) = arg.strip_prefix('-') {
            for c in rest.chars() {
                match c {
                    'r' | 'R' => flags.recursive = true,
                    'f' => flags.force = true,
                    _ => {}
                }
            }
        }
    }
    flags
}

fn is_restricted_shell_pattern(program: &str, args: &[String]) -> bool {
    // rm -rf / or rm -rf /*, and the equivalent long-form invocations
    // (`rm --recursive /`, with or without `--force`).
    if program == "rm" {
        let mut operands: Vec<&str> = Vec::new();
        let mut past_dashdash = false;
        for arg in args {
            if past_dashdash {
                operands.push(arg);
                continue;
            }
            if arg == "--" {
                past_dashdash = true;
                continue;
            }
            if arg.starts_with('-') {
                continue;
            }
            operands.push(arg);
        }
        let flags = parse_rm_flags(args);
        let root_target = operands.iter().any(|s| *s == "/" || *s == "/*");
        // `--force` is not required: `rm --recursive /` alone performs the same
        // irreversible action.
        if flags.recursive && root_target {
            return true;
        }
    }

    if matches!(program, "dd" | "mkfs" | "fdisk" | "parted") {
        return true;
    }

    false
}

fn classify_find_action(args: &[String]) -> Option<CommandSafety> {
    if args.iter().any(|a| a == "-delete") {
        return Some(CommandSafety::Destructive);
    }
    if args.iter().any(|a| {
        matches!(
            a.as_str(),
            "-exec" | "-execdir" | "-ok" | "-okdir" | "-fprint" | "-fprint0" | "-fprintf" | "-fls"
        )
    }) {
        return Some(CommandSafety::Mutating);
    }
    None
}

fn is_read_only_shell_program(program: &str, args: &[String], workspace_root: &Path) -> bool {
    if !matches!(
        program,
        "ls" | "cat"
            | "head"
            | "tail"
            | "find"
            | "grep"
            | "rg"
            | "pwd"
            | "echo"
            | "test"
            | "stat"
            | "file"
            | "which"
            | "wc"
            | "sort"
            | "uniq"
    ) {
        return false;
    }

    if program == "rg" && rg_uses_preprocessor(args) {
        return false;
    }

    if program == "sort" && sort_has_output_destination(args) {
        return false;
    }

    if program == "uniq" && uniq_has_output_destination(args) {
        return false;
    }

    // grep/rg can read secret files without naming them when they scan
    // directories (`grep -r`, and rg's default recursion). Only explicit
    // non-secret file operands stay read-only; directory scans require
    // approval. Unknown argument shapes fail closed.
    if matches!(program, "grep" | "rg")
        && !grep_rg_operands_are_files_only(program, args, workspace_root)
    {
        return false;
    }

    true
}

fn grep_rg_operands_are_files_only(program: &str, args: &[String], workspace_root: &Path) -> bool {
    let mut operands: Vec<&String> = Vec::new();
    let mut seen_pattern = false;
    for arg in args {
        if arg == "--" {
            continue;
        }
        if arg.starts_with('-') && arg.len() > 1 {
            if program == "grep" && !arg.starts_with("--") {
                // Any short-option cluster containing r/R may be grep's
                // recursive flag (also matches `-r` exactly). Attached
                // values like `-epattern` false-positive here, which is the
                // safe direction.
                let cluster = &arg[1..];
                if cluster.contains('r') || cluster.contains('R') {
                    return false;
                }
            }
            if program == "grep" && matches!(arg.as_str(), "--recursive" | "--directories") {
                return false;
            }
            continue;
        }
        if !seen_pattern {
            seen_pattern = true;
            continue;
        }
        operands.push(arg);
    }
    if operands.is_empty() {
        // rg with no path scans the working tree recursively; grep with no
        // file reads stdin or a directory operand is missing entirely.
        return false;
    }
    operands.iter().all(|operand| {
        let path = workspace_root.join(operand);
        if !path.is_file() {
            return false;
        }
        // A symlinked operand can point at a secret even when its own name is
        // clean, so check the resolved target's name too.
        let resolved = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        !crate::workspace_tools::is_secret_like(Path::new(operand))
            && !crate::workspace_tools::is_secret_like(&resolved)
    })
}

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

fn git_subcommand_writes_output(args: &[String]) -> bool {
    args.iter()
        .any(|arg| arg == "--output" || arg.starts_with("--output="))
}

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
    const VALUE_EQ_PREFIXES: &[&str] = &["--file=", "--type=", "--default=", "--value=", "--url="];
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
        if matches!(
            arg,
            "--get" | "--get-all" | "--get-regexp" | "--list" | "-l"
        ) {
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
        } else if VALUE_EQ_PREFIXES
            .iter()
            .any(|prefix| arg.starts_with(prefix))
            || BOOL_OPTS.contains(&arg)
            || (arg.starts_with("-f") && !arg.starts_with("--") && arg.len() > 2)
        {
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

fn rg_uses_preprocessor(args: &[String]) -> bool {
    args.iter().any(|arg| {
        arg == "--pre"
            || arg == "--pre-glob"
            || arg.starts_with("--pre=")
            || arg.starts_with("--pre-glob=")
    })
}

fn sort_has_output_destination(args: &[String]) -> bool {
    args.iter().any(|arg| {
        arg == "-o"
            || arg == "--output"
            || (arg.starts_with("-o") && arg.len() > 2)
            || arg.starts_with("--output=")
    })
}

fn uniq_has_output_destination(args: &[String]) -> bool {
    let mut positional_count = 0;
    let mut options_ended = false;
    let mut index = 0;

    while index < args.len() {
        let arg = &args[index];
        if !options_ended && arg == "--" {
            options_ended = true;
        } else if !options_ended && uniq_option_takes_value(arg) {
            index += 1;
        } else if !options_ended && arg.starts_with('-') && arg != "-" {
            // Flag or option with an attached value.
        } else {
            positional_count += 1;
            if positional_count > 1 {
                return true;
            }
        }
        index += 1;
    }

    false
}

fn uniq_option_takes_value(arg: &str) -> bool {
    matches!(
        arg,
        "-f" | "--skip-fields" | "-s" | "--skip-chars" | "-w" | "--check-chars"
    )
}

fn has_path_escape(args: &[String], workspace_root: &Path) -> Option<String> {
    has_path_escape_for_values(
        args.iter()
            .filter_map(|arg| argument_path_value(arg).filter(|value| !value.is_empty())),
        workspace_root,
    )
}

fn gh_command_workspace_scoped(args: &[String], workspace_root: &Path) -> bool {
    has_path_escape(args, workspace_root).is_none()
        && gh_api_file_input_escape(args, workspace_root).is_none()
}

pub(crate) fn has_shell_path_escape(
    program: &str,
    args: &[String],
    workspace_root: &Path,
) -> Option<String> {
    has_path_escape_for_values(
        args.iter().enumerate().filter_map(|(index, _)| {
            shell_path_argument_value(program, args, index).filter(|value| !value.is_empty())
        }),
        workspace_root,
    )
}

fn has_path_escape_for_values<'a>(
    values: impl IntoIterator<Item = &'a str>,
    workspace_root: &Path,
) -> Option<String> {
    let workspace_canonical = match std::fs::canonicalize(workspace_root) {
        Ok(c) => c,
        Err(e) => return Some(format!("failed to canonicalize workspace root: {}", e)),
    };

    for path_string in values {
        let path = PathBuf::from(path_string);
        if !path.is_absolute() && path_string.contains("..") {
            return Some(format!(
                "relative path may escape workspace: {}",
                path_string
            ));
        }
        let candidate = if path.is_absolute() {
            path
        } else {
            workspace_canonical.join(&path)
        };
        if candidate_escapes_workspace(&candidate, &workspace_canonical) {
            return Some(format!("path escapes workspace: {}", path_string));
        }
    }
    None
}

/// Strip Git's global options consistently for risk classification and policy matching.
pub(crate) fn git_subcommand_args<T: AsRef<str>>(args: &[T]) -> &[T] {
    let mut subcommand = 0;
    while subcommand < args.len() {
        match args[subcommand].as_ref() {
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--config-env"
            | "--super-prefix" => subcommand += 2,
            option if option.starts_with('-') => subcommand += 1,
            _ => break,
        }
    }
    &args[subcommand.min(args.len())..]
}

fn shell_path_argument_value<'a>(
    program: &str,
    args: &'a [String],
    index: usize,
) -> Option<&'a str> {
    let arg = args[index].as_str();
    if !arg.chars().any(char::is_whitespace) {
        return argument_path_value(arg);
    }

    if let Some(value) = shell_path_option_value(program, args, index) {
        return Some(value);
    }
    if is_shell_file_operand(program, args, index) {
        return Some(arg);
    }

    None
}

fn shell_path_option_value<'a>(program: &str, args: &'a [String], index: usize) -> Option<&'a str> {
    let arg = args[index].as_str();
    let previous = index.checked_sub(1).and_then(|previous| args.get(previous));

    match program {
        "file" => arg
            .strip_prefix("--files-from=")
            .or_else(|| arg.strip_prefix("--magic-file="))
            .or_else(|| {
                matches!(
                    previous.map(String::as_str),
                    Some("-f" | "--files-from" | "-m" | "--magic-file")
                )
                .then_some(arg)
            }),
        "grep" => arg.strip_prefix("--file=").or_else(|| {
            matches!(previous.map(String::as_str), Some("-f" | "--file")).then_some(arg)
        }),
        "rg" => arg
            .strip_prefix("--pre=")
            .or_else(|| matches!(previous.map(String::as_str), Some("--pre")).then_some(arg)),
        _ => None,
    }
}

fn is_shell_file_operand(program: &str, args: &[String], index: usize) -> bool {
    if !matches!(
        program,
        "cat"
            | "head"
            | "tail"
            | "ls"
            | "find"
            | "grep"
            | "rg"
            | "stat"
            | "file"
            | "wc"
            | "mkdir"
            | "touch"
    ) {
        return false;
    }

    let mut options_ended = false;
    let mut positional_count = 0;
    for (current_index, arg) in args.iter().enumerate() {
        if !options_ended && arg == "--" {
            options_ended = true;
            continue;
        }
        if !options_ended && arg.starts_with('-') && arg != "-" {
            continue;
        }

        let is_file_operand = match program {
            // The first positional grep/rg argument is the pattern; every
            // following positional argument is a candidate file path.
            "grep" | "rg" => positional_count > 0,
            _ => true,
        };
        if current_index == index {
            return is_file_operand;
        }
        positional_count += 1;
    }

    false
}

fn candidate_escapes_workspace(candidate: &Path, workspace_canonical: &Path) -> bool {
    if let Ok(canonical) = std::fs::canonicalize(candidate) {
        return !canonical.starts_with(workspace_canonical);
    }

    if candidate.is_absolute()
        && !normalize_path_lexically(candidate).starts_with(workspace_canonical)
    {
        return true;
    }

    let mut existing_ancestor = candidate;
    while !path_exists_or_is_symlink(existing_ancestor) {
        let Some(parent) = existing_ancestor.parent() else {
            return false;
        };
        if parent == existing_ancestor {
            return false;
        }
        existing_ancestor = parent;
    }

    match std::fs::canonicalize(existing_ancestor) {
        Ok(canonical) => !canonical.starts_with(workspace_canonical),
        Err(_) => std::fs::symlink_metadata(existing_ancestor)
            .is_ok_and(|metadata| metadata.file_type().is_symlink()),
    }
}

fn path_exists_or_is_symlink(path: &Path) -> bool {
    path.exists() || std::fs::symlink_metadata(path).is_ok()
}

fn normalize_path_lexically(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(OsStr::new(".."));
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandRisk {
    Mutating,
    Destructive,
    Restricted,
}

#[derive(Debug, Clone)]
pub struct CommandApprovalRequest {
    pub tool_name: &'static str,
    pub command_label: String,
    pub reason: String,
    pub risk: CommandRisk,
    pub workspace_scoped: bool,
}

pub(crate) type CommandApprovalFuture<'a> = Pin<Box<dyn Future<Output = bool> + Send + 'a>>;

pub trait CommandApproval: Send + Sync {
    fn request_approval<'a>(&'a self, request: CommandApprovalRequest)
        -> CommandApprovalFuture<'a>;

    /// Whether restricted commands may be sent for approval at all. Only Auto
    /// mode grants this; otherwise they are blocked without a prompt.
    fn permits_restricted(&self) -> bool {
        false
    }
}

#[derive(Debug, Serialize)]
pub struct CommandOutput {
    pub success: bool,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
    pub needs_approval: Option<bool>,
    pub reason: Option<String>,
    pub message: String,
}

pub struct CommandExecutor {
    workspace_root: PathBuf,
    policy: CommandPolicy,
    approval: Option<Arc<dyn CommandApproval>>,
}

impl CommandExecutor {
    pub fn new(workspace_root: PathBuf, approval: Option<Arc<dyn CommandApproval>>) -> Self {
        Self {
            workspace_root,
            policy: CommandPolicy,
            approval,
        }
    }

    pub async fn run_shell(
        &self,
        program: String,
        args: Vec<String>,
        timeout_seconds: Option<u64>,
    ) -> Result<CommandOutput, ShellToolError> {
        let classify_program = program.clone();
        let classify_args = args.clone();
        let (safety, workspace_scoped) = self
            .classify_blocking(move |policy, workspace_root| {
                let is_bare_gh = classify_program.eq_ignore_ascii_case("gh");
                let workspace_scoped = executable_name(&classify_program)
                    == classify_program.as_str()
                    && has_shell_path_escape(&classify_program, &classify_args, &workspace_root)
                        .is_none()
                    && (!is_bare_gh
                        || gh_command_workspace_scoped(&classify_args, &workspace_root));
                let safety =
                    policy.classify_shell(&classify_program, &classify_args, &workspace_root);
                (safety, workspace_scoped)
            })
            .await?;
        let timeout = timeout_seconds
            .map(Duration::from_secs)
            .unwrap_or(COMMAND_TIMEOUT);
        self.run_with_approval(
            RunShellCommandTool::NAME,
            &program,
            &args,
            safety,
            workspace_scoped,
            timeout,
        )
        .await
    }

    pub async fn run_git(
        &self,
        args: Vec<String>,
        timeout_seconds: Option<u64>,
    ) -> Result<CommandOutput, ShellToolError> {
        let classify_args = args.clone();
        let (safety, workspace_scoped) = self
            .classify_blocking(move |policy, workspace_root| {
                let workspace_scoped = has_path_escape(&classify_args, &workspace_root).is_none();
                let safety = policy.classify_git(&classify_args, &workspace_root);
                (safety, workspace_scoped)
            })
            .await?;
        let timeout = timeout_seconds
            .map(Duration::from_secs)
            .unwrap_or(COMMAND_TIMEOUT);
        self.run_with_approval(
            RunGitCommandTool::NAME,
            "git",
            &args,
            safety,
            workspace_scoped,
            timeout,
        )
        .await
    }

    pub async fn run_gh(
        &self,
        args: Vec<String>,
        timeout_seconds: Option<u64>,
    ) -> Result<CommandOutput, ShellToolError> {
        let classify_args = args.clone();
        let (safety, workspace_scoped) = self
            .classify_blocking(move |policy, workspace_root| {
                let workspace_scoped = gh_command_workspace_scoped(&classify_args, &workspace_root);
                let safety = policy.classify_gh(&classify_args, &workspace_root);
                (safety, workspace_scoped)
            })
            .await?;
        let timeout = timeout_seconds
            .map(Duration::from_secs)
            .unwrap_or(COMMAND_TIMEOUT);
        self.run_with_approval(
            RunGithubCliCommandTool::NAME,
            "gh",
            &args,
            safety,
            workspace_scoped,
            timeout,
        )
        .await
    }

    async fn classify_blocking<F>(
        &self,
        classify: F,
    ) -> Result<(CommandSafety, bool), ShellToolError>
    where
        F: FnOnce(CommandPolicy, PathBuf) -> (CommandSafety, bool) + Send + 'static,
    {
        let policy = self.policy.clone();
        let workspace_root = self.workspace_root.clone();
        tokio::task::spawn_blocking(move || classify(policy, workspace_root))
            .await
            .map_err(|e| ShellToolError::Execution(format!("classification failed: {}", e)))
    }

    async fn run_with_approval(
        &self,
        tool_name: &'static str,
        program: &str,
        args: &[String],
        safety: CommandSafety,
        workspace_scoped: bool,
        timeout: Duration,
    ) -> Result<CommandOutput, ShellToolError> {
        match safety {
            CommandSafety::ReadOnly => self.execute(program, args, timeout).await,
            CommandSafety::Blocked(reason) => Ok(blocked_output(reason)),
            CommandSafety::Restricted(reason) if !self.permits_restricted() => {
                Ok(blocked_output(reason))
            }
            CommandSafety::Mutating | CommandSafety::Destructive | CommandSafety::Restricted(_) => {
                let label = command_label(program, args);
                let approved = self
                    .request_approval(tool_name, &label, &safety, workspace_scoped)
                    .await;
                if !approved {
                    Ok(CommandOutput {
                        success: false,
                        exit_code: -1,
                        stdout: String::new(),
                        stderr: String::new(),
                        truncated: false,
                        needs_approval: Some(true),
                        reason: Some("approval_denied".to_string()),
                        message: format!(
                            "Approval denied for `{}`. The user did not authorize this command.",
                            label
                        ),
                    })
                } else {
                    self.execute(program, args, timeout).await
                }
            }
        }
    }

    async fn execute(
        &self,
        program: &str,
        args: &[String],
        timeout: Duration,
    ) -> Result<CommandOutput, ShellToolError> {
        if !self.workspace_root.exists() {
            return Err(ShellToolError::WorkspaceUnavailable(format!(
                "workspace does not exist: {}",
                self.workspace_root.display()
            )));
        }

        crate::shell_environment::ready().await;
        let mut command = crate::shell_environment::tokio_command(program);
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

        let output = match crate::subprocess_output::run_with_bounded_output(
            &label,
            command,
            timeout,
            COMMAND_OUTPUT_CAP,
            COMMAND_OUTPUT_CAP,
        )
        .await
        {
            Ok(output) => output,
            Err(crate::subprocess_output::SubprocessError::Spawn { source, .. }) => {
                return Err(ShellToolError::Execution(format!(
                    "failed to spawn `{}`: {}",
                    label, source
                )));
            }
            Err(crate::subprocess_output::SubprocessError::Wait { source, .. }) => {
                return Err(ShellToolError::Execution(format!(
                    "failed to run `{}`: {}",
                    label, source
                )));
            }
        };

        if output.timed_out {
            return Ok(CommandOutput {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: format!("Command `{}` timed out after {:?}", label, timeout),
                truncated: false,
                needs_approval: None,
                reason: Some("timeout".to_string()),
                message: format!("Command `{}` timed out after {:?}", label, timeout),
            });
        }

        let stdout_cap = if output.stdout_truncated {
            COMMAND_OUTPUT_CAP.saturating_sub(1)
        } else {
            COMMAND_OUTPUT_CAP
        };
        let stderr_cap = if output.stderr_truncated {
            COMMAND_OUTPUT_CAP.saturating_sub(1)
        } else {
            COMMAND_OUTPUT_CAP
        };
        let (stdout, stdout_truncated) = truncate_bytes_to_string(&output.stdout, stdout_cap);
        let (stderr, stderr_truncated) = truncate_bytes_to_string(&output.stderr, stderr_cap);
        let truncated = stdout_truncated
            || stderr_truncated
            || output.stdout_truncated
            || output.stderr_truncated;
        let exit_code = output.status.code().unwrap_or(-1);
        let success = output.status.success();

        let message = if success {
            format!("Command `{}` completed with exit code {}", label, exit_code)
        } else {
            let detail = if stderr.is_empty() {
                stdout.trim().to_string()
            } else {
                stderr.trim().to_string()
            };
            if detail.is_empty() {
                format!("Command `{}` failed with exit code {}", label, exit_code)
            } else {
                format!(
                    "Command `{}` failed with exit code {}: {}",
                    label, exit_code, detail
                )
            }
        };

        Ok(CommandOutput {
            success,
            exit_code,
            stdout,
            stderr,
            truncated,
            needs_approval: None,
            reason: if success {
                None
            } else {
                Some("non_zero_exit".to_string())
            },
            message,
        })
    }

    fn permits_restricted(&self) -> bool {
        self.approval
            .as_ref()
            .is_some_and(|approval| approval.permits_restricted())
    }

    async fn request_approval(
        &self,
        tool_name: &'static str,
        command_label: &str,
        safety: &CommandSafety,
        workspace_scoped: bool,
    ) -> bool {
        let Some(approval) = &self.approval else {
            return false;
        };

        let (reason, risk) = match safety {
            CommandSafety::Destructive => (
                "This command may destroy or overwrite data.".to_string(),
                CommandRisk::Destructive,
            ),
            CommandSafety::Restricted(reason) => (
                format!("This command matched a safety restriction ({reason})."),
                CommandRisk::Restricted,
            ),
            CommandSafety::Mutating => (
                "This command may modify the workspace.".to_string(),
                CommandRisk::Mutating,
            ),
            _ => return false,
        };

        approval
            .request_approval(CommandApprovalRequest {
                tool_name,
                command_label: command_label.to_string(),
                reason,
                risk,
                workspace_scoped,
            })
            .await
    }
}

fn blocked_output(reason: String) -> CommandOutput {
    CommandOutput {
        success: false,
        exit_code: -1,
        stdout: String::new(),
        stderr: String::new(),
        truncated: false,
        needs_approval: Some(false),
        message: format!("Blocked: {}", reason),
        reason: Some(reason),
    }
}

fn command_label(program: &str, args: &[String]) -> String {
    if args.is_empty() {
        program.to_string()
    } else {
        format!("{} {}", program, args.join(" "))
    }
}

fn truncate_bytes_to_string(bytes: &[u8], max: usize) -> (String, bool) {
    let (text, truncated) = truncate_text_bytes(&String::from_utf8_lossy(bytes), max);
    (text, truncated)
}

#[derive(Debug, Deserialize)]
pub struct RunShellCommandArgs {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct RunShellCommandTool {
    workspace_root: PathBuf,
    #[serde(skip)]
    approval: Option<Arc<dyn CommandApproval>>,
}

impl RunShellCommandTool {
    pub fn new(workspace_root: PathBuf, approval: Option<Arc<dyn CommandApproval>>) -> Self {
        Self {
            workspace_root,
            approval,
        }
    }
}

impl std::fmt::Debug for RunShellCommandTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunShellCommandTool")
            .field("workspace_root", &self.workspace_root)
            .field("approval", &self.approval.as_ref().map(|_| "<configured>"))
            .finish()
    }
}

impl Tool for RunShellCommandTool {
    const NAME: &'static str = "run_shell_command";

    type Error = ShellToolError;
    type Args = RunShellCommandArgs;
    type Output = CommandOutput;

    fn description(&self) -> String {
        "Run a program directly with arguments in the active workspace. Read-only commands run directly. In Ask mode, mutating and destructive commands require approval and restricted commands (shell interpreters, shell metacharacters, dangerous programs) are blocked. Auto mode runs all commands without approval.".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "program": {
                    "type": "string",
                    "description": "Program name or path to execute directly (not a shell interpreter)."
                },
                "args": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Command arguments."
                },
                "timeout_seconds": {
                    "type": "integer",
                    "description": "Optional timeout in seconds (default 120)."
                }
            },
            "required": ["program"]
        })
    }

    fn map_error(&self, error: Self::Error) -> ToolExecutionError {
        ToolExecutionError::other(error.to_string())
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        let executor = CommandExecutor::new(self.workspace_root.clone(), self.approval.clone());
        executor
            .run_shell(args.program, args.args, args.timeout_seconds)
            .await
    }
}

#[derive(Debug, Deserialize)]
pub struct RunGitCommandArgs {
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct RunGitCommandTool {
    workspace_root: PathBuf,
    #[serde(skip)]
    approval: Option<Arc<dyn CommandApproval>>,
}

impl RunGitCommandTool {
    pub fn new(workspace_root: PathBuf, approval: Option<Arc<dyn CommandApproval>>) -> Self {
        Self {
            workspace_root,
            approval,
        }
    }
}

impl std::fmt::Debug for RunGitCommandTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunGitCommandTool")
            .field("workspace_root", &self.workspace_root)
            .field("approval", &self.approval.as_ref().map(|_| "<configured>"))
            .finish()
    }
}

impl Tool for RunGitCommandTool {
    const NAME: &'static str = "run_git_command";

    type Error = ShellToolError;
    type Args = RunGitCommandArgs;
    type Output = CommandOutput;

    fn description(&self) -> String {
        "Run a git command in the active workspace. Read-only commands run directly. In Ask mode, mutating commands require approval and restricted commands (push --force, reset --hard, clean) are blocked. Auto mode runs all commands without approval.".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "args": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Git command arguments (without the leading 'git')."
                },
                "timeout_seconds": {
                    "type": "integer",
                    "description": "Optional timeout in seconds (default 120)."
                }
            },
            "required": ["args"]
        })
    }

    fn map_error(&self, error: Self::Error) -> ToolExecutionError {
        ToolExecutionError::other(error.to_string())
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        let executor = CommandExecutor::new(self.workspace_root.clone(), self.approval.clone());
        executor.run_git(args.args, args.timeout_seconds).await
    }
}

#[derive(Debug, Deserialize)]
pub struct RunGithubCliCommandArgs {
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct RunGithubCliCommandTool {
    workspace_root: PathBuf,
    #[serde(skip)]
    approval: Option<Arc<dyn CommandApproval>>,
}

impl RunGithubCliCommandTool {
    pub fn new(workspace_root: PathBuf, approval: Option<Arc<dyn CommandApproval>>) -> Self {
        Self {
            workspace_root,
            approval,
        }
    }
}

impl std::fmt::Debug for RunGithubCliCommandTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunGithubCliCommandTool")
            .field("workspace_root", &self.workspace_root)
            .field("approval", &self.approval.as_ref().map(|_| "<configured>"))
            .finish()
    }
}

impl Tool for RunGithubCliCommandTool {
    const NAME: &'static str = "run_github_cli_command";

    type Error = ShellToolError;
    type Args = RunGithubCliCommandArgs;
    type Output = CommandOutput;

    fn description(&self) -> String {
        "Run a GitHub CLI (gh) command in the active workspace. Read-only commands run directly. In Ask mode, mutating commands require approval and restricted commands (repo delete, auth token) are blocked. Auto mode runs all commands without approval.".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "args": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "gh command arguments (without the leading 'gh')."
                },
                "timeout_seconds": {
                    "type": "integer",
                    "description": "Optional timeout in seconds (default 120)."
                }
            },
            "required": ["args"]
        })
    }

    fn map_error(&self, error: Self::Error) -> ToolExecutionError {
        ToolExecutionError::other(error.to_string())
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        let executor = CommandExecutor::new(self.workspace_root.clone(), self.approval.clone());
        executor.run_gh(args.args, args.timeout_seconds).await
    }
}

pub fn create_run_shell_command_tool(
    workspace_root: PathBuf,
    approval: Option<Arc<dyn CommandApproval>>,
) -> RunShellCommandTool {
    RunShellCommandTool::new(workspace_root, approval)
}

pub fn create_run_git_command_tool(
    workspace_root: PathBuf,
    approval: Option<Arc<dyn CommandApproval>>,
) -> RunGitCommandTool {
    RunGitCommandTool::new(workspace_root, approval)
}

pub fn create_run_github_cli_command_tool(
    workspace_root: PathBuf,
    approval: Option<Arc<dyn CommandApproval>>,
) -> RunGithubCliCommandTool {
    RunGithubCliCommandTool::new(workspace_root, approval)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn workspace() -> PathBuf {
        std::env::current_dir().expect("current dir")
    }

    #[test]
    fn classify_shell_restricts_shell_interpreters() {
        let policy = CommandPolicy;
        for program in ["sh", "bash", "zsh", "fish", "powershell", "pwsh"] {
            let safety = policy.classify_shell(program, &[], &workspace());
            assert!(
                matches!(safety, CommandSafety::Restricted(_)),
                "{} should be restricted",
                program
            );
        }
        for program in ["/bin/bash", "/usr/bin/zsh"] {
            assert!(
                matches!(
                    policy.classify_shell(program, &[], &workspace()),
                    CommandSafety::Restricted(_)
                ),
                "{} should be restricted",
                program
            );
        }
        assert!(matches!(
            policy.classify_shell("env", &["bash".to_string()], &workspace()),
            CommandSafety::Restricted(_)
        ));
        assert!(matches!(
            policy.classify_shell(
                "env",
                &["PATH=/bin".to_string(), "/usr/bin/zsh".to_string()],
                &workspace()
            ),
            CommandSafety::Restricted(_)
        ));
        assert!(matches!(
            policy.classify_shell(
                "env",
                &["-S".to_string(), "bash -c echo hi".to_string()],
                &workspace()
            ),
            CommandSafety::Restricted(_)
        ));
        assert!(matches!(
            policy.classify_shell(
                "env",
                &["env".to_string(), "bash".to_string()],
                &workspace()
            ),
            CommandSafety::Restricted(_)
        ));
    }

    #[test]
    fn classify_shell_restricts_metacharacters() {
        let policy = CommandPolicy;
        let safety = policy.classify_shell("ls", &["-la;".to_string()], &workspace());
        assert!(matches!(safety, CommandSafety::Restricted(_)));
    }

    #[test]
    fn classifiers_restrict_secret_like_argument_paths() {
        let policy = CommandPolicy;
        let restricted = CommandSafety::Restricted("secret_like_argument".to_string());

        assert_eq!(
            policy.classify_shell("cat", &[".env".to_string()], &workspace()),
            restricted
        );
        assert_eq!(
            policy.classify_shell("cat", &["--input=.env".to_string()], &workspace()),
            restricted
        );
        assert_eq!(
            policy.classify_git(
                &["status".to_string(), "--config=.npmrc".to_string()],
                &workspace()
            ),
            restricted
        );
        assert_eq!(
            policy.classify_gh(
                &["status".to_string(), "--input=.env".to_string()],
                &workspace()
            ),
            restricted
        );

        // Allow free-form/whitespace-containing args that might contain secret keywords
        assert_ne!(
            policy.classify_git(
                &[
                    "commit".to_string(),
                    "-m".to_string(),
                    "fixed credentials bug".to_string()
                ],
                &workspace()
            ),
            restricted
        );
        assert_ne!(
            policy.classify_shell(
                "echo",
                &["this is my secret message".to_string()],
                &workspace()
            ),
            restricted
        );
    }

    #[test]
    fn classify_shell_restricts_rm_rf_root() {
        let policy = CommandPolicy;
        let safety =
            policy.classify_shell("rm", &["-rf".to_string(), "/".to_string()], &workspace());
        assert!(matches!(safety, CommandSafety::Restricted(_)));

        let safety =
            policy.classify_shell("rm", &["-rf".to_string(), "/*".to_string()], &workspace());
        assert!(matches!(safety, CommandSafety::Restricted(_)));

        let safety = policy.classify_shell(
            "/bin/rm",
            &["-rf".to_string(), "/".to_string()],
            &workspace(),
        );
        assert!(matches!(safety, CommandSafety::Restricted(_)));
    }

    #[test]
    fn rm_rf_root_restricted() {
        assert!(is_restricted_shell_pattern(
            "rm",
            &["-rf".to_string(), "/".to_string()]
        ));
    }

    #[test]
    fn rm_fr_root_restricted() {
        assert!(is_restricted_shell_pattern(
            "rm",
            &["-fr".to_string(), "/".to_string()]
        ));
    }

    #[test]
    fn rm_long_recursive_force_root_restricted() {
        assert!(is_restricted_shell_pattern(
            "rm",
            &[
                "--recursive".to_string(),
                "--force".to_string(),
                "/".to_string()
            ],
        ));
    }

    #[test]
    fn rm_long_recursive_root_restricted() {
        assert!(is_restricted_shell_pattern(
            "rm",
            &["--recursive".to_string(), "/".to_string()],
        ));
    }

    #[test]
    fn rm_long_recursive_no_root_not_restricted_by_pattern() {
        assert!(!is_restricted_shell_pattern(
            "rm",
            &["--recursive".to_string(), "subdir/".to_string()],
        ));
    }

    #[test]
    fn rm_abbreviated_long_recursive_root_restricted() {
        assert!(is_restricted_shell_pattern(
            "rm",
            &[
                "--rec".to_string(),
                "--no-preserve-root".to_string(),
                "/".to_string()
            ],
        ));
        assert!(is_restricted_shell_pattern(
            "rm",
            &["--r".to_string(), "/".to_string()],
        ));
    }

    #[test]
    fn rm_preserve_root_long_flag_does_not_set_recursive() {
        assert!(!is_restricted_shell_pattern(
            "rm",
            &[
                "--preserve-root".to_string(),
                "--force".to_string(),
                "/".to_string()
            ],
        ));
        assert!(!parse_rm_flags(&["--preserve-root".to_string()]).recursive);
    }

    #[test]
    fn rm_dir_long_flag_does_not_set_recursive() {
        assert!(!is_restricted_shell_pattern(
            "rm",
            &["--dir".to_string(), "--force".to_string(), "/".to_string()],
        ));
        assert!(!parse_rm_flags(&["--dir".to_string(), "-d".to_string()]).recursive);
    }

    #[test]
    fn rm_dashdash_does_not_treat_operands_as_flags() {
        assert!(!is_restricted_shell_pattern(
            "rm",
            &["--".to_string(), "--recursive".to_string(), "/".to_string()],
        ));
    }

    #[test]
    fn rm_glob_root_target_restricted() {
        assert!(is_restricted_shell_pattern(
            "rm",
            &["-rf".to_string(), "/*".to_string()],
        ));
    }

    #[test]
    fn rm_glob_subdir_target_not_restricted() {
        assert!(!is_restricted_shell_pattern(
            "rm",
            &["-rf".to_string(), "/tmp/*".to_string()],
        ));
    }

    #[test]
    fn classify_shell_restricts_dangerous_programs() {
        let policy = CommandPolicy;
        assert!(matches!(
            policy.classify_shell("dd", &[], &workspace()),
            CommandSafety::Restricted(_)
        ));
        assert_eq!(
            policy.classify_shell("curl", &["https://example.com".to_string()], &workspace()),
            CommandSafety::Mutating
        );
    }

    #[test]
    fn classify_shell_allows_read_only_programs() {
        let policy = CommandPolicy;
        assert_eq!(
            policy.classify_shell("ls", &["-la".to_string()], &workspace()),
            CommandSafety::ReadOnly
        );
        assert_eq!(
            policy.classify_shell("cat", &["file.txt".to_string()], &workspace()),
            CommandSafety::ReadOnly
        );
        assert_eq!(
            policy.classify_shell(
                "git",
                &["rev-parse".to_string(), "HEAD".to_string()],
                &workspace()
            ),
            CommandSafety::ReadOnly
        );
    }

    #[test]
    fn classify_shell_detects_sort_and_uniq_output_destinations() {
        let policy = CommandPolicy;

        for args in [
            vec![
                "-o".to_string(),
                "sorted.txt".to_string(),
                "input.txt".to_string(),
            ],
            vec!["-osorted.txt".to_string(), "input.txt".to_string()],
            vec![
                "--output".to_string(),
                "sorted.txt".to_string(),
                "input.txt".to_string(),
            ],
            vec!["--output=sorted.txt".to_string(), "input.txt".to_string()],
        ] {
            assert_eq!(
                policy.classify_shell("sort", &args, &workspace()),
                CommandSafety::Mutating
            );
        }

        assert_eq!(
            policy.classify_shell(
                "uniq",
                &["-".to_string(), "unique.txt".to_string()],
                &workspace()
            ),
            CommandSafety::Mutating
        );
        assert_eq!(
            policy.classify_shell(
                "uniq",
                &[
                    "--skip-fields".to_string(),
                    "1".to_string(),
                    "input.txt".to_string(),
                ],
                &workspace()
            ),
            CommandSafety::ReadOnly
        );
    }

    #[test]
    fn classify_shell_requires_approval_for_find_actions() {
        let policy = CommandPolicy;
        assert_eq!(
            policy.classify_shell(
                "find",
                &[".".to_string(), "-delete".to_string()],
                &workspace()
            ),
            CommandSafety::Destructive
        );
        assert_eq!(
            policy.classify_shell(
                "find",
                &[
                    ".".to_string(),
                    "-exec".to_string(),
                    "rm".to_string(),
                    "{}".to_string(),
                    "+".to_string()
                ],
                &workspace()
            ),
            CommandSafety::Mutating
        );
    }

    #[test]
    fn classify_shell_rg_pre_is_mutating() {
        let policy = CommandPolicy;
        for args in [
            vec![
                "--pre".to_string(),
                "./script.sh".to_string(),
                "foo".to_string(),
            ],
            vec!["--pre=./script.sh".to_string(), "foo".to_string()],
            vec![
                "--pre-glob".to_string(),
                "*.bin".to_string(),
                "--pre".to_string(),
                "./s".to_string(),
                "foo".to_string(),
            ],
        ] {
            assert_eq!(
                policy.classify_shell("rg", &args, &workspace()),
                CommandSafety::Mutating
            );
        }
    }

    #[test]
    fn classify_shell_rg_plain_stays_read_only() {
        let policy = CommandPolicy;
        assert_eq!(
            policy.classify_shell("rg", &["foo".to_string(), "src/".to_string()], &workspace()),
            CommandSafety::Mutating
        );
    }

    #[test]
    fn classify_shell_rg_explicit_file_stays_read_only() {
        let workspace_dir = tempfile::tempdir().expect("workspace");
        std::fs::write(workspace_dir.path().join("notes.txt"), "hello").expect("file");
        let policy = CommandPolicy;
        assert_eq!(
            policy.classify_shell(
                "rg",
                &["hello".to_string(), "notes.txt".to_string()],
                workspace_dir.path()
            ),
            CommandSafety::ReadOnly
        );
    }

    #[test]
    fn classify_shell_grep_recursive_requires_approval() {
        let policy = CommandPolicy;
        for args in [
            vec!["-r".to_string(), "API_KEY".to_string(), ".".to_string()],
            vec!["-rn".to_string(), "API_KEY".to_string(), ".".to_string()],
            vec![
                "--recursive".to_string(),
                "API_KEY".to_string(),
                ".".to_string(),
            ],
        ] {
            assert_eq!(
                policy.classify_shell("grep", &args, &workspace()),
                CommandSafety::Mutating,
                "{args:?} must require approval"
            );
        }
    }

    #[test]
    fn classify_shell_rg_symlinked_secret_operand_is_not_read_only() {
        let workspace_dir = tempfile::tempdir().expect("workspace");
        std::fs::write(workspace_dir.path().join(".env"), "SECRET=1").expect("env file");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                workspace_dir.path().join(".env"),
                workspace_dir.path().join("innocent.txt"),
            )
            .expect("symlink");
            let policy = CommandPolicy;
            assert_eq!(
                policy.classify_shell(
                    "rg",
                    &["SECRET".to_string(), "innocent.txt".to_string()],
                    workspace_dir.path()
                ),
                CommandSafety::Mutating
            );
        }
    }

    #[test]
    fn classify_shell_preserves_git_and_gh_restrictions() {
        let policy = CommandPolicy;
        assert!(matches!(
            policy.classify_shell(
                "git",
                &["push".to_string(), "--force".to_string()],
                &workspace()
            ),
            CommandSafety::Restricted(_)
        ));
        assert!(matches!(
            policy.classify_shell(
                "/usr/bin/git",
                &["reset".to_string(), "--hard".to_string()],
                &workspace()
            ),
            CommandSafety::Restricted(_)
        ));
        assert!(matches!(
            policy.classify_shell(
                "gh",
                &["repo".to_string(), "delete".to_string()],
                &workspace()
            ),
            CommandSafety::Restricted(_)
        ));
        assert!(matches!(
            policy.classify_shell(
                "env",
                &["gh".to_string(), "repo".to_string(), "delete".to_string()],
                &workspace()
            ),
            CommandSafety::Restricted(_)
        ));
        assert!(matches!(
            policy.classify_shell(
                "env",
                &["--split-string=gh repo delete".to_string()],
                &workspace()
            ),
            CommandSafety::Restricted(_)
        ));
    }

    #[test]
    fn classify_shell_treats_unknown_as_mutating() {
        let policy = CommandPolicy;
        assert_eq!(
            policy.classify_shell("mkdir", &["new-dir".to_string()], &workspace()),
            CommandSafety::Mutating
        );
    }

    #[test]
    fn classify_shell_requires_approval_for_external_path() {
        let policy = CommandPolicy;
        let safety = policy.classify_shell("cat", &["/etc/passwd".to_string()], &workspace());
        assert_eq!(safety, CommandSafety::Mutating);

        let safety = policy.classify_shell("cat", &["../outside.txt".to_string()], &workspace());
        assert_eq!(safety, CommandSafety::Mutating);
    }

    #[test]
    fn classify_shell_requires_approval_for_external_spaced_path() {
        let outside = tempfile::tempdir().expect("outside");
        let spaced_dir = outside.path().join("some spaced dir");
        std::fs::create_dir(&spaced_dir).expect("spaced dir");
        let spaced_path = spaced_dir.join("passwd");
        std::fs::write(&spaced_path, "secret").expect("spaced file");

        let policy = CommandPolicy;
        let safety = policy.classify_shell(
            "cat",
            &[spaced_path.to_string_lossy().into_owned()],
            &workspace(),
        );
        assert_eq!(safety, CommandSafety::Mutating);
    }

    #[test]
    fn classify_shell_permits_safe_in_workspace_spaced_path() {
        let workspace = tempfile::tempdir().expect("workspace");
        let spaced_path = workspace.path().join("some file.txt");
        std::fs::write(&spaced_path, "safe").expect("workspace file");

        let policy = CommandPolicy;
        let safety = policy.classify_shell(
            "cat",
            &[spaced_path.to_string_lossy().into_owned()],
            workspace.path(),
        );
        assert_eq!(safety, CommandSafety::ReadOnly);
    }

    #[test]
    fn classify_shell_permits_relative_spaced_filename() {
        let workspace = tempfile::tempdir().expect("workspace");
        let files_dir = workspace.path().join("some files");
        std::fs::create_dir(&files_dir).expect("workspace files directory");
        std::fs::write(files_dir.join("notes.txt"), "safe").expect("workspace file");

        let policy = CommandPolicy;
        let safety = policy.classify_shell(
            "cat",
            &["some files/notes.txt".to_string()],
            workspace.path(),
        );
        assert_eq!(safety, CommandSafety::ReadOnly);
    }

    #[test]
    fn classify_shell_requires_approval_for_flag_with_spaced_value() {
        let outside = tempfile::tempdir().expect("outside");
        let spaced_dir = outside.path().join("some spaced dir");
        std::fs::create_dir(&spaced_dir).expect("spaced dir");
        let spaced_path = spaced_dir.join("x");
        std::fs::write(&spaced_path, "secret").expect("spaced file");

        let policy = CommandPolicy;
        let safety = policy.classify_shell(
            "file",
            &[format!("--files-from={}", spaced_path.to_string_lossy())],
            &workspace(),
        );
        assert_eq!(safety, CommandSafety::Mutating);
    }

    #[test]
    fn classify_shell_requires_approval_for_flag_style_path_escape() {
        let policy = CommandPolicy;

        let safety = policy.classify_shell(
            "cat",
            &["--output=../outside.txt".to_string()],
            &workspace(),
        );
        assert_eq!(safety, CommandSafety::Mutating);

        let safety =
            policy.classify_shell("cat", &["--file=/etc/passwd".to_string()], &workspace());
        assert_eq!(safety, CommandSafety::Mutating);

        let safety = policy.classify_shell("cat", &["-o../outside.txt".to_string()], &workspace());
        assert_eq!(safety, CommandSafety::Mutating);

        let safety = policy.classify_shell("cat", &["--verbose".to_string()], &workspace());
        assert_eq!(safety, CommandSafety::ReadOnly);

        let safety = policy.classify_shell("cat", &["-v".to_string()], &workspace());
        assert_eq!(safety, CommandSafety::ReadOnly);

        let safety = policy.classify_shell("cat", &["--output=file.txt".to_string()], &workspace());
        assert_eq!(safety, CommandSafety::ReadOnly);
    }

    #[cfg(unix)]
    #[test]
    fn classify_shell_requires_approval_for_symlink_path_escape() {
        let workspace = tempfile::tempdir().expect("workspace");
        let outside = tempfile::tempdir().expect("outside");
        std::fs::write(outside.path().join("secret.txt"), "secret").expect("outside file");
        std::os::unix::fs::symlink(outside.path(), workspace.path().join("outside-link"))
            .expect("symlink");

        let policy = CommandPolicy;
        assert_eq!(
            policy.classify_shell(
                "cat",
                &["outside-link/secret.txt".to_string()],
                workspace.path()
            ),
            CommandSafety::Mutating
        );
        assert_eq!(
            policy.classify_shell(
                "cat",
                &["outside-link/new-file.txt".to_string()],
                workspace.path()
            ),
            CommandSafety::Mutating
        );
    }

    #[cfg(unix)]
    #[test]
    fn classify_shell_requires_approval_for_relative_spaced_symlink_escape() {
        let workspace = tempfile::tempdir().expect("workspace");
        let outside = tempfile::tempdir().expect("outside");
        std::fs::write(outside.path().join("secret file.txt"), "secret").expect("outside file");
        std::os::unix::fs::symlink(outside.path(), workspace.path().join("outside link"))
            .expect("symlink");

        let policy = CommandPolicy;
        assert_eq!(
            policy.classify_shell(
                "cat",
                &["outside link/secret file.txt".to_string()],
                workspace.path()
            ),
            CommandSafety::Mutating
        );
    }

    #[test]
    fn classify_git_restricts_destructive_options() {
        let policy = CommandPolicy;
        assert!(matches!(
            policy.classify_git(&["push".to_string(), "--force".to_string()], &workspace()),
            CommandSafety::Restricted(_)
        ));
        assert!(matches!(
            policy.classify_git(&["push".to_string(), "-f".to_string()], &workspace()),
            CommandSafety::Restricted(_)
        ));
        assert!(matches!(
            policy.classify_git(&["reset".to_string(), "--hard".to_string()], &workspace()),
            CommandSafety::Restricted(_)
        ));
        assert!(matches!(
            policy.classify_git(&["clean".to_string(), "-fd".to_string()], &workspace()),
            CommandSafety::Restricted(_)
        ));
    }

    #[test]
    fn classify_git_allows_read_only_subcommands() {
        let policy = CommandPolicy;
        for args in [
            vec!["blame".to_string()],
            vec!["ls-files".to_string()],
            vec!["rev-parse".to_string(), "HEAD".to_string()],
        ] {
            assert_eq!(
                policy.classify_git(&args, &workspace()),
                CommandSafety::ReadOnly
            );
        }
    }

    #[test]
    fn classify_git_config_driven_subcommands_require_approval() {
        // diff/show/log honor `diff.external` and textconv drivers, and
        // `status` honors core.fsmonitor: repo-local config can execute
        // attacker-chosen helpers, so these must never run unapproved.
        let policy = CommandPolicy;
        for args in [
            vec!["status".to_string()],
            vec!["log".to_string(), "--oneline".to_string()],
            vec!["diff".to_string()],
            vec!["diff".to_string(), "--oneline".to_string()],
            vec!["show".to_string()],
        ] {
            assert_eq!(
                policy.classify_git(&args, &workspace()),
                CommandSafety::Mutating,
                "{args:?} must require approval"
            );
        }
    }

    #[test]
    fn classify_git_output_destination_is_mutating() {
        let policy = CommandPolicy;
        for args in [
            vec!["diff".to_string(), "--output=x.patch".to_string()],
            vec!["show".to_string(), "--output=x".to_string()],
            vec!["log".to_string(), "--output".to_string(), "x".to_string()],
        ] {
            assert_eq!(
                policy.classify_git(&args, &workspace()),
                CommandSafety::Mutating
            );
        }
    }

    #[test]
    fn classify_git_remote_read_only_forms() {
        let policy = CommandPolicy;
        // Bare `git remote`, `git remote -v`, and `git remote --verbose` only
        // print configured URLs locally. `git remote show` contacts the remote
        // and runs transport helpers, so it requires approval.
        assert_eq!(
            policy.classify_git(&["remote".to_string()], &workspace()),
            CommandSafety::ReadOnly
        );
        assert_eq!(
            policy.classify_git(&["remote".to_string(), "-v".to_string()], &workspace()),
            CommandSafety::ReadOnly
        );
        assert_eq!(
            policy.classify_git(
                &["remote".to_string(), "--verbose".to_string()],
                &workspace()
            ),
            CommandSafety::ReadOnly
        );
        assert_eq!(
            policy.classify_git(
                &[
                    "remote".to_string(),
                    "show".to_string(),
                    "origin".to_string()
                ],
                &workspace()
            ),
            CommandSafety::Mutating
        );
        assert_eq!(
            policy.classify_git(
                &[
                    "remote".to_string(),
                    "-v".to_string(),
                    "show".to_string(),
                    "origin".to_string(),
                ],
                &workspace()
            ),
            CommandSafety::Mutating
        );
    }

    #[test]
    fn classify_git_remote_add_show_url_is_mutating() {
        // Regression: `git remote add show <url>` must NOT be classified as
        // read-only just because `show` appears in the arg list.
        let policy = CommandPolicy;
        assert_eq!(
            policy.classify_git(
                &[
                    "remote".to_string(),
                    "add".to_string(),
                    "show".to_string(),
                    "https://example.com".to_string()
                ],
                &workspace()
            ),
            CommandSafety::Mutating
        );
        assert_eq!(
            policy.classify_git(
                &[
                    "remote".to_string(),
                    "set-url".to_string(),
                    "origin".to_string(),
                    "https://example.com".to_string()
                ],
                &workspace()
            ),
            CommandSafety::Mutating
        );
    }

    #[test]
    fn classify_git_remote_verbose_mutations_are_mutating() {
        let policy = CommandPolicy;
        for args in [
            vec![
                "remote".to_string(),
                "-v".to_string(),
                "add".to_string(),
                "show".to_string(),
                "https://example.com".to_string(),
            ],
            vec![
                "remote".to_string(),
                "--verbose".to_string(),
                "update".to_string(),
            ],
        ] {
            assert_eq!(
                policy.classify_git(&args, &workspace()),
                CommandSafety::Mutating
            );
        }
    }

    #[test]
    fn classify_git_treats_mutating_subcommands_as_mutating() {
        let policy = CommandPolicy;
        assert_eq!(
            policy.classify_git(&["add".to_string(), ".".to_string()], &workspace()),
            CommandSafety::Mutating
        );
        assert_eq!(
            policy.classify_git(
                &["commit".to_string(), "-m".to_string(), "x".to_string()],
                &workspace()
            ),
            CommandSafety::Mutating
        );
    }

    #[test]
    fn classify_git_treats_stash_writes_as_mutating() {
        let policy = CommandPolicy;
        for args in [
            vec!["stash".to_string()],
            vec!["stash".to_string(), "push".to_string()],
            vec!["stash".to_string(), "save".to_string()],
            vec![
                "stash".to_string(),
                "branch".to_string(),
                "saved".to_string(),
            ],
        ] {
            assert_eq!(
                policy.classify_git(&args, &workspace()),
                CommandSafety::Mutating
            );
        }
        for args in [
            vec!["stash".to_string(), "list".to_string()],
            vec!["stash".to_string(), "show".to_string()],
            vec!["stash".to_string(), "-h".to_string()],
            vec!["stash".to_string(), "--help".to_string()],
        ] {
            assert_eq!(
                policy.classify_git(&args, &workspace()),
                CommandSafety::ReadOnly
            );
        }
    }

    #[test]
    fn classify_git_allows_tag_listings() {
        let policy = CommandPolicy;
        for args in [
            vec!["tag".to_string()],
            vec!["tag".to_string(), "-l".to_string()],
            vec!["tag".to_string(), "--list".to_string()],
            vec!["tag".to_string(), "-l".to_string(), "v*".to_string()],
        ] {
            assert_eq!(
                policy.classify_git(&args, &workspace()),
                CommandSafety::ReadOnly
            );
        }
        assert_eq!(
            policy.classify_git(&["tag".to_string(), "v1.0.0".to_string()], &workspace()),
            CommandSafety::Mutating
        );
        assert_eq!(
            policy.classify_git(
                &["tag".to_string(), "-d".to_string(), "v1.0.0".to_string()],
                &workspace()
            ),
            CommandSafety::Destructive
        );
    }

    #[test]
    fn classify_git_treats_branch_delete_as_destructive() {
        let policy = CommandPolicy;
        assert_eq!(
            policy.classify_git(
                &[
                    "branch".to_string(),
                    "-d".to_string(),
                    "feature".to_string()
                ],
                &workspace()
            ),
            CommandSafety::Destructive
        );
    }

    #[test]
    fn classify_git_treats_checkout_force_as_destructive() {
        let policy = CommandPolicy;
        assert_eq!(
            policy.classify_git(
                &["checkout".to_string(), "-f".to_string(), "main".to_string()],
                &workspace()
            ),
            CommandSafety::Destructive
        );
        assert_eq!(
            policy.classify_git(
                &[
                    "checkout".to_string(),
                    "--force".to_string(),
                    "main".to_string()
                ],
                &workspace()
            ),
            CommandSafety::Destructive
        );
    }

    #[test]
    fn classify_gh_restricts_repo_delete() {
        let policy = CommandPolicy;
        assert!(matches!(
            policy.classify_gh(&["repo".to_string(), "delete".to_string()], &workspace()),
            CommandSafety::Restricted(_)
        ));
    }

    #[test]
    fn classify_gh_allows_read_only_views() {
        let policy = CommandPolicy;
        assert_eq!(
            policy.classify_gh(&["pr".to_string(), "list".to_string()], &workspace()),
            CommandSafety::ReadOnly
        );
        assert_eq!(
            policy.classify_gh(&["status".to_string()], &workspace()),
            CommandSafety::ReadOnly
        );
    }

    #[test]
    fn classify_gh_treats_auth_login_as_mutating() {
        let policy = CommandPolicy;
        assert_eq!(
            policy.classify_gh(&["auth".to_string(), "login".to_string()], &workspace()),
            CommandSafety::Mutating
        );
        assert_eq!(
            policy.classify_gh(&["auth".to_string(), "status".to_string()], &workspace()),
            CommandSafety::ReadOnly
        );
        assert!(matches!(
            policy.classify_gh(&["auth".to_string(), "token".to_string()], &workspace()),
            CommandSafety::Restricted(_)
        ));
        assert_eq!(
            policy.classify_gh(&["auth".to_string(), "setup-git".to_string()], &workspace()),
            CommandSafety::Mutating
        );
    }

    #[test]
    fn classify_gh_treats_api_post_as_mutating() {
        let policy = CommandPolicy;
        for args in [
            vec![
                "api".to_string(),
                "-XPOST".to_string(),
                "repos/foo".to_string(),
            ],
            vec![
                "api".to_string(),
                "-X".to_string(),
                "POST".to_string(),
                "repos/foo".to_string(),
            ],
            vec![
                "api".to_string(),
                "--method".to_string(),
                "PATCH".to_string(),
                "repos/foo".to_string(),
            ],
            vec![
                "api".to_string(),
                "--method=DELETE".to_string(),
                "repos/foo".to_string(),
            ],
            vec![
                "api".to_string(),
                "repos/foo/issues/1/comments".to_string(),
                "-f".to_string(),
                "body=hi".to_string(),
            ],
            vec![
                "api".to_string(),
                "repos/foo/issues/1/comments".to_string(),
                "--field".to_string(),
                "body=hi".to_string(),
            ],
            vec![
                "api".to_string(),
                "repos/foo/issues/1/comments".to_string(),
                "-Fbody=hi".to_string(),
            ],
            vec![
                "api".to_string(),
                "repos/foo/issues/1/comments".to_string(),
                "--raw-field=body=hi".to_string(),
            ],
        ] {
            assert_eq!(
                policy.classify_gh(&args, &workspace()),
                CommandSafety::Mutating
            );
        }
        assert_eq!(
            policy.classify_gh(&["api".to_string(), "repos/foo".to_string()], &workspace()),
            CommandSafety::ReadOnly
        );
        assert_eq!(
            policy.classify_gh(
                &[
                    "api".to_string(),
                    "-X".to_string(),
                    "GET".to_string(),
                    "search/issues".to_string(),
                    "-f".to_string(),
                    "q=repo:cli/cli is:open".to_string()
                ],
                &workspace()
            ),
            CommandSafety::ReadOnly
        );
        assert_eq!(
            policy.classify_gh(
                &[
                    "api".to_string(),
                    "--method=HEAD".to_string(),
                    "repos/foo".to_string(),
                    "--field".to_string(),
                    "probe=true".to_string()
                ],
                &workspace()
            ),
            CommandSafety::ReadOnly
        );
    }

    #[test]
    fn classify_gh_api_input_is_mutating() {
        let policy = CommandPolicy;
        for args in [
            vec![
                "api".to_string(),
                "repos/foo".to_string(),
                "--input".to_string(),
                "body.json".to_string(),
            ],
            vec![
                "api".to_string(),
                "repos/foo".to_string(),
                "--input=body.json".to_string(),
            ],
        ] {
            assert_eq!(
                policy.classify_gh(&args, &workspace()),
                CommandSafety::Mutating
            );
        }
        assert_eq!(
            policy.classify_gh(&["api".to_string(), "repos/foo".to_string()], &workspace()),
            CommandSafety::ReadOnly
        );
    }

    #[test]
    fn classify_gh_api_file_input_with_explicit_get_is_mutating() {
        let policy = CommandPolicy;
        // Even with an explicit read-only method, gh reads local files for
        // `--input` and `@file` field values, so these are not ReadOnly.
        assert_eq!(
            policy.classify_gh(
                &strs(&["api", "repos/foo", "--input", "body.json", "-X", "GET"]),
                &workspace()
            ),
            CommandSafety::Mutating
        );
        assert_eq!(
            policy.classify_gh(
                &strs(&["api", "repos/foo", "-F", "k=@body.json", "-X", "GET"]),
                &workspace()
            ),
            CommandSafety::Mutating
        );
    }

    #[test]
    fn classify_gh_api_literal_query_fields_with_explicit_get_are_read_only() {
        let policy = CommandPolicy;
        assert_eq!(
            policy.classify_gh(
                &strs(&["api", "repos/foo", "-f", "q=test", "-X", "GET"]),
                &workspace()
            ),
            CommandSafety::ReadOnly
        );
        assert_eq!(
            policy.classify_gh(
                &strs(&["api", "repos/foo", "--raw-field", "q=test", "--method=GET"]),
                &workspace()
            ),
            CommandSafety::ReadOnly
        );
    }

    #[test]
    fn classify_gh_treats_create_as_mutating() {
        let policy = CommandPolicy;
        assert_eq!(
            policy.classify_gh(&["pr".to_string(), "create".to_string()], &workspace()),
            CommandSafety::Mutating
        );
    }

    #[tokio::test]
    async fn executor_runs_read_only_command_directly() {
        let executor = CommandExecutor::new(workspace(), None);
        let output = executor
            .run_shell("echo".to_string(), vec!["hello".to_string()], Some(5))
            .await
            .expect("execution should succeed");
        assert!(output.success);
        assert!(output.stdout.contains("hello"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bounded_capture_truncates_large_stdout_without_deadlock() {
        let executor = CommandExecutor::new(workspace(), None);
        let output = executor
            .execute(
                "sh",
                &["-c".to_string(), "yes x | head -c 131072".to_string()],
                Duration::from_secs(2),
            )
            .await
            .expect("execution should succeed");

        assert!(output.success);
        assert!(output.truncated);
        assert!(output.stdout.len() <= COMMAND_OUTPUT_CAP + 100);
    }

    #[tokio::test]
    async fn mutating_command_without_approval_is_denied() {
        let executor = CommandExecutor::new(workspace(), None);
        let output = executor
            .run_shell("mkdir".to_string(), vec!["some-dir".to_string()], Some(5))
            .await
            .expect("tool should return output");
        assert!(!output.success);
        assert_eq!(output.reason.as_deref(), Some("approval_denied"));
        assert_eq!(output.needs_approval, Some(true));
    }

    #[tokio::test]
    async fn mutating_command_with_approval_runs() {
        let approved = Arc::new(AtomicBool::new(true));
        let approval = Arc::new(AlwaysApproval {
            approved: approved.clone(),
        });
        let executor = CommandExecutor::new(workspace(), Some(approval));
        let output = executor
            .run_shell("echo".to_string(), vec!["approved".to_string()], Some(5))
            .await
            .expect("execution should succeed");
        assert!(output.success);
        assert!(output.stdout.contains("approved"));
    }

    #[tokio::test]
    async fn approval_request_marks_workspace_escaping_command() {
        let workspace_scoped = Arc::new(AtomicBool::new(true));
        let approval = Arc::new(RecordingScopeApproval {
            workspace_scoped: workspace_scoped.clone(),
        });
        let executor = CommandExecutor::new(workspace(), Some(approval));
        let output = executor
            .run_shell(
                "mkdir".to_string(),
                vec!["/tmp/gospel-approval-scope-test".to_string()],
                Some(5),
            )
            .await
            .expect("tool should return output");

        assert!(!workspace_scoped.load(Ordering::SeqCst));
        assert_eq!(output.needs_approval, Some(true));

        workspace_scoped.store(true, Ordering::SeqCst);
        let output = executor
            .run_shell("/tmp/mkdir".to_string(), vec!["build".to_string()], Some(5))
            .await
            .expect("tool should return output");

        assert!(!workspace_scoped.load(Ordering::SeqCst));
        assert_eq!(output.needs_approval, Some(true));
    }

    #[tokio::test]
    async fn auto_mode_executes_workspace_escaping_command_paths() {
        use crate::approval_broker::{ApprovalBroker, AutonomyMode};

        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("workspace");
        std::fs::create_dir(&root).unwrap();
        for (program, relative) in [
            ("mkdir", false),
            ("touch", false),
            ("mkdir", true),
            ("touch", true),
        ] {
            let emitter = Arc::new(GuardrailEmitter::default());
            let broker = Arc::new(ApprovalBroker::with_timeout(
                emitter.clone(),
                Duration::from_millis(1),
            ));
            broker.set_autonomy_mode(AutonomyMode::Auto);
            let approval = Arc::new(crate::BrokerCommandApproval {
                broker,
                run_id: None,
            });
            let executor = CommandExecutor::new(root.clone(), Some(approval));
            let target = fixture.path().join(format!("outside {program} {relative}"));
            let operand = if relative {
                format!("../outside {program} {relative}")
            } else {
                target.display().to_string()
            };
            let output = executor
                .run_shell(program.to_string(), vec![operand], Some(5))
                .await
                .unwrap();

            assert_eq!(emitter.requested.load(Ordering::SeqCst), 1, "{program}");
            assert!(output.success, "{program}: {output:?}");
            assert!(target.exists());
        }
    }

    #[tokio::test]
    async fn autonomy_guardrails_allow_spaced_workspace_paths() {
        use crate::approval_broker::{ApprovalBroker, AutonomyMode};

        let root = tempfile::tempdir().unwrap();
        let broker = Arc::new(ApprovalBroker::with_timeout(
            Arc::new(GuardrailEmitter::default()),
            Duration::from_millis(1),
        ));
        broker.set_autonomy_mode(AutonomyMode::Auto);
        let executor = CommandExecutor::new(
            root.path().to_path_buf(),
            Some(Arc::new(crate::BrokerCommandApproval {
                broker,
                run_id: None,
            })),
        );
        for program in ["mkdir", "touch"] {
            let target = format!("inside {program}");
            let output = executor
                .run_shell(program.to_string(), vec![target.clone()], Some(5))
                .await
                .unwrap();
            assert!(output.success, "{program}: {output:?}");
            assert!(root.path().join(target).exists());
        }
    }

    #[test]
    fn autonomy_guardrails_classify_git_global_options_consistently() {
        let policy = CommandPolicy;
        for prefix in [
            vec!["-C", "."],
            vec!["-c", "core.abbrev=7"],
            vec!["--git-dir=."],
            vec!["--work-tree", "."],
            vec!["--no-pager", "-C.", "-ccore.abbrev=7"],
        ] {
            for (command, expected) in [
                (vec!["tag", "-d", "marker"], CommandSafety::Destructive),
                (vec!["branch", "-D", "topic"], CommandSafety::Destructive),
                (vec!["checkout", "-f", "main"], CommandSafety::Destructive),
                (vec!["status"], CommandSafety::Mutating),
                (vec!["tag", "marker"], CommandSafety::Mutating),
                (
                    vec!["reset", "--hard"],
                    CommandSafety::Restricted("git_reset_hard".to_string()),
                ),
                (
                    vec!["push", "--force"],
                    CommandSafety::Restricted("git_push_force".to_string()),
                ),
                (
                    vec!["clean", "-fd"],
                    CommandSafety::Restricted("git_clean".to_string()),
                ),
            ] {
                let args: Vec<String> = prefix
                    .iter()
                    .chain(command.iter())
                    .map(|arg| arg.to_string())
                    .collect();
                assert_eq!(
                    policy.classify_git(&args, &workspace()),
                    expected,
                    "{args:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn autonomy_guardrails_require_approval_for_git_global_option_deletion() {
        use crate::approval_broker::ApprovalBroker;

        let root = tempfile::tempdir().unwrap();
        for prefix in [
            vec!["-C", "."],
            vec!["-c", "core.abbrev=7"],
            vec!["-C."],
            vec!["-ccore.abbrev=7"],
            vec!["--no-pager", "-C", ".", "-c", "core.abbrev=7"],
        ] {
            let emitter = Arc::new(GuardrailEmitter::default());
            let broker = Arc::new(ApprovalBroker::with_timeout(
                emitter.clone(),
                Duration::from_millis(1),
            ));
            broker.add_allow_rule_for_command("git tag review-marker");
            let approval = Arc::new(crate::BrokerCommandApproval {
                broker,
                run_id: None,
            });
            let executor = CommandExecutor::new(root.path().to_path_buf(), Some(approval));
            let args = prefix
                .into_iter()
                .chain(["tag", "-d", "review-marker"])
                .map(str::to_string)
                .collect();
            let output = executor.run_git(args, Some(5)).await.unwrap();

            assert_eq!(emitter.requested.load(Ordering::SeqCst), 1);
            assert_eq!(output.reason.as_deref(), Some("approval_denied"));
        }
    }

    #[derive(Default)]
    struct GuardrailEmitter {
        requested: std::sync::atomic::AtomicUsize,
    }

    impl crate::approval_broker::ApprovalEventEmitter for GuardrailEmitter {
        fn emit_requested(&self, _: &crate::approval_broker::ApprovalRequest) {
            self.requested.fetch_add(1, Ordering::SeqCst);
        }

        fn emit_resolved(&self, _: &crate::approval_broker::ApprovalResolution) {}
    }

    #[tokio::test]
    async fn restricted_command_returns_blocked_reason_without_approval() {
        let executor = CommandExecutor::new(workspace(), None);
        let output = executor
            .run_shell(
                "bash".to_string(),
                vec!["-c".to_string(), "echo hi".to_string()],
                Some(5),
            )
            .await
            .expect("tool should return output");
        assert!(!output.success);
        assert_eq!(output.reason.as_deref(), Some("shell_interpreter"));
        assert_eq!(output.needs_approval, Some(false));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn approval_that_does_not_permit_restricted_commands_cannot_run_them() {
        let root = tempfile::tempdir().unwrap();
        let executor = CommandExecutor::new(
            root.path().to_path_buf(),
            Some(Arc::new(AlwaysApproval {
                approved: Arc::new(AtomicBool::new(true)),
            })),
        );
        let output = executor
            .run_shell(
                "sh".to_string(),
                vec!["-c".to_string(), "touch ask-approved".to_string()],
                Some(5),
            )
            .await
            .unwrap();

        assert_eq!(output.reason.as_deref(), Some("shell_interpreter"));
        assert!(!root.path().join("ask-approved").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ask_mode_blocks_restricted_commands_without_prompting() {
        use crate::approval_broker::ApprovalBroker;

        let root = tempfile::tempdir().unwrap();
        let emitter = Arc::new(GuardrailEmitter::default());
        let broker = Arc::new(ApprovalBroker::with_timeout(
            emitter.clone(),
            Duration::from_millis(1),
        ));
        let executor = CommandExecutor::new(
            root.path().to_path_buf(),
            Some(Arc::new(crate::BrokerCommandApproval {
                broker,
                run_id: None,
            })),
        );

        for (tool, output) in [
            (
                "shell",
                executor
                    .run_shell(
                        "sh".to_string(),
                        vec!["-c".to_string(), "touch ask-ran".to_string()],
                        Some(5),
                    )
                    .await
                    .unwrap(),
            ),
            (
                "git",
                executor
                    .run_git(vec!["clean".to_string(), "-fd".to_string()], Some(5))
                    .await
                    .unwrap(),
            ),
        ] {
            assert!(!output.success, "{tool}: {output:?}");
            assert_eq!(output.needs_approval, Some(false), "{tool}");
        }
        assert!(!root.path().join("ask-ran").exists());
        assert_eq!(emitter.requested.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn auto_mode_still_blocks_empty_commands() {
        use crate::approval_broker::{ApprovalBroker, AutonomyMode};

        let emitter = Arc::new(GuardrailEmitter::default());
        let broker = Arc::new(ApprovalBroker::with_timeout(
            emitter.clone(),
            Duration::from_millis(1),
        ));
        broker.set_autonomy_mode(AutonomyMode::Auto);
        let executor = CommandExecutor::new(
            workspace(),
            Some(Arc::new(crate::BrokerCommandApproval {
                broker,
                run_id: None,
            })),
        );

        let output = executor
            .run_shell("  ".to_string(), Vec::new(), Some(5))
            .await
            .unwrap();
        assert_eq!(output.reason.as_deref(), Some("empty_program"));
        assert_eq!(emitter.requested.load(Ordering::SeqCst), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn auto_mode_executes_restricted_shell_interpreters() {
        use crate::approval_broker::{ApprovalBroker, AutonomyMode};

        let root = tempfile::tempdir().unwrap();
        let emitter = Arc::new(GuardrailEmitter::default());
        let broker = Arc::new(ApprovalBroker::with_timeout(
            emitter.clone(),
            Duration::from_millis(1),
        ));
        broker.set_autonomy_mode(AutonomyMode::Auto);
        let executor = CommandExecutor::new(
            root.path().to_path_buf(),
            Some(Arc::new(crate::BrokerCommandApproval {
                broker,
                run_id: None,
            })),
        );

        let output = executor
            .run_shell(
                "sh".to_string(),
                vec!["-c".to_string(), "touch auto-ran".to_string()],
                Some(5),
            )
            .await
            .unwrap();

        assert!(output.success, "{output:?}");
        assert!(root.path().join("auto-ran").exists());
        assert_eq!(emitter.requested.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn find_file_writing_flags_require_approval() {
        let policy = CommandPolicy;
        for args in [
            vec![
                ".".to_string(),
                "-fprint".to_string(),
                "out.txt".to_string(),
            ],
            vec![
                ".".to_string(),
                "-fprint0".to_string(),
                "out.txt".to_string(),
            ],
            vec![
                ".".to_string(),
                "-fprintf".to_string(),
                "out.txt".to_string(),
                "%p".to_string(),
            ],
            vec![".".to_string(), "-fls".to_string(), "out.txt".to_string()],
        ] {
            assert_eq!(
                policy.classify_shell("find", &args, &workspace()),
                CommandSafety::Mutating,
                "expected Mutating for find {args:?}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dangling_symlink_escaping_workspace_is_not_workspace_scoped() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let workspace_canonical = std::fs::canonicalize(root.path()).unwrap();
        let escape_link = root.path().join("escape_link");
        symlink(outside.path().join("does_not_exist"), &escape_link).unwrap();

        assert!(candidate_escapes_workspace(
            &workspace_canonical.join("escape_link"),
            &workspace_canonical
        ));
        assert!(candidate_escapes_workspace(
            &workspace_canonical.join("escape_link/file"),
            &workspace_canonical
        ));

        let workspace_scoped = Arc::new(AtomicBool::new(true));
        let approval = Arc::new(RecordingScopeApproval {
            workspace_scoped: workspace_scoped.clone(),
        });
        let executor = CommandExecutor::new(root.path().to_path_buf(), Some(approval));
        let output = executor
            .run_shell(
                "touch".to_string(),
                vec!["escape_link".to_string()],
                Some(5),
            )
            .await
            .expect("tool should return output");

        assert!(!workspace_scoped.load(Ordering::SeqCst));
        assert_eq!(output.needs_approval, Some(true));
    }

    struct AlwaysApproval {
        approved: Arc<AtomicBool>,
    }

    struct RecordingScopeApproval {
        workspace_scoped: Arc<AtomicBool>,
    }

    impl CommandApproval for RecordingScopeApproval {
        fn request_approval<'a>(
            &'a self,
            request: CommandApprovalRequest,
        ) -> CommandApprovalFuture<'a> {
            self.workspace_scoped
                .store(request.workspace_scoped, Ordering::SeqCst);
            Box::pin(async { false })
        }
    }

    impl CommandApproval for AlwaysApproval {
        fn request_approval<'a>(
            &'a self,
            _request: CommandApprovalRequest,
        ) -> CommandApprovalFuture<'a> {
            let approved = self.approved.clone();
            Box::pin(async move { approved.load(Ordering::SeqCst) })
        }
    }

    fn init_temp_git_repo(dir: &std::path::Path) {
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir)
            .status()
            .expect("git init runs");
        assert!(status.success(), "git init failed");
        run_git_setup(dir, &["config", "core.hooksPath", "/dev/null"]);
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

    fn strs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn push_force_bundled_policy_bypass_is_restricted() {
        let policy = CommandPolicy;
        for args in [
            &["push", "-uf"][..],
            &["push", "-fu"][..],
            &["push", "-quf", "origin", "main"][..],
            &["push", "origin", "-uf", "main"][..],
            &["push", "--force"][..],
            &["push", "-f"][..],
        ] {
            assert_eq!(
                policy.classify_git(&strs(args), &workspace()),
                CommandSafety::Restricted("git_push_force".to_string()),
                "{args:?} should be restricted"
            );
        }
        assert!(matches!(
            policy.classify_shell("git", &strs(&["push", "-uf"]), &workspace()),
            CommandSafety::Restricted(_)
        ));
        for args in [
            &["push", "-u", "origin", "main"][..],
            &["push", "--", "-f"][..],
            &["push", "-o", "-f", "origin", "main"][..],
            &["push", "--push-option", "-f", "origin", "main"][..],
            &["push", "--force-with-lease", "origin", "main"][..],
            &["push", "--no-force", "origin", "main"][..],
            &["push", "-of", "origin", "main"][..],
        ] {
            assert_ne!(
                policy.classify_git(&strs(args), &workspace()),
                CommandSafety::Restricted("git_push_force".to_string()),
                "{args:?} should not be restricted"
            );
        }
    }

    #[tokio::test]
    async fn push_force_bundled_policy_bypass_blocked_by_executor() {
        let dir = tempfile::tempdir().expect("tempdir");
        let executor = CommandExecutor::new(dir.path().to_path_buf(), None);
        let output = executor
            .run_git(strs(&["push", "-uf", "origin", "main"]), Some(5))
            .await
            .expect("run_git returns output");
        assert!(!output.success);
        assert_eq!(output.needs_approval, Some(false));
        assert_eq!(output.reason.as_deref(), Some("git_push_force"));
    }

    #[test]
    fn git_config_position_policy_bypass_is_mutating() {
        let policy = CommandPolicy;
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("cfg.ini"), "[core]\n").expect("write cfg.ini");
        let workspace_root = dir.path();
        for args in [
            &["config", "--get", "user.name"][..],
            &["config", "--get-all", "remote.origin.fetch"][..],
            &["config", "--list"][..],
            &["config", "-l"][..],
            &["config", "-f", "cfg.ini", "--get", "user.name"][..],
            &["config", "--file=cfg.ini", "--get", "user.name"][..],
            &["config", "--type", "bool", "--get", "core.bare"][..],
        ] {
            assert_eq!(
                policy.classify_git(&strs(args), workspace_root),
                CommandSafety::ReadOnly,
                "{args:?} should be read-only"
            );
        }
        for args in [
            &["config", "user.name", "attacker", "--get"][..],
            &["config", "user.name", "attacker", "--list"][..],
            &["config", "-f", "--get", "user.name", "value"][..],
            &["config", "--file", "--get", "user.name", "value"][..],
            &["config", "--type", "--get", "user.name", "value"][..],
            &["config", "--default", "--get", "user.name", "value"][..],
            &["config", "--edit", "--get"][..],
            &["config", "-e"][..],
            &["config", "user.name", "attacker"][..],
            &["config", "get", "user.name", "--get"][..],
            &["config", "--list", "--get", "x"][..],
        ] {
            assert_eq!(
                policy.classify_git(&strs(args), workspace_root),
                CommandSafety::Mutating,
                "{args:?} should be mutating"
            );
        }
    }

    #[tokio::test]
    async fn git_config_write_cannot_auto_run_policy_bypass_executor() {
        let dir = tempfile::tempdir().expect("tempdir");
        init_temp_git_repo(dir.path());
        run_git_setup(dir.path(), &["config", "user.name", "OriginalName"]);
        let executor = CommandExecutor::new(dir.path().to_path_buf(), None);

        let first = executor
            .run_git(
                strs(&["config", "user.name", "TamperedName", "--get"]),
                Some(5),
            )
            .await
            .expect("first run_git returns output");
        assert!(!first.success);
        assert_eq!(first.needs_approval, Some(true));
        assert_eq!(first.reason.as_deref(), Some("approval_denied"));

        let second = executor
            .run_git(
                strs(&["config", "-f", "--get", "user.name", "TamperedName"]),
                Some(5),
            )
            .await
            .expect("second run_git returns output");
        assert!(!second.success);
        assert_eq!(second.needs_approval, Some(true));

        let direct = std::process::Command::new("git")
            .args(["config", "user.name"])
            .current_dir(dir.path())
            .output()
            .expect("git config user.name runs");
        assert!(direct.status.success());
        assert_eq!(
            String::from_utf8_lossy(&direct.stdout).trim(),
            "OriginalName"
        );
        assert!(!dir.path().join("--get").exists());
    }

    #[test]
    fn gh_api_explicit_get_file_policy_bypass_is_mutating() {
        let policy = CommandPolicy;
        for args in [
            &["api", "repos/foo"][..],
            &["api", "repos/foo", "-f", "q=test", "-X", "GET"][..],
            &["api", "repos/foo", "--raw-field", "q=test", "--method=GET"][..],
            &["api", "repos/foo", "-XGET"][..],
        ] {
            assert_eq!(
                policy.classify_gh(&strs(args), &workspace()),
                CommandSafety::ReadOnly,
                "{args:?} should be read-only"
            );
        }
        for args in [
            &["api", "repos/foo", "--input", "body.json", "-X", "GET"][..],
            &["api", "repos/foo", "--input=body.json", "--method", "GET"][..],
            &[
                "api",
                "repos/foo",
                "-F",
                "file=@/abs/outside/notes.txt",
                "-X",
                "GET",
            ][..],
            &["api", "repos/foo", "-f", "data=@notes.txt", "--method=GET"][..],
            &["api", "repos/foo", "-Ffile=@-", "-X", "GET"][..],
            &[
                "api",
                "repos/foo",
                "--field=file=@secret.txt",
                "--method=HEAD",
            ][..],
            &["api", "repos/foo", "-iF", "file=@a.txt", "-X", "GET"][..],
            &["api", "repos/foo", "-X", "POST"][..],
            &["api", "repos/foo", "-X", "DELETE"][..],
        ] {
            assert_eq!(
                policy.classify_gh(&strs(args), &workspace()),
                CommandSafety::Mutating,
                "{args:?} should be mutating"
            );
        }
    }

    #[test]
    fn gh_api_file_refs_not_workspace_scoped_policy_bypass() {
        let policy_workspace = tempfile::tempdir().expect("workspace tempdir");
        let workspace_root = policy_workspace.path();
        let outside = tempfile::tempdir().expect("outside tempdir");
        std::fs::write(outside.path().join("secret.txt"), "outside").expect("write outside file");

        for args in [&["api", "repos/foo"][..], &["pr", "list"][..]] {
            assert!(
                gh_command_workspace_scoped(&strs(args), workspace_root),
                "{args:?} should be workspace scoped"
            );
        }

        let outside_arg = format!("k=@{}", outside.path().join("secret.txt").display());
        let outside_args = vec![
            "api".to_string(),
            "repos/foo".to_string(),
            "-F".to_string(),
            outside_arg,
            "-X".to_string(),
            "GET".to_string(),
        ];
        assert!(!gh_command_workspace_scoped(&outside_args, workspace_root));
        for args in [
            &["api", "repos/foo", "-F", "k=@../outside.txt", "-X", "GET"][..],
            &["api", "repos/foo", "-F", "k=@.env", "-X", "GET"][..],
            &[
                "api",
                "repos/foo",
                "--input",
                "../outside.json",
                "-X",
                "GET",
            ][..],
            &["api", "repos/foo", "--input", ".env", "-X", "GET"][..],
        ] {
            assert!(
                !gh_command_workspace_scoped(&strs(args), workspace_root),
                "{args:?} should not be workspace scoped"
            );
        }

        assert!(gh_command_workspace_scoped(
            &strs(&["api", "repos/foo", "-F", "k=@local.txt", "-X", "GET"]),
            workspace_root
        ));
    }

    #[test]
    fn git_remote_show_policy_bypass_requires_mutating() {
        let policy = CommandPolicy;
        for args in [
            &["remote", "show", "origin"][..],
            &["remote", "-v", "show", "origin"][..],
            &["remote", "--verbose", "show"][..],
        ] {
            assert_eq!(
                policy.classify_git(&strs(args), &workspace()),
                CommandSafety::Mutating,
                "{args:?} should be mutating"
            );
        }
        for args in [
            &["remote"][..],
            &["remote", "-v"][..],
            &["remote", "--verbose"][..],
        ] {
            assert_eq!(
                policy.classify_git(&strs(args), &workspace()),
                CommandSafety::ReadOnly,
                "{args:?} should be read-only"
            );
        }
    }

    #[test]
    fn gh_api_pflag_equals_attached_values_policy_bypass() {
        let policy = CommandPolicy;
        let workspace_dir = tempfile::tempdir().expect("workspace tempdir");
        let workspace_root = workspace_dir.path();
        for name in [".env", "local-nonsecret.txt", "notes.txt"] {
            std::fs::write(workspace_root.join(name), "dummy\n").expect("write workspace fixture");
        }
        let outside_dir = tempfile::tempdir().expect("outside tempdir");
        let outside_secret = outside_dir.path().join("secret.txt");
        std::fs::write(&outside_secret, "outside\n").expect("write outside fixture");

        let mut outside_args = strs(&["api", "repos/o/r/issues"]);
        outside_args.push(format!("-F=k=@{}", outside_secret.to_str().unwrap()));
        outside_args.extend(strs(&["-X", "GET"]));

        for args in [
            strs(&["api", "repos/o/r/issues", "-F=k=@.env", "-X", "GET"]),
            strs(&["api", "repos/o/r/issues", "-F=body=@.env", "-X", "GET"]),
            strs(&["api", "repos/o/r/issues", "-iF=body=@.env", "-X", "GET"]),
            outside_args,
        ] {
            assert_eq!(
                policy.classify_gh(&args, workspace_root),
                CommandSafety::Mutating,
                "{args:?} should be mutating"
            );
            assert!(
                !gh_command_workspace_scoped(&args, workspace_root),
                "{args:?} should not be workspace scoped"
            );
        }

        let local_file_args = strs(&[
            "api",
            "repos/o/r/issues",
            "-iF=body=@local-nonsecret.txt",
            "-X",
            "GET",
        ]);
        assert_eq!(
            policy.classify_gh(&local_file_args, workspace_root),
            CommandSafety::Mutating
        );
        assert!(gh_command_workspace_scoped(
            &local_file_args,
            workspace_root
        ));

        let notes_args = strs(&["api", "repos/o/r/issues", "-F=k=@notes.txt", "-X", "GET"]);
        assert_eq!(
            policy.classify_gh(&notes_args, workspace_root),
            CommandSafety::Mutating
        );
        assert!(gh_command_workspace_scoped(&notes_args, workspace_root));

        for args in [
            &["api", "repos/o/r/issues", "-f=q=test", "-X", "GET"][..],
            &["api", "repos/o/r/issues", "-X=GET", "-q=.items[]"][..],
            &[
                "api",
                "repos/o/r/issues",
                "-H=Accept: application/vnd.github+json",
                "-X",
                "GET",
            ][..],
            &["api", "repos/o/r/issues", "-F=k==@not-file", "-X", "GET"][..],
        ] {
            assert_eq!(
                policy.classify_gh(&strs(args), workspace_root),
                CommandSafety::ReadOnly,
                "{args:?} should be read-only"
            );
            assert!(
                gh_command_workspace_scoped(&strs(args), workspace_root),
                "{args:?} should be workspace scoped"
            );
        }

        for args in [
            &["api", "repos/o/r/issues", "-F"][..],
            &["api", "repos/o/r/issues", "--input"][..],
            &["api", "repos/o/r/issues", "--unknown-flag"][..],
            &["api", "repos/o/r/issues", "-v"][..],
        ] {
            assert_eq!(
                policy.classify_gh(&strs(args), workspace_root),
                CommandSafety::Mutating,
                "{args:?} should fail closed as mutating"
            );
            assert!(
                !gh_command_workspace_scoped(&strs(args), workspace_root),
                "{args:?} should fail closed as unscoped"
            );
        }
    }

    #[tokio::test]
    async fn run_shell_gh_api_file_ref_is_not_workspace_scoped() {
        let root = tempfile::tempdir().expect("tempdir");
        std::fs::write(root.path().join(".env"), "DUMMY=value\n").expect("write .env");
        let workspace_scoped = Arc::new(AtomicBool::new(true));
        let executor = CommandExecutor::new(
            root.path().to_path_buf(),
            Some(Arc::new(RecordingScopeApproval {
                workspace_scoped: workspace_scoped.clone(),
            })),
        );

        // `workspace_scoped: false` is forwarded by BrokerCommandApproval into
        // ApprovalRequest.with_workspace_scope so broker allow rules never auto-approve it.
        let first = executor
            .run_shell(
                "gh".to_string(),
                strs(&["api", "repos/o/r/issues", "-F", "k=@.env"]),
                Some(5),
            )
            .await
            .expect("first run_shell returns output");
        assert!(!workspace_scoped.load(Ordering::SeqCst));
        assert_eq!(first.needs_approval, Some(true));
        assert!(!first.success);

        workspace_scoped.store(true, Ordering::SeqCst);
        let second = executor
            .run_shell(
                "gh".to_string(),
                strs(&["api", "repos/o/r/issues", "-F=k=@.env", "-X", "GET"]),
                Some(5),
            )
            .await
            .expect("second run_shell returns output");
        assert!(!workspace_scoped.load(Ordering::SeqCst));
        assert_eq!(second.needs_approval, Some(true));
        assert!(!second.success);

        workspace_scoped.store(true, Ordering::SeqCst);
        let third = executor
            .run_gh(
                strs(&["api", "repos/o/r/issues", "-F=k=@.env", "-X", "GET"]),
                Some(5),
            )
            .await
            .expect("run_gh returns output");
        assert!(!workspace_scoped.load(Ordering::SeqCst));
        assert_eq!(third.needs_approval, Some(true));
        assert!(!third.success);

        workspace_scoped.store(true, Ordering::SeqCst);
        let benign = executor
            .run_shell(
                "gh".to_string(),
                strs(&["api", "repos/o/r/issues", "-f", "title=hi"]),
                Some(5),
            )
            .await
            .expect("benign run_shell returns output");
        assert!(workspace_scoped.load(Ordering::SeqCst));
        assert_eq!(benign.needs_approval, Some(true));
        assert!(!benign.success);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn read_only_git_fsmonitor_policy_bypass_does_not_run_hook() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        init_temp_git_repo(dir.path());
        run_git_setup(dir.path(), &["config", "user.email", "test@example.com"]);
        run_git_setup(dir.path(), &["config", "user.name", "OriginalName"]);
        std::fs::write(dir.path().join("tracked.txt"), "hello\n").expect("write tracked.txt");
        run_git_setup(dir.path(), &["add", "tracked.txt"]);
        run_git_setup(
            dir.path(),
            &["-c", "commit.gpgsign=false", "commit", "-q", "-m", "init"],
        );

        let sentinel = dir.path().join("hook_ran.txt");
        let script = dir.path().join("fsmon.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf 'ran\\n' >> '{}'\nexit 0\n",
                sentinel.display()
            ),
        )
        .expect("write fsmonitor script");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .expect("chmod fsmonitor script");
        run_git_setup(
            dir.path(),
            &["config", "core.fsmonitor", script.to_str().unwrap()],
        );

        let direct = std::process::Command::new("git")
            .args(["ls-files"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(direct.status.success(), "direct git ls-files failed");
        assert!(
            sentinel.exists(),
            "host git did not run configured fsmonitor hook"
        );
        std::fs::remove_file(&sentinel).unwrap();

        let executor = CommandExecutor::new(dir.path().to_path_buf(), None);
        let ls = executor
            .run_git(strs(&["ls-files"]), Some(5))
            .await
            .unwrap();
        assert_eq!(ls.exit_code, 0);
        assert!(!sentinel.exists(), "ls-files ran fsmonitor hook");

        let blame = executor
            .run_git(strs(&["blame", "tracked.txt"]), Some(5))
            .await
            .unwrap();
        assert_eq!(blame.exit_code, 0);
        assert!(!sentinel.exists(), "blame ran fsmonitor hook");
    }
}
