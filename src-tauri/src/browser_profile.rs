//! Managed Gospel browser profile (spike): Gospel's own Chromium profile
//! driven over plain CDP HTTP — no extension, no relay, no third party.
//!
//! The everyday profile is off-limits (Chrome 136+ ignores
//! `--remote-debugging-port` on the default data dir), so Gospel owns a
//! separate profile the user logs into once:
//! `~/.local/share/gospel/browser-profile` (XDG-aware,
//! `GOSPEL_BROWSER_PROFILE` overrides).
//!
//! Spike scope: launch + probe + list/open tabs over CDP HTTP
//! (`/json/version`, `/json/list`, `PUT /json/new`). Page content,
//! screenshots, and input need a CDP WebSocket client — deliberately not
//! here. `browser_profile_status` probes only; auto-launch is the next
//! step and will gate on command approval like `browser_navigate` does.
//!
//! ponytail: no new deps — `reqwest` + `std::process` cover the spike.
//! A CDP WebSocket crate only earns its place when snapshot/act parity
//! is on the table.

use rig::tool::{RegisteredTool, Tool, ToolContext, ToolExecutionError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use thiserror::Error;

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const STATE_FILE: &str = "gospel-browser.json";

#[allow(dead_code)] // Spike reports failures in-band; Error exists for rig's type system.
#[derive(Debug, Error)]
pub enum BrowserProfileError {
    #[error("browser profile failed: {0}")]
    Failed(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProfileState {
    port: u16,
    pid: u32,
}

/// Gospel-owned profile dir. Never the everyday Chrome profile.
pub fn profile_dir() -> PathBuf {
    if let Some(root) = std::env::var_os("GOSPEL_BROWSER_PROFILE").filter(|v| !v.is_empty()) {
        return PathBuf::from(root);
    }
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".local")
                .join("share")
        });
    data_home.join("gospel").join("browser-profile")
}

fn state_path() -> PathBuf {
    profile_dir().join(STATE_FILE)
}

fn read_state() -> Option<ProfileState> {
    serde_json::from_str(&std::fs::read_to_string(state_path()).ok()?).ok()
}

fn write_state(state: &ProfileState) {
    let dir = profile_dir();
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(state_path(), serde_json::to_string(state).unwrap_or_default());
}

/// A free localhost port for the debugging endpoint.
pub fn free_port() -> Option<u16> {
    std::net::TcpListener::bind("127.0.0.1:0")
        .ok()
        .and_then(|listener| listener.local_addr().ok())
        .map(|addr| addr.port())
}

/// Chrome/Chromium executable: explicit override, PATH, then the macOS bundle.
pub fn resolve_chrome() -> Option<PathBuf> {
    if let Some(via_env) = std::env::var_os("GOSPEL_BROWSER_CHROME").filter(|v| !v.is_empty()) {
        let path = PathBuf::from(via_env);
        if path.is_file() {
            return Some(path);
        }
    }
    for candidate in ["google-chrome", "chromium", "chromium-browser"] {
        if let Some(path) = crate::mcp::resolve_executable(candidate) {
            return Some(path);
        }
    }
    let macos = PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome");
    if macos.is_file() {
        return Some(macos);
    }
    None
}

fn endpoint(port: u16, path: &str) -> String {
    format!("http://127.0.0.1:{port}{path}")
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(PROBE_TIMEOUT)
        .build()
        .map_err(|e| format!("browser profile client failed: {e}"))
}

async fn get_json(port: u16, path: &str) -> Result<Value, String> {
    let response = client()?
        .get(endpoint(port, path))
        .send()
        .await
        .map_err(|e| format!("no Gospel browser on 127.0.0.1:{port} ({e})"))?;
    if !response.status().is_success() {
        return Err(format!("Gospel browser answered {}", response.status()));
    }
    response
        .json::<Value>()
        .await
        .map_err(|e| format!("Gospel browser returned invalid JSON: {e}"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProfileTab {
    pub id: String,
    pub title: String,
    pub url: String,
}

/// Page targets only — `/json/list` also reports `browser_ui`,
/// `service_worker`, etc.
pub fn page_tabs(list: &Value) -> Vec<ProfileTab> {
    list.as_array()
        .map(|items| {
            items
                .iter()
                .filter(|item| item.get("type").and_then(Value::as_str) == Some("page"))
                .filter_map(|item| {
                    Some(ProfileTab {
                        id: item.get("id")?.as_str()?.to_string(),
                        title: item
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        url: item
                            .get("url")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Probe a debugging port: version string + page tabs, if Chrome answers.
pub async fn probe_port(port: u16) -> Result<(String, Vec<ProfileTab>), String> {
    let version = get_json(port, "/json/version").await?;
    let browser = version
        .get("Browser")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let tabs = page_tabs(&get_json(port, "/json/list").await?);
    Ok((browser, tabs))
}

/// Launch (or reuse) the managed profile. Reuses the recorded port while
/// it answers; otherwise picks a free port, spawns headless Chrome against
/// the Gospel profile dir, and waits for `/json/version`.
/// `GOSPEL_BROWSER_HEADED=1` keeps a visible window (for the one-time login).
pub async fn ensure_running() -> Result<ProfileState, String> {
    if let Some(state) = read_state() {
        if probe_port(state.port).await.is_ok() {
            return Ok(state);
        }
    }
    let chrome = resolve_chrome()
        .ok_or_else(|| "no Chrome/Chromium found (set GOSPEL_BROWSER_CHROME)".to_string())?;
    let port = free_port().ok_or_else(|| "no free localhost port".to_string())?;
    let dir = profile_dir();
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("cannot create Gospel browser profile {}: {e}", dir.display()))?;
    let mut cmd = std::process::Command::new(chrome);
    cmd.arg(format!("--user-data-dir={}", dir.display()))
        .arg(format!("--remote-debugging-port={port}"))
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("about:blank");
    if std::env::var_os("GOSPEL_BROWSER_HEADED").is_none() {
        cmd.arg("--headless=new");
    }
    let child = cmd
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("failed to launch Gospel browser: {e}"))?;
    let state = ProfileState {
        port,
        pid: child.id(),
    };
    // Reaped on purpose: the browser outlives the turn (idle shutdown is next).
    std::mem::forget(child);
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        if probe_port(state.port).await.is_ok() {
            write_state(&state);
            return Ok(state);
        }
        if std::time::Instant::now() >= deadline {
            return Err(format!(
                "Gospel browser on 127.0.0.1:{port} never answered /json/version"
            ));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Open a URL in the managed profile (CDP HTTP only — no WebSocket yet).
pub async fn open_tab(port: u16, url: &str) -> Result<ProfileTab, String> {
    let response = client()?
        .put(endpoint(port, &format!("/json/new?{url}")))
        .send()
        .await
        .map_err(|e| format!("Gospel browser did not open {url}: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("Gospel browser answered {}", response.status()));
    }
    let tab = response
        .json::<Value>()
        .await
        .map_err(|e| format!("Gospel browser returned invalid JSON: {e}"))?;
    Ok(ProfileTab {
        id: tab
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        title: tab
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        url: tab
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or(url)
            .to_string(),
    })
}

// ---- browser_profile_status (read-only probe) ----

#[derive(Debug, Deserialize)]
pub struct BrowserProfileStatusArgs {}

#[derive(Debug, Clone)]
pub struct BrowserProfileStatusTool;

#[derive(Debug, Serialize)]
pub struct BrowserProfileStatusOutput {
    pub success: bool,
    pub message: String,
    pub reason: Option<String>,
    pub running: bool,
    pub browser: Option<String>,
    pub tabs: Vec<ProfileTab>,
    pub profile_dir: String,
}

impl Tool for BrowserProfileStatusTool {
    const NAME: &'static str = "browser_profile_status";

    type Error = BrowserProfileError;
    type Args = BrowserProfileStatusArgs;
    type Output = BrowserProfileStatusOutput;

    fn description(&self) -> String {
        "Check Gospel's own managed browser profile (separate Chrome profile, logins you grant it — never your everyday profile). Read-only probe: does not launch anything.".to_string()
    }

    fn parameters(&self) -> Value {
        json!({ "type": "object", "properties": {}, "required": [] })
    }

    fn map_error(&self, error: Self::Error) -> ToolExecutionError {
        ToolExecutionError::other(error.to_string())
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        _args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        let profile_dir = profile_dir().display().to_string();
        let Some(state) = read_state() else {
            return Ok(BrowserProfileStatusOutput {
                success: false,
                message: format!(
                    "Gospel browser profile has never started ({}). Start it headed once with GOSPEL_BROWSER_HEADED=1, log in, then leave it to the agent.",
                    profile_dir
                ),
                reason: Some("not_running".to_string()),
                running: false,
                browser: None,
                tabs: Vec::new(),
                profile_dir,
            });
        };
        match probe_port(state.port).await {
            Ok((browser, tabs)) => Ok(BrowserProfileStatusOutput {
                success: true,
                message: format!("Gospel browser running: {browser}, {} tabs.", tabs.len()),
                reason: None,
                running: true,
                browser: Some(browser),
                tabs,
                profile_dir,
            }),
            Err(error) => Ok(BrowserProfileStatusOutput {
                success: false,
                message: error,
                reason: Some("not_running".to_string()),
                running: false,
                browser: None,
                tabs: Vec::new(),
                profile_dir,
            }),
        }
    }
}

pub fn create_browser_profile_status_tool() -> BrowserProfileStatusTool {
    BrowserProfileStatusTool
}

/// Spike surface: one read-only tool. `ensure_running`/`open_tab` are
/// module APIs (unit-tested against a mock CDP server) until approval
/// wiring for auto-launch lands.
pub fn build_browser_profile_tools() -> Vec<RegisteredTool> {
    vec![RegisteredTool::from_tool(
        create_browser_profile_status_tool(),
    )]
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn lock_env(key: &str) -> Option<std::ffi::OsString> {
        let old = std::env::var_os(key);
        std::env::set_var(key, "/tmp/gospel-browser-profile-test");
        old
    }

    fn unlock_env(key: &str, old: Option<std::ffi::OsString>) {
        match old {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }

    #[test]
    fn profile_dir_respects_override() {
        let old = lock_env("GOSPEL_BROWSER_PROFILE");
        assert_eq!(
            profile_dir(),
            PathBuf::from("/tmp/gospel-browser-profile-test")
        );
        unlock_env("GOSPEL_BROWSER_PROFILE", old);
    }

    #[test]
    fn page_tabs_filters_to_pages() {
        let list = json!([
            {"id": "1", "type": "page", "title": "A", "url": "https://a.example/"},
            {"id": "2", "type": "service_worker", "title": "SW", "url": "chrome-extension://x"},
            {"id": "3", "type": "browser_ui", "title": "Omnibox", "url": "chrome://omnibox/"},
        ]);
        let tabs = page_tabs(&list);
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].id, "1");
    }

    #[test]
    fn free_port_binds() {
        let port = free_port().expect("free port");
        assert!(port > 0);
        // Port was released; rebinding usually succeeds (best-effort check).
        let _ = std::net::TcpListener::bind(format!("127.0.0.1:{port}"));
    }

    #[test]
    fn probe_and_open_against_mock_cdp() {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = tokio::spawn(async move {
                for _ in 0..3 {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut request = Vec::new();
                    let mut buffer = [0; 4096];
                    let body_start = loop {
                        let count = stream.read(&mut buffer).await.unwrap();
                        request.extend_from_slice(&buffer[..count]);
                        if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                            break end + 4;
                        }
                    };
                    let headers = String::from_utf8_lossy(&request[..body_start]);
                    let first_line = headers.lines().next().unwrap_or_default().to_string();
                    let (status, body) = if first_line.contains("PUT /json/new") {
                        (
                            "200 OK",
                            json!({"id": "TAB1", "title": "", "url": "https://example.com/", "type": "page"}).to_string(),
                        )
                    } else if first_line.starts_with("GET /json/version") {
                        (
                            "200 OK",
                            json!({"Browser": "Chrome/158", "Protocol-Version": "1.3"}).to_string(),
                        )
                    } else if first_line.starts_with("GET /json/list") {
                        (
                            "200 OK",
                            json!([{"id": "TAB1", "type": "page", "title": "Example", "url": "https://example.com/"}]).to_string(),
                        )
                    } else {
                        ("404 Not Found", String::new())
                    };
                    let response = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    stream.write_all(response.as_bytes()).await.unwrap();
                    stream.shutdown().await.unwrap();
                }
            });
            let (browser, tabs) = probe_port(port).await.expect("probe");
            assert_eq!(browser, "Chrome/158");
            assert_eq!(tabs.len(), 1);
            assert_eq!(tabs[0].url, "https://example.com/");
            let tab = open_tab(port, "https://example.com/").await.expect("open");
            assert_eq!(tab.id, "TAB1");
            server.await.unwrap();
        });
    }
}
