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
use crate::text_utils::truncate_text_bytes;

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const NAVIGATION_COMMIT_TIMEOUT: Duration = Duration::from_secs(10);
const TEXT_CAP: usize = 32 * 1024;
const STATE_FILE: &str = "gospel-browser.json";
static ENSURE_RUNNING_LOCK: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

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
    let _ = std::fs::write(
        state_path(),
        serde_json::to_string(state).unwrap_or_default(),
    );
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

fn encode_cdp_new_url(url: &str) -> String {
    let mut encoded = String::new();
    for &byte in url.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'/' | b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn valid_page_url(url: &str) -> bool {
    reqwest::Url::parse(url)
        .map(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
        .unwrap_or(false)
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
    let _guard = ENSURE_RUNNING_LOCK.lock().await;
    if let Some(state) = read_state() {
        if probe_port(state.port).await.is_ok() {
            return Ok(state);
        }
    }
    crate::shell_environment::ready().await;
    let chrome = resolve_chrome()
        .ok_or_else(|| "no Chrome/Chromium found (set GOSPEL_BROWSER_CHROME)".to_string())?;
    let port = free_port().ok_or_else(|| "no free localhost port".to_string())?;
    let dir = profile_dir();
    std::fs::create_dir_all(&dir).map_err(|e| {
        format!(
            "cannot create Gospel browser profile {}: {e}",
            dir.display()
        )
    })?;
    let mut cmd = crate::shell_environment::command(chrome);
    cmd.arg(format!("--user-data-dir={}", dir.display()))
        .arg(format!("--remote-debugging-port={port}"))
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("about:blank");
    if std::env::var_os("GOSPEL_BROWSER_HEADED").is_none() {
        cmd.arg("--headless=new");
    }
    let mut child = cmd
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("failed to launch Gospel browser: {e}"))?;
    let state = ProfileState {
        port,
        pid: child.id(),
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        if probe_port(state.port).await.is_ok() {
            write_state(&state);
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return Ok(state);
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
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
        .put(endpoint(
            port,
            &format!("/json/new?{}", encode_cdp_new_url(url)),
        ))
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

fn navigation_pending(expected_url: &str, actual_url: &str) -> bool {
    !expected_url.is_empty() && expected_url != "about:blank" && actual_url == "about:blank"
}

/// Read a page tab over the CDP WebSocket: title, URL, visible text.
/// `target_id` selects a `/json/list` page id; without one, the first page.
pub async fn snapshot_tab(port: u16, target_id: Option<&str>) -> Result<ProfileSnapshot, String> {
    let list = get_json(port, "/json/list").await?;
    let items = list
        .as_array()
        .ok_or_else(|| "Gospel browser returned an unexpected tab list".to_string())?;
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
    let expected_url = tab
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let ws_url = tab
        .get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .ok_or_else(|| "Gospel browser tab has no debugger URL".to_string())?;
    let conn = cdp_connect(ws_url).await?;
    let deadline = std::time::Instant::now() + NAVIGATION_COMMIT_TIMEOUT;
    loop {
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
        let (text, truncated) = truncate_text_bytes(&text, TEXT_CAP);
        let snapshot = ProfileSnapshot {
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
        };
        if !navigation_pending(&expected_url, &snapshot.url) {
            return Ok(snapshot);
        }
        if std::time::Instant::now() >= deadline {
            return Err("Gospel browser tab never left about:blank".to_string());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

// ---- browser_profile_ensure (approval-gated launch) ----

#[derive(Debug, Deserialize)]
pub struct BrowserProfileEnsureArgs {
    pub url: Option<String>,
}

#[derive(Clone)]
pub struct BrowserProfileEnsureTool {
    approval: Option<Arc<dyn CommandApproval>>,
}

impl std::fmt::Debug for BrowserProfileEnsureTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserProfileEnsureTool")
            .field("approval", &self.approval.as_ref().map(|_| "<configured>"))
            .finish()
    }
}

#[derive(Debug, Default, Serialize)]
pub struct BrowserProfileEnsureOutput {
    pub success: bool,
    pub message: String,
    pub reason: Option<String>,
    pub needs_approval: Option<bool>,
    pub port: Option<u16>,
    pub pid: Option<u32>,
    pub browser: Option<String>,
    pub opened: Option<ProfileTab>,
    pub tabs: Vec<ProfileTab>,
}

impl Tool for BrowserProfileEnsureTool {
    const NAME: &'static str = "browser_profile_ensure";

    type Error = BrowserProfileError;
    type Args = BrowserProfileEnsureArgs;
    type Output = BrowserProfileEnsureOutput;

    fn description(&self) -> String {
        "Start Gospel's own managed browser profile if it is not running, optionally opening an http(s) page (headless; GOSPEL_BROWSER_HEADED=1 keeps a window for the one-time login). Requires approval — it spawns or drives a browser as you.".to_string()
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "Optional http(s) URL to open in a new managed-profile tab." }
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
        let url = args
            .url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty());
        if let Some(url) = url {
            if !valid_page_url(url) {
                return Ok(BrowserProfileEnsureOutput {
                    message: "url must start with http:// or https://.".to_string(),
                    reason: Some("invalid_args".to_string()),
                    ..Default::default()
                });
            }
        }
        let Some(approval) = self.approval.as_ref() else {
            return Ok(BrowserProfileEnsureOutput {
                message: "The browser launch was not approved.".to_string(),
                reason: Some("approval_denied".to_string()),
                needs_approval: Some(true),
                ..Default::default()
            });
        };
        let label = match url {
            Some(url) => {
                let redacted_url = crate::trace::redacted_text(url);
                format!("browser start Gospel profile and open {redacted_url}")
            }
            None => "browser start Gospel profile".to_string(),
        };
        if !approval
            .request_approval(CommandApprovalRequest {
                tool_name: Self::NAME,
                command_label: label,
                reason: "Launches or drives Chrome against Gospel's own profile dir (never your everyday profile).".to_string(),
                risk: CommandRisk::Mutating,
                workspace_scoped: false,
            })
            .await
        {
            return Ok(BrowserProfileEnsureOutput {
                message: "The browser launch was not approved.".to_string(),
                reason: Some("approval_denied".to_string()),
                needs_approval: Some(true),
                ..Default::default()
            });
        }
        match ensure_running().await {
            Ok(state) => {
                let opened = match url {
                    Some(url) => match open_tab(state.port, url).await {
                        Ok(tab) => Some(tab),
                        Err(error) => {
                            return Ok(BrowserProfileEnsureOutput {
                                message: error,
                                reason: Some("open_failed".to_string()),
                                port: Some(state.port),
                                pid: Some(state.pid),
                                ..Default::default()
                            })
                        }
                    },
                    None => None,
                };
                match probe_port(state.port).await {
                    Ok((browser, tabs)) => Ok(BrowserProfileEnsureOutput {
                        success: true,
                        message: format!("Gospel browser running: {browser}, {} tabs.", tabs.len()),
                        port: Some(state.port),
                        pid: Some(state.pid),
                        browser: Some(browser),
                        opened,
                        tabs,
                        ..Default::default()
                    }),
                    Err(error) => Ok(BrowserProfileEnsureOutput {
                        message: error,
                        reason: Some("not_running".to_string()),
                        ..Default::default()
                    }),
                }
            }
            Err(error) => Ok(BrowserProfileEnsureOutput {
                message: error,
                reason: Some("launch_failed".to_string()),
                ..Default::default()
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
                message:
                    "Gospel browser profile has never started. Run browser_profile_ensure first."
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

/// Spike surface: a read-only probe, an approval-gated launcher/navigation
/// surface, and a read-only page read. Input (click/fill) is the next step.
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

    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap()
    }

    fn lock_env(key: &str, value: &std::path::Path) -> Option<std::ffi::OsString> {
        let old = std::env::var_os(key);
        std::env::set_var(key, value);
        old
    }

    fn unlock_env(key: &str, old: Option<std::ffi::OsString>) {
        match old {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }

    async fn read_request_line(stream: &mut tokio::net::TcpStream) -> String {
        let mut request = Vec::new();
        let mut buffer = [0; 4096];
        let body_start = loop {
            let count = stream.read(&mut buffer).await.unwrap();
            request.extend_from_slice(&buffer[..count]);
            if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                break end + 4;
            }
        };
        String::from_utf8_lossy(&request[..body_start])
            .lines()
            .next()
            .unwrap_or_default()
            .to_string()
    }

    async fn write_json_response(stream: &mut tokio::net::TcpStream, status: &str, body: String) {
        let response = format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
        stream.shutdown().await.unwrap();
    }

    struct YesApproval {
        requests: Arc<Mutex<Vec<CommandApprovalRequest>>>,
    }

    impl CommandApproval for YesApproval {
        fn request_approval<'a>(
            &'a self,
            request: CommandApprovalRequest,
        ) -> crate::shell_tools::CommandApprovalFuture<'a> {
            self.requests.lock().unwrap().push(request);
            Box::pin(async { true })
        }
    }

    #[test]
    fn profile_dir_respects_override() {
        let _guard = env_lock();
        let temp = tempfile::tempdir().unwrap();
        let old = lock_env("GOSPEL_BROWSER_PROFILE", temp.path());
        assert_eq!(profile_dir(), temp.path());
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
                    let first_line = read_request_line(&mut stream).await;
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
                    write_json_response(&mut stream, status, body).await;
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
                let blank_reply = json!({
                    "id": id,
                    "result": {
                        "result": {
                            "type": "object",
                            "value": {"title": "", "url": "about:blank", "text": ""}
                        }
                    }
                })
                .to_string();
                ws.send(tokio_tungstenite::tungstenite::Message::text(blank_reply))
                    .await
                    .expect("blank reply");
                if let Ok(Some(Ok(msg))) =
                    tokio::time::timeout(Duration::from_secs(2), ws.next()).await
                {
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
                    ws.send(tokio_tungstenite::tungstenite::Message::text(reply))
                        .await
                        .expect("reply");
                }
            });
            // Mock CDP HTTP: /json/list points at the mock socket.
            let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let http_port = http_listener.local_addr().unwrap().port();
            let http_server = tokio::spawn(async move {
                let (mut stream, _) = http_listener.accept().await.unwrap();
                let first_line = read_request_line(&mut stream).await;
                assert!(first_line.starts_with("GET /json/list"));
                let body = json!([{
                    "id": "TAB1", "type": "page", "title": "Example",
                    "url": "https://example.com/",
                    "webSocketDebuggerUrl": format!("ws://127.0.0.1:{ws_port}/devtools/page/TAB1"),
                }])
                .to_string();
                write_json_response(&mut stream, "200 OK", body).await;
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

    #[test]
    fn cdp_new_url_encodes_query_delimiters() {
        assert_eq!(
            encode_cdp_new_url("https://example.com/search?q=a b&x=#fragment"),
            "https://example.com/search%3Fq%3Da%20b%26x%3D%23fragment"
        );
    }

    #[test]
    fn page_urls_are_http_or_https() {
        assert!(valid_page_url("https://example.com/"));
        assert!(valid_page_url("http://127.0.0.1:3000/"));
        assert!(!valid_page_url("file:///etc/passwd"));
        assert!(!valid_page_url("javascript:alert(1)"));
    }

    #[test]
    fn ensure_with_url_opens_tab_against_mock_cdp() {
        use rig::tool::Tool as _;

        let _guard = env_lock();
        let temp = tempfile::tempdir().unwrap();
        let old = lock_env("GOSPEL_BROWSER_PROFILE", temp.path());
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            write_state(&ProfileState {
                port,
                pid: std::process::id(),
            });
            let server = tokio::spawn(async move {
                let mut opened = false;
                for _ in 0..5 {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let first_line = read_request_line(&mut stream).await;
                    let (status, body) = if first_line.starts_with("GET /json/version") {
                        (
                            "200 OK",
                            json!({"Browser": "Chrome/158", "Protocol-Version": "1.3"}).to_string(),
                        )
                    } else if first_line.starts_with("PUT /json/new") {
                        opened = true;
                        (
                            "200 OK",
                            json!({"id": "TAB1", "title": "", "url": "https://example.com/", "type": "page"}).to_string(),
                        )
                    } else if first_line.starts_with("GET /json/list") {
                        let tabs = if opened {
                            json!([{"id": "TAB1", "type": "page", "title": "Example", "url": "https://example.com/"}])
                        } else {
                            json!([])
                        };
                        ("200 OK", tabs.to_string())
                    } else {
                        ("404 Not Found", String::new())
                    };
                    write_json_response(&mut stream, status, body).await;
                }
            });
            let requests = Arc::new(Mutex::new(Vec::new()));
            let tool = BrowserProfileEnsureTool {
                approval: Some(Arc::new(YesApproval {
                    requests: requests.clone(),
                })),
            };
            let output = tool
                .call(
                    &mut rig::tool::ToolContext::default(),
                    BrowserProfileEnsureArgs {
                        url: Some("https://example.com/?access_token=secret-token".to_string()),
                    },
                )
                .await
                .expect("ensure output");
            tokio::time::timeout(Duration::from_secs(2), server)
                .await
                .expect("mock CDP saw the ensure/open/probe sequence")
                .unwrap();
            assert!(output.success, "{}", output.message);
            assert_eq!(output.opened.as_ref().map(|tab| tab.id.as_str()), Some("TAB1"));
            assert_eq!(output.tabs.len(), 1);
            let requests = requests.lock().unwrap();
            assert!(!requests[0].command_label.contains("secret-token"));
            assert!(requests[0].command_label.contains("access_token=[REDACTED]"));
        });
        unlock_env("GOSPEL_BROWSER_PROFILE", old);
    }

    #[tokio::test]
    async fn ensure_without_approval_denies_before_launching() {
        use rig::tool::Tool as _;

        let tool = BrowserProfileEnsureTool { approval: None };
        let output = tool
            .call(
                &mut rig::tool::ToolContext::default(),
                BrowserProfileEnsureArgs { url: None },
            )
            .await
            .expect("in-band denial");
        assert!(!output.success);
        assert_eq!(output.reason.as_deref(), Some("approval_denied"));
    }
}
