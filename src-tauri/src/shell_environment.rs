use futures::channel::oneshot;
use futures::future::Shared;
use std::ffi::{OsStr, OsString};
use std::sync::OnceLock;
use tokio::process::Command;

#[cfg(unix)]
use {
    futures::FutureExt,
    std::os::unix::ffi::OsStringExt,
    std::path::{Path, PathBuf},
    std::time::Duration,
};

// The shell runs on its own thread so even synchronous tool lookups can wait
// without depending on a free Tauri runtime worker. Never change global PATH
// once other threads may be reading the environment.
static LOGIN_PATH: OnceLock<Shared<oneshot::Receiver<Option<OsString>>>> = OnceLock::new();

#[cfg(unix)]
pub fn initialize() {
    LOGIN_PATH.get_or_init(|| {
        let (send, receive) = oneshot::channel();
        if let Err(error) = std::thread::Builder::new().spawn(move || {
            let _ = send.send(recover_path());
        }) {
            eprintln!("Warning: could not start shell PATH lookup: {error}");
        }
        receive.shared()
    });
}

/// Await before the first PATH-dependent operation on an async worker.
pub async fn ready() {
    if let Some(path) = LOGIN_PATH.get().filter(|path| path.peek().is_none()) {
        let _ = path.clone().await;
    }
}

pub fn recovered_path() -> Option<&'static OsStr> {
    let path = LOGIN_PATH.get()?;
    if path.peek().is_none() {
        futures::executor::block_on(ready());
    }
    path.peek()?.as_ref().ok()?.as_deref()
}

pub fn path() -> Option<OsString> {
    recovered_path()
        .map(OsStr::to_owned)
        .or_else(|| std::env::var_os("PATH"))
}

pub fn command(program: impl AsRef<OsStr>) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    if let Some(path) = recovered_path() {
        command.env("PATH", path);
    }
    command
}

pub fn tokio_command(program: impl AsRef<OsStr>) -> Command {
    Command::from(command(program))
}

#[cfg(unix)]
fn recover_path() -> Option<OsString> {
    let default_shell = if cfg!(target_os = "macos") {
        "/bin/zsh"
    } else {
        "/bin/sh"
    };
    let shell = std::env::var_os("SHELL")
        .filter(|shell| Path::new(shell).is_absolute())
        .unwrap_or_else(|| default_shell.into());
    let mut command = Command::new(shell);
    // Interactive login mode loads both profile and rc paths (Homebrew, Bun, nvm).
    // Disable job control (+m) so interactive shells in background process groups
    // are not suspended by SIGTTIN/SIGTTOU on terminal-attached runs.
    command
        .args(["+m", "-ilc", "printf '\\0GOSPEL_PATH\\0%s\\0' \"$PATH\""])
        .current_dir(
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .or_else(dirs::home_dir)
                .unwrap_or_else(|| "/".into()),
        );

    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())
        .and_then(|runtime| runtime.block_on(read_path(command, Duration::from_secs(5))));

    result
        .inspect_err(|error| {
            eprintln!("Warning: could not recover shell PATH; keeping inherited PATH: {error}")
        })
        .ok()
}

#[cfg(unix)]
async fn read_path(command: Command, timeout: Duration) -> Result<OsString, String> {
    // Background jobs can keep pipes open even after the shell exits.
    let output = tokio::time::timeout(
        timeout + Duration::from_secs(1),
        crate::subprocess_output::run_with_bounded_output(
            "login shell PATH",
            command,
            timeout,
            64 * 1024,
            1024,
        ),
    )
    .await
    .map_err(|_| "login shell timed out".to_string())?
    .map_err(|error| error.to_string())?;
    if output.timed_out {
        return Err("login shell timed out".into());
    }
    if !output.status.success() || output.stdout_truncated {
        return Err("login shell failed or exceeded its output limit".into());
    }

    // Shell startup files may print banners; only accept the marked PATH field.
    let path = output
        .stdout
        .split(|byte| *byte == 0)
        .skip_while(|field| *field != b"GOSPEL_PATH")
        .nth(1)
        .filter(|path| !path.is_empty())
        .ok_or("login shell did not report a non-empty PATH")?;
    Ok(OsString::from_vec(path.to_vec()))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[cfg(target_os = "macos")]
    use std::os::unix::fs::PermissionsExt;
    #[cfg(target_os = "macos")]
    use std::process::Command as StdCommand;

    #[tokio::test]
    #[cfg(target_os = "macos")]
    async fn startup_recovers_tools_from_login_and_interactive_shell_config() {
        if std::env::var_os("GOSPEL_PATH_TEST_CHILD").is_some() {
            let inherited = std::env::var_os("PATH");
            initialize();
            if std::env::var_os("SHELL").unwrap() == "/bin/false" {
                ready().await;
                assert_eq!(recovered_path(), None);
                assert_eq!(path(), inherited);
                assert!(command("sh")
                    .args(["-c", "exit 0"])
                    .status()
                    .unwrap()
                    .success());
                return;
            }
            // An early probe must yield, and cancelling it must not cancel
            // discovery for the next consumer. Only then let the shell return.
            assert!(crate::acp::probe_auth_status("devin")
                .now_or_never()
                .is_none());
            let home = PathBuf::from(std::env::var_os("HOME").unwrap());
            std::fs::write(home.join("continue"), "").unwrap();
            ready().await;
            let node = home.join("node bin/node");
            assert_eq!(crate::mcp::resolve_executable("node"), Some(node.clone()));
            assert_eq!(
                crate::acp::resolve_cli_binary(
                    "GOSPEL_PATH_TEST_OVERRIDE",
                    "node",
                    "node.exe",
                    &[]
                ),
                Some(node.clone())
            );
            let config = crate::acp::client::agent_config(&node, &[], &[]);
            assert_eq!(
                OsStr::new(&config.environment()["PATH"]),
                recovered_path().unwrap()
            );
            for tool in ["bun", "node"] {
                let output = command(tool).arg("--version").output().unwrap();
                assert!(output.status.success());
                assert_eq!(output.stdout, b"fixture-version\n");
            }
            let mut env = tokio_command("/usr/bin/env").into_std();
            assert_eq!(
                env.arg("node").output().unwrap().stdout,
                b"fixture-version\n"
            );
            assert_eq!(std::env::var_os("PATH"), inherited);
            return;
        }

        let home = tempfile::tempdir().unwrap();
        for (config, tool) in [(".zprofile", "node"), (".zshrc", "bun")] {
            let bin = home.path().join(format!("{tool} bin"));
            std::fs::create_dir(&bin).unwrap();
            let program = bin.join(tool);
            std::fs::write(&program, "#!/bin/sh\nprintf 'fixture-version\\n'\n").unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::write(
                home.path().join(config),
                format!(
                    "until [[ -f \"$HOME/continue\" ]]; do /bin/sleep 0.01; done\nexport PATH=\"{}:$PATH\"\nprintf 'startup noise\\n'\n",
                    bin.display()
                ),
            )
            .unwrap();
        }

        // A child process isolates the one-time lookup from parallel tests.
        let mut child = StdCommand::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "shell_environment::tests::startup_recovers_tools_from_login_and_interactive_shell_config",
                "--nocapture",
            ])
            .env("GOSPEL_PATH_TEST_CHILD", "1")
            .env_remove("GOSPEL_PATH_TEST_OVERRIDE")
            .env("HOME", home.path())
            .env("ZDOTDIR", home.path())
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
        for shell in ["/bin/zsh", "/bin/false"] {
            let output = child.env("SHELL", shell).output().unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[tokio::test]
    async fn rejects_failed_empty_missing_and_truncated_shell_output() {
        for script in [
            "printf '\\0GOSPEL_PATH\\0/bin\\0'; exit 1",
            "printf '\\0GOSPEL_PATH\\0\\0'",
            "printf 'just a banner'",
            "printf '\\0GOSPEL_PATH\\0/bin\\0'; /usr/bin/yes x | /usr/bin/head -c 70000",
        ] {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script]);
            assert!(read_path(command, Duration::from_secs(2)).await.is_err());
        }
    }

    #[tokio::test]
    async fn preserves_path_bytes_and_ignores_banners() {
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            "printf 'banner\\n\\0GOSPEL_PATH\\0/has spaces:/non-utf8-\\377\\0trailer'",
        ]);
        let path = read_path(command, Duration::from_secs(2)).await.unwrap();
        assert_eq!(path.into_vec(), b"/has spaces:/non-utf8-\xff");
    }

    #[tokio::test]
    async fn shell_startup_has_a_timeout() {
        for script in ["sleep 10", "sleep 2 &"] {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script]);
            let started = std::time::Instant::now();
            let error = read_path(command, Duration::from_millis(100))
                .await
                .unwrap_err();
            assert_eq!(error, "login shell timed out");
            assert!(started.elapsed() < Duration::from_secs(2));
        }
    }
}
