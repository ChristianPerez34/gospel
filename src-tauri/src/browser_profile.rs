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
//! (`/json/version`, `/json/list`, `PUT /json/new`), then read pages over a
//! CDP WebSocket (`Runtime.evaluate` for title/URL/text). Input (click/fill)
//! is the next step, not here.
//!
//! ponytail: `tokio-tungstenite` earned its place at the snapshot step;
//! everything else stays `reqwest` + `std::process`.

use rig::tool::{RegisteredTool, Tool, ToolContext, ToolExecutionError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use thiserror::Error;

use crate::shell_tools::{CommandApproval, CommandApprovalRequest, CommandRisk};

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const TEXT_CAP: usize = 32 * 1024;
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

// ---- CDP WebSocket: one connection, id-matched calls, events ignored ----

struct CdpConn {
    tx: tokio::sync::mpsc::UnboundedSender<String>,
    pending: Arc<Mutex<HashMap<u64, tokio::sync::oneshot::Sender<Value>>>>,
    next_id: AtomicU64,
}

async fn cdp_connect(ws_url: &str) -> Result<CdpConn, String> {
    use futures::{SinkExt, StreamExt};

    let (stream, _) = tokio_tungstenite::connect_async(ws_url)
        .await
        .map_err(|e| format!("Gospel browser WebSocket failed: {e}"))?;
    let (mut sink, mut reader) = stream.split();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        while let Some(text) = rx.recv().await {
            if sink
                .send(tokio_tungstenite::tungstenite::Message::text(text))
                .await
                .is_err()
            {
                break;
            }
        }
    });
    let pending: Arc<Mutex<HashMap<u64, tokio::sync::oneshot::Sender<Value>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let reader_pending = pending.clone();
    tokio::spawn(async move {
        while let Some(msg) = reader.next().await {
            let Ok(msg) = msg else { break };
            if msg.is_close() {
                break;
            }
            let Ok(text) = msg.into_text() else { continue };
            let Ok(value) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if let Some(id) = value.get("id").and_then(Value::as_u64) {
                if let Some(reply) = reader_pending
                    .lock()
                    .map_err(|_| ())
                    .ok()
                    .and_then(|mut guard| guard.remove(&id))
                {
                    let _ = reply.send(value);
                }
            }
        }
    });
    Ok(CdpConn {
        tx,
        pending,
        next_id: AtomicU64::new(1),
    })
}

impl CdpConn {
    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        self.pending
            .lock()
            .map_err(|_| "Gospel browser call state failed".to_string())?
            .insert(id, reply_tx);
        let request = json!({"id": id, "method": method, "params": params}).to_string();
        self.tx
            .send(request)
            .map_err(|_| "Gospel browser connection closed".to_string())?;
        let response = tokio::time::timeout(CALL_TIMEOUT, reply_rx)
            .await
            .map_err(|_| format!("Gospel browser did not answer {method}"))?
            .map_err(|_| "Gospel browser connection closed".to_string())?;
        if let Some(error) = response.get("error") {
            return Err(format!("Gospel browser refused {method}: {error}"));
        }
        response
            .get("result")
            .cloned()
            .ok_or_else(|| format!("Gospel browser gave no result for {method}"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProfileSnapshot {
    pub title: String,
    pub url: String,
    pub text: String,
    pub truncated: bool,
}

/// Read a page tab over the CDP WebSocket: title, URL, visible text.
/// `target_id` selects a `/json/list` page id; without one, the first page.
pub async fn snapshot_tab(port: u16, target_id: Option<&str>) -> Result<ProfileSnapshot, String> {
    let list = get_json(port, "/json/list").await?;
    let items = list.as_array().ok_or_else(|| {
        "Gospel browser returned an unexpected tab list".to_string()
    })?;
    let pages: Vec<&Value> = items
        .iter()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("page"))
        .collect();
    let tab = match target_id {
        Some(id) => pages
            .iter()
            .find(|item| item.get("id").and_then(Value::as_str) == Some(id))
            .ok_or_else(|| format!("no Gospel browser tab {id}"))?,
        None => pages
            .first()
            .ok_or_else(|| "Gospel browser has no open pages".to_string())?,
    };
    let ws_url = tab
        .get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .ok_or_else(|| "Gospel browser tab has no debugger URL".to_string())?;
    let conn = cdp_connect(ws_url).await?;
    let evaluated = conn
        .call(
            "Runtime.evaluate",
            json!({
                "expression": "({title: document.title, url: location.href, text: ((document.documentElement && document.documentElement.innerText) || '').slice(0, 20000)})",
                "returnByValue": true,
            }),
        )
        .await?;
    let value = evaluated
        .get("result")
        .and_then(|result| result.get("value"))
        .ok_or_else(|| "Gospel browser returned no page content".to_string())?;
    let text = value
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let (text, truncated) = if text.len() <= TEXT_CAP {
        (text, false)
    } else {
        let mut end = TEXT_CAP;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        (format!("{}…[truncated]", &text[..end]), true)
    };
    Ok(ProfileSnapshot {
        title: value
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        url: value
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        text,
        truncated,
    })
}

// ---- browser_profile_ensure (approval-gated launch) ----

#[derive(Debug, Deserialize)]
pub struct BrowserProfileEnsureArgs {}

#[derive(Clone)]
pub struct BrowserProfileEnsureTool {
    approval: Option<Arc<dyn CommandApproval>>,
}

impl std::fmt::Debug for BrowserProfileEnsureTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserProfileEnsureTool")
            .field(
                "approval",
                &self.approval.as_ref().map(|_| "<configured>"),
            )
            .finish()
    }
}

#[derive(Debug, Serialize)]
pub struct BrowserProfileEnsureOutput {
    pub success: bool,
    pub message: String,
    pub reason: Option<String>,
    pub needs_approval: Option<bool>,
    pub port: Option<u16>,
    pub pid: Option<u32>,
    pub browser: Option<String>,
    pub tabs: Vec<ProfileTab>,
}

impl Tool for BrowserProfileEnsureTool {
    const NAME: &'static str = "browser_profile_ensure";

    type Error = BrowserProfileError;
    type Args = BrowserProfileEnsureArgs;
    type Output = BrowserProfileEnsureOutput;

    fn description(&self) -> String {
        "Start Gospel's own managed browser profile if it is not running (headless; GOSPEL_BROWSER_HEADED=1 keeps a window for the one-time login). Requires approval — it spawns a browser as you.".to_string()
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
        let Some(approval) = self.approval.as_ref() else {
            return Ok(BrowserProfileEnsureOutput {
                success: false,
                message: "The browser launch was not approved.".to_string(),
                reason: Some("approval_denied".to_string()),
                needs_approval: Some(true),
                port: None,
                pid: None,
                browser: None,
                tabs: Vec::new(),
            });
        };
        if !approval
            .request_approval(CommandApprovalRequest {
                tool_name: Self::NAME,
                command_label: "browser start Gospel profile".to_string(),
                reason: "Launches headless Chrome against Gospel's own profile dir (never your everyday profile).".to_string(),
                risk: CommandRisk::Mutating,
                workspace_scoped: false,
            })
            .await
        {
            return Ok(BrowserProfileEnsureOutput {
                success: false,
                message: "The browser launch was not approved.".to_string(),
                reason: Some("approval_denied".to_string()),
                needs_approval: Some(true),
                port: None,
                pid: None,
                browser: None,
                tabs: Vec::new(),
            });
        }
        match ensure_running().await {
            Ok(state) => match probe_port(state.port).await {
                Ok((browser, tabs)) => Ok(BrowserProfileEnsureOutput {
                    success: true,
                    message: format!("Gospel browser running: {browser}, {} tabs.", tabs.len()),
                    reason: None,
                    needs_approval: None,
                    port: Some(state.port),
                    pid: Some(state.pid),
                    browser: Some(browser),
                    tabs,
                }),
                Err(error) => Ok(BrowserProfileEnsureOutput {
                    success: false,
                    message: error,
                    reason: Some("not_running".to_string()),
                    needs_approval: None,
                    port: None,
                    pid: None,
                    browser: None,
                    tabs: Vec::new(),
                }),
            },
            Err(error) => Ok(BrowserProfileEnsureOutput {
                success: false,
                message: error,
                reason: Some("launch_failed".to_string()),
                needs_approval: None,
                port: None,
                pid: None,
                browser: None,
                tabs: Vec::new(),
            }),
        }
    }
}

// ---- browser_profile_snapshot (read-only page read) ----

#[derive(Debug, Deserialize)]
pub struct BrowserProfileSnapshotArgs {
    pub target_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct BrowserProfileSnapshotTool;

#[derive(Debug, Serialize)]
pub struct BrowserProfileSnapshotOutput {
    pub success: bool,
    pub message: String,
    pub reason: Option<String>,
    pub title: Option<String>,
    pub url: Option<String>,
    pub text: Option<String>,
    pub truncated: bool,
}

impl Tool for BrowserProfileSnapshotTool {
    const NAME: &'static str = "browser_profile_snapshot";

    type Error = BrowserProfileError;
    type Args = BrowserProfileSnapshotArgs;
    type Output = BrowserProfileSnapshotOutput;

    fn description(&self) -> String {
        "Read a page from Gospel's managed browser profile (title, URL, visible text) over the CDP WebSocket. Read-only; needs browser_profile_ensure first.".to_string()
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "target_id": { "type": "string", "description": "Optional /json/list page id; defaults to the first open page." }
            },
            "required": []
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
        let Some(state) = read_state() else {
            return Ok(BrowserProfileSnapshotOutput {
                success: false,
                message: "Gospel browser profile has never started. Run browser_profile_ensure first."
                    .to_string(),
                reason: Some("not_running".to_string()),
                title: None,
                url: None,
                text: None,
                truncated: false,
            });
        };
        match snapshot_tab(state.port, args.target_id.as_deref()).await {
            Ok(snapshot) => Ok(BrowserProfileSnapshotOutput {
                success: true,
                message: format!("Read {}.", snapshot.url),
                reason: None,
                title: Some(snapshot.title),
                url: Some(snapshot.url),
                text: Some(snapshot.text),
                truncated: snapshot.truncated,
            }),
            Err(error) => Ok(BrowserProfileSnapshotOutput {
                success: false,
                message: error,
                reason: Some("snapshot_failed".to_string()),
                title: None,
                url: None,
                text: None,
                truncated: false,
            }),
        }
    }
}

/// Spike surface: a read-only probe, an approval-gated launcher, and a
/// read-only page read. Input (click/fill) is the next step.
pub fn build_browser_profile_tools(
    approval: Option<Arc<dyn CommandApproval>>,
) -> Vec<RegisteredTool> {
    vec![
        RegisteredTool::from_tool(create_browser_profile_status_tool()),
        RegisteredTool::from_tool(BrowserProfileEnsureTool {
            approval: approval.clone(),
        }),
        RegisteredTool::from_tool(BrowserProfileSnapshotTool),
    ]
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
    fn probe_and_open_against_mock_cdp() {        tokio::runtime::Runtime::new().unwrap().block_on(async {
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

    #[test]
    fn snapshot_reads_page_over_mock_websocket() {
        use futures::{SinkExt, StreamExt};

        tokio::runtime::Runtime::new().unwrap().block_on(async {
            // Mock CDP page socket: answers Runtime.evaluate with page content.
            let ws_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let ws_port = ws_listener.local_addr().unwrap().port();
            let ws_server = tokio::spawn(async move {
                let (connection, _) = ws_listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(connection)
                    .await
                    .expect("ws handshake");
                let msg = ws.next().await.expect("command").expect("text");
                let command: Value =
                    serde_json::from_str(&msg.into_text().expect("text")).expect("json");
                assert_eq!(command["method"], "Runtime.evaluate");
                let id = command["id"].clone();
                let reply = json!({
                    "id": id,
                    "result": {
                        "result": {
                            "type": "object",
                            "value": {
                                "title": "Example",
                                "url": "https://example.com/",
                                "text": "Hello"
                            }
                        }
                    }
                })
                .to_string();
                ws.send(tokio_tungstenite::tungstenite::Message::text(
                    reply,
                ))
                .await
                .expect("reply");
            });
            // Mock CDP HTTP: /json/list points at the mock socket.
            let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let http_port = http_listener.local_addr().unwrap().port();
            let http_server = tokio::spawn(async move {
                let (mut stream, _) = http_listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0; 4096];
                loop {
                    let count = stream.read(&mut buffer).await.unwrap();
                    request.extend_from_slice(&buffer[..count]);
                    if request.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let body = json!([{
                    "id": "TAB1", "type": "page", "title": "Example",
                    "url": "https://example.com/",
                    "webSocketDebuggerUrl": format!("ws://127.0.0.1:{ws_port}/devtools/page/TAB1"),
                }])
                .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
                stream.shutdown().await.unwrap();
            });
            let snapshot = snapshot_tab(http_port, None).await.expect("snapshot");
            assert_eq!(snapshot.title, "Example");
            assert_eq!(snapshot.url, "https://example.com/");
            assert_eq!(snapshot.text, "Hello");
            assert!(!snapshot.truncated);
            http_server.await.unwrap();
            ws_server.await.unwrap();
        });
    }

    #[tokio::test]
    async fn ensure_without_approval_denies_before_launching() {
        use rig::tool::Tool as _;

        let tool = BrowserProfileEnsureTool { approval: None };
        let output = tool
            .call(
                &mut rig::tool::ToolContext::default(),
                BrowserProfileEnsureArgs {},
            )
            .await
            .expect("in-band denial");
        assert!(!output.success);
        assert_eq!(output.reason.as_deref(), Some("approval_denied"));
    }
}
