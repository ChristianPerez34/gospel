//! Browser connector: Gospel talks to the user's real browser through a local
//! relay + Chromium extension (OpenCode Browse architecture), instead of
//! reimplementing CDP automation.
//!
//! - The relay listens on `127.0.0.1:19988` (fallback `19990-19997`).
//! - Every request needs `Authorization: Bearer <relay-token>` where the token
//!   lives in `~/.local/share/browse/relay-token` (XDG-aware).
//! - HTTP API: `GET /version`, `GET /tools`, `POST /tools/call` with
//!   `{"name", "arguments"}`. Client name goes in `OpenCode-Browser-Client`.
//! - Tabs are the handle: `browser_navigate` opens one and returns its id;
//!   every other call passes that `tab` back.
//!
//! Four tools keep Gospel in parity without tracking browse's full tool list:
//! `browser_status` / `browser_snapshot` are read-only; `browser_navigate` /
//! `browser_act` (generic escape hatch for click/fill/screenshot/...) go
//! through the existing Ask/Auto command approval.
//!
//! Setup (agent tells the user once): run
//! `curl -fsSL https://opencode.ai/browse/install | bash`, then
//! `browse install`, add the extension, `browse pair`.

use crate::shell_tools::{CommandApproval, CommandApprovalRequest, CommandRisk};
use crate::text_utils::truncate_text_bytes;
use rig::tool::{RegisteredTool, Tool, ToolContext, ToolExecutionError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;

pub const BROWSER_TOOLS_SYSTEM_PROMPT: &str = r#"
## Browser Connector (real user browser)

Gospel can see and drive the user's real browser (tabs, logins, extensions) through a local relay + extension — use it when an API, `http_request`, or `bounty_surface` cannot reach a page (JS-rendered apps, auth walls, visual checks).

### Tools

- `browser_status` — is the relay + extension connected? Call first when unsure. Read-only.
- `browser_navigate` — open a URL in a new background tab; returns its `tab` id. Ask-mode approval required.
- `browser_snapshot` — compact page outline with refs (`e12`) for acting. Needs `tab`. Read-only.
- `browser_act` — escape hatch for everything else: `click`, `fill`, `type`, `press`, `select`, `hover`, `drag`, `scroll`, `wait_for`, `screenshot`, `eval`, `tabs`, `handoff`, etc. Pass `tool`, `tab` when the tool needs one, and `arguments`. Ask-mode approval required (one rule for all).
- `browser_profile_status` — Gospel's own managed browser profile (separate Chrome profile, never your everyday tabs). Read-only probe.
- `browser_profile_ensure` — start the managed profile if needed and optionally open an http(s) URL (headless; `GOSPEL_BROWSER_HEADED=1` for the one-time login). Approval required. Returns the opened target id.
- `browser_profile_snapshot` — read a managed-profile page (title, URL, visible text) over CDP WebSocket. Read-only; pass `target_id` from `browser_profile_ensure` when opening a page.
- No relay? Settings > MCP offers one-click Playwright / Chrome DevTools bridges to the real browser (same approval rules); their tools appear as `mcp_*`.

### Guidance

- Tabs are the handle. `browser_navigate` without `tab` opens a tab and returns its id; pass that `tab` to every later call. Name a stable task tab with `group` (e.g. `group: "work-mail"`); popups inherit the opener's options.
- Prefer `browser_snapshot` before acting; act on a ref, selector, or point the snapshot gave you.
- Agents only touch tabs they opened or the user lent (toolbar button). Never ask for tabs you were not given.
- Human-only steps (login, 2FA, payment, captcha): call `browser_act` with `tool: "handoff"`, then wait — only a real click on the page card finishes it.
- If `browser_status` says not connected, tell the user: run `curl -fsSL https://opencode.ai/browse/install | bash`, then `browse install`, add the extension, `browse pair`. Retry after they confirm.
"#;

const CLIENT_NAME: &str = "gospel";
const CLIENT_HEADER: &str = "OpenCode-Browser-Client";
const PID_HEADER: &str = "OpenCode-Browser-Client-Pid";
const CALL_TIMEOUT: Duration = Duration::from_secs(120);
const TEXT_CAP: usize = 32 * 1024;

#[allow(dead_code)] // Tools report failures in-band (success:false); Error exists for rig's type system.
#[derive(Debug, Error)]
pub enum BrowserError {
    #[error("browser connector failed: {0}")]
    Failed(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum BrowserTab {
    Id(u64),
    Name(String),
}

fn approval_label(action: &str, arguments: &Value) -> String {
    let detail = serde_json::to_string(&crate::trace::redacted_browser_arguments(arguments))
        .unwrap_or_else(|_| "{}".to_string());
    format!("browser {action} {detail}")
}

/// Where browse keeps its relay token (same layout as the TS/Rust CLI).
pub fn relay_token_path() -> PathBuf {
    if let Some(root) = std::env::var_os("OPENCODE_BROWSER_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(root).join("relay-token");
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
    data_home.join("browse").join("relay-token")
}

pub fn relay_token() -> Option<String> {
    std::fs::read_to_string(relay_token_path())
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Pinned port wins (`OPENCODE_BROWSER_PORT`); else the relay's own range.
pub fn relay_ports() -> Vec<u16> {
    if let Some(pinned) = std::env::var("OPENCODE_BROWSER_PORT")
        .ok()
        .and_then(|v| v.trim().parse::<u16>().ok())
    {
        return vec![pinned];
    }
    let mut ports = vec![19988];
    ports.extend(19990..=19997);
    ports
}

fn auth_header(token: &str) -> String {
    format!("Bearer {}", token.trim())
}

fn is_browse_version(body: &Value) -> bool {
    body.get("runtime").and_then(Value::as_str) == Some("rust")
        && body.get("extensionProtocol").is_some()
        && body.get("pairing").is_some()
}

async fn browse_relay_port(client: &reqwest::Client) -> Result<u16, String> {
    let mut last_error = "no browse relay answered /version".to_string();
    for port in relay_ports() {
        let url = format!("http://127.0.0.1:{port}/version");
        match client
            .get(&url)
            .timeout(Duration::from_secs(5))
            .send()
            .await
        {
            Ok(response) if response.status().is_success() => {
                match response.json::<Value>().await {
                    Ok(body) if is_browse_version(&body) => return Ok(port),
                    Ok(_) => last_error = format!("127.0.0.1:{port} is not a browse relay"),
                    Err(error) => {
                        last_error = format!(
                            "browse relay on 127.0.0.1:{port} returned invalid JSON: {error}"
                        )
                    }
                }
            }
            Ok(response) => {
                last_error = format!("127.0.0.1:{port} answered {}", response.status());
            }
            Err(error) => {
                last_error = format!("no relay on 127.0.0.1:{port} ({error})");
            }
        }
    }
    Err(format!(
        "{last_error}. Is the relay running? Ask the user to run `browse install` and pair the extension."
    ))
}

async fn relay_call(name: &str, arguments: Value) -> Result<Value, String> {
    let token = relay_token().ok_or_else(|| {
        "browse relay not set up (no relay-token). Ask the user to run `curl -fsSL https://opencode.ai/browse/install | bash`, then `browse install`, add the extension, `browse pair`."
            .to_string()
    })?;
    let client = reqwest::Client::builder()
        .timeout(CALL_TIMEOUT)
        .build()
        .map_err(|e| format!("browser client failed: {e}"))?;
    let port = browse_relay_port(&client).await?;
    let response = client
        .post(format!("http://127.0.0.1:{port}/tools/call"))
        .header("Authorization", auth_header(&token))
        .header(CLIENT_HEADER, CLIENT_NAME)
        .header(PID_HEADER, std::process::id().to_string())
        .json(&json!({ "name": name, "arguments": arguments }))
        .send()
        .await
        .map_err(|e| format!("browse relay on 127.0.0.1:{port} stopped answering: {e}"))?;
    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        return Err(format!("relay answered {status}: {}", text.trim()));
    }
    response
        .json::<Value>()
        .await
        .map_err(|e| format!("relay returned invalid JSON: {e}"))
}

fn browser_tab_from_value(value: &Value) -> Option<BrowserTab> {
    if let Some(id) = value.as_u64() {
        Some(BrowserTab::Id(id))
    } else {
        value
            .as_str()
            .map(|name| BrowserTab::Name(name.to_string()))
    }
}

/// Flatten a browse `ToolOutput` (`content[]` text parts + `structuredContent`)
/// into `(text, tab, is_error)`.
fn flatten_output(output: &Value) -> (String, Option<BrowserTab>, bool) {
    let is_error = output
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let tab = output
        .get("structuredContent")
        .and_then(|s| s.get("tab"))
        .and_then(browser_tab_from_value)
        .or_else(|| output.get("tab").and_then(browser_tab_from_value));
    let mut parts = Vec::new();
    if let Some(content) = output.get("content").and_then(Value::as_array) {
        for item in content {
            if item.get("type").and_then(Value::as_str) == Some("text") {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    parts.push(text.to_string());
                }
            } else {
                parts.push(format!("[non-text content: {}]", item));
            }
        }
    }
    if parts.is_empty() {
        // Fall back to structuredContent or the whole body (status/tabs shape).
        if let Some(s) = output.get("structuredContent") {
            parts.push(s.to_string());
        } else {
            parts.push(output.to_string());
        }
    }
    (parts.join("\n"), tab, is_error)
}

fn output_connected(output: &Value) -> bool {
    output
        .get("structuredContent")
        .and_then(|structured| structured.get("connected"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

async fn request_browser_approval(
    approval: Option<&Arc<dyn CommandApproval>>,
    tool_name: &'static str,
    label: String,
    reason: String,
) -> bool {
    let Some(approval) = approval else {
        return false; // ponytail: no approval channel (replays) = deny mutating browser drive
    };
    approval
        .request_approval(CommandApprovalRequest {
            tool_name,
            command_label: label,
            reason,
            risk: CommandRisk::Mutating,
            workspace_scoped: false,
        })
        .await
}

// ---- browser_status (read-only) ----

#[derive(Debug, Deserialize)]
pub struct BrowserStatusArgs {}

#[derive(Debug, Clone)]
pub struct BrowserStatusTool;

#[derive(Debug, Serialize)]
pub struct BrowserStatusOutput {
    pub success: bool,
    pub message: String,
    pub reason: Option<String>,
    pub connected: bool,
    pub text: Option<String>,
}

impl Tool for BrowserStatusTool {
    const NAME: &'static str = "browser_status";

    type Error = BrowserError;
    type Args = BrowserStatusArgs;
    type Output = BrowserStatusOutput;

    fn description(&self) -> String {
        "Check whether Gospel's browser connector (local relay + extension) is connected. Read-only — call first when unsure. Returns setup steps when not connected.".to_string()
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
        match relay_call("status", json!({})).await {
            Ok(output) => {
                let (text, _, is_error) = flatten_output(&output);
                let (text, truncated) = truncate_text_bytes(&text, TEXT_CAP);
                let connected = !is_error && output_connected(&output);
                Ok(BrowserStatusOutput {
                    success: !is_error,
                    message: if truncated {
                        "Relay reachable; output truncated.".to_string()
                    } else if is_error {
                        "Relay answered with an error.".to_string()
                    } else if connected {
                        "Browser connected.".to_string()
                    } else {
                        "Relay reachable; browser extension not connected.".to_string()
                    },
                    reason: None,
                    connected,
                    text: Some(text),
                })
            }
            Err(error) => Ok(BrowserStatusOutput {
                success: false,
                message: error.clone(),
                reason: Some("not_connected".to_string()),
                connected: false,
                text: None,
            }),
        }
    }
}

// ---- browser_navigate (mutating, approval) ----

#[derive(Debug, Deserialize)]
pub struct BrowserNavigateArgs {
    pub url: String,
    pub tab: Option<BrowserTab>,
    pub group: Option<String>,
    #[serde(rename = "allowedOrigins")]
    pub allowed_origins: Option<Vec<String>>,
    #[serde(rename = "readOnly")]
    pub read_only: Option<bool>,
    pub browser: Option<String>,
}

#[derive(Clone)]
pub struct BrowserNavigateTool {
    approval: Option<Arc<dyn CommandApproval>>,
}

impl std::fmt::Debug for BrowserNavigateTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserNavigateTool")
            .field("approval", &self.approval.as_ref().map(|_| "<configured>"))
            .finish()
    }
}

#[derive(Debug, Serialize)]
pub struct BrowserNavigateOutput {
    pub success: bool,
    pub message: String,
    pub reason: Option<String>,
    pub needs_approval: Option<bool>,
    pub tab: Option<BrowserTab>,
    pub text: Option<String>,
}

impl Tool for BrowserNavigateTool {
    const NAME: &'static str = "browser_navigate";

    type Error = BrowserError;
    type Args = BrowserNavigateArgs;
    type Output = BrowserNavigateOutput;

    fn description(&self) -> String {
        "Open a URL in the user's real browser (new background tab by default). Returns the tab id to pass to browser_snapshot/browser_act. Requires approval.".to_string()
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "https? URL to open." },
                "tab": { "type": ["integer", "string"], "description": "Optional existing tab id (number) or chosen id like `work-mail` to reuse." },
                "group": { "type": "string", "description": "Optional task label: tab group title and bulk-close handle." },
                "allowedOrigins": { "type": "array", "items": { "type": "string" }, "description": "Optional hosts the tab may load (example.com, https://app.example.com)." },
                "readOnly": { "type": "boolean", "description": "Optional read-only tab (snapshots/screenshots only)." },
                "browser": { "type": "string", "description": "Optional browser id from browser_status." }
            },
            "required": ["url"]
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
        if args.url.trim().is_empty() {
            return Ok(BrowserNavigateOutput {
                success: false,
                message: "url must not be empty.".to_string(),
                reason: Some("invalid_args".to_string()),
                needs_approval: None,
                tab: None,
                text: None,
            });
        }
        let mut arguments = serde_json::Map::new();
        arguments.insert(
            "url".to_string(),
            Value::String(args.url.trim().to_string()),
        );
        if let Some(tab) = args.tab {
            arguments.insert(
                "tab".to_string(),
                serde_json::to_value(tab).unwrap_or(Value::Null),
            );
        }
        if let Some(group) = args.group {
            arguments.insert("group".to_string(), Value::String(group));
        }
        if let Some(origins) = args.allowed_origins {
            arguments.insert(
                "allowedOrigins".to_string(),
                Value::Array(origins.into_iter().map(Value::String).collect()),
            );
        }
        if let Some(read_only) = args.read_only {
            arguments.insert("readOnly".to_string(), Value::Bool(read_only));
        }
        if let Some(browser) = args.browser {
            arguments.insert("browser".to_string(), Value::String(browser));
        }
        let arguments = Value::Object(arguments);
        if !request_browser_approval(
            self.approval.as_ref(),
            Self::NAME,
            approval_label("navigate", &arguments),
            "Driving the real browser navigates it as you (history, logins, focus).".to_string(),
        )
        .await
        {
            return Ok(BrowserNavigateOutput {
                success: false,
                message: "The browser navigation was not approved.".to_string(),
                reason: Some("approval_denied".to_string()),
                needs_approval: Some(true),
                tab: None,
                text: None,
            });
        }
        match relay_call("navigate", arguments).await {
            Ok(output) => {
                let (text, tab, is_error) = flatten_output(&output);
                let (text, _) = truncate_text_bytes(&text, TEXT_CAP);
                Ok(BrowserNavigateOutput {
                    success: !is_error,
                    message: if is_error {
                        text.clone()
                    } else {
                        "Navigated.".to_string()
                    },
                    reason: if is_error {
                        Some("relay_error".to_string())
                    } else {
                        None
                    },
                    needs_approval: None,
                    tab,
                    text: Some(text),
                })
            }
            Err(error) => Ok(BrowserNavigateOutput {
                success: false,
                message: error,
                reason: Some("not_connected".to_string()),
                needs_approval: None,
                tab: None,
                text: None,
            }),
        }
    }
}

// ---- browser_snapshot (read-only) ----

#[derive(Debug, Deserialize)]
pub struct BrowserSnapshotArgs {
    pub tab: BrowserTab,
}

#[derive(Debug, Clone)]
pub struct BrowserSnapshotTool;

#[derive(Debug, Serialize)]
pub struct BrowserSnapshotOutput {
    pub success: bool,
    pub message: String,
    pub reason: Option<String>,
    pub text: Option<String>,
    pub truncated: bool,
}

impl Tool for BrowserSnapshotTool {
    const NAME: &'static str = "browser_snapshot";

    type Error = BrowserError;
    type Args = BrowserSnapshotArgs;
    type Output = BrowserSnapshotOutput;

    fn description(&self) -> String {
        "Read a compact outline of a browser tab (refs like e12 for acting, iframes included). Read-only.".to_string()
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "tab": { "type": ["integer", "string"], "description": "Tab id from browser_navigate (number) or chosen id like `work-mail`." }
            },
            "required": ["tab"]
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
        match relay_call(
            "snapshot",
            json!({ "tab": serde_json::to_value(args.tab).unwrap_or(Value::Null) }),
        )
        .await
        {
            Ok(output) => {
                let (text, _, is_error) = flatten_output(&output);
                let (text, truncated) = truncate_text_bytes(&text, TEXT_CAP);
                Ok(BrowserSnapshotOutput {
                    success: !is_error,
                    message: if is_error {
                        text.clone()
                    } else {
                        "Snapshot.".to_string()
                    },
                    reason: if is_error {
                        Some("relay_error".to_string())
                    } else {
                        None
                    },
                    text: Some(text),
                    truncated,
                })
            }
            Err(error) => Ok(BrowserSnapshotOutput {
                success: false,
                message: error,
                reason: Some("not_connected".to_string()),
                text: None,
                truncated: false,
            }),
        }
    }
}

// ---- browser_act (generic, approval) ----

#[derive(Debug, Deserialize)]
pub struct BrowserActArgs {
    /// Relay tool name, e.g. `click`, `fill`, `screenshot`, `tabs`, `handoff`.
    pub tool: String,
    /// Tab id when the tool needs one.
    pub tab: Option<BrowserTab>,
    /// Remaining tool arguments as an object.
    pub arguments: Option<Value>,
}

#[derive(Clone)]
pub struct BrowserActTool {
    approval: Option<Arc<dyn CommandApproval>>,
}

impl std::fmt::Debug for BrowserActTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserActTool")
            .field("approval", &self.approval.as_ref().map(|_| "<configured>"))
            .finish()
    }
}

#[derive(Debug, Serialize)]
pub struct BrowserActOutput {
    pub success: bool,
    pub message: String,
    pub reason: Option<String>,
    pub needs_approval: Option<bool>,
    pub tab: Option<BrowserTab>,
    pub text: Option<String>,
    pub truncated: bool,
}

impl Tool for BrowserActTool {
    const NAME: &'static str = "browser_act";

    type Error = BrowserError;
    type Args = BrowserActArgs;
    type Output = BrowserActOutput;

    fn description(&self) -> String {
        "Act in the real browser via the relay: click/fill/type/press/select/hover/drag/scroll, wait_for, screenshot, eval, tabs, handoff (human login/2FA), etc. Requires approval. Pass the tab id from browser_navigate.".to_string()
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "tool": { "type": "string", "description": "Relay tool name: click, fill, type, press, select, hover, drag, scroll, wait_for, screenshot, eval, tabs, handoff, ..." },
                "tab": { "type": ["integer", "string"], "description": "Tab id when the tool needs one." },
                "arguments": { "type": "object", "description": "Remaining tool arguments (ref/selector, text, action, ...)." }
            },
            "required": ["tool"]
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
        let tool = args.tool.trim().to_string();
        if tool.is_empty() {
            return Ok(BrowserActOutput {
                success: false,
                message: "tool must not be empty.".to_string(),
                reason: Some("invalid_args".to_string()),
                needs_approval: None,
                tab: None,
                text: None,
                truncated: false,
            });
        }
        let mut relay_args = match args.arguments {
            Some(Value::Object(map)) => map,
            Some(Value::Null) | None => serde_json::Map::new(),
            Some(other) => {
                return Ok(BrowserActOutput {
                    success: false,
                    message: format!("arguments must be an object, not {other}."),
                    reason: Some("invalid_args".to_string()),
                    needs_approval: None,
                    tab: None,
                    text: None,
                    truncated: false,
                })
            }
        };
        if let Some(tab) = args.tab {
            relay_args.insert(
                "tab".to_string(),
                serde_json::to_value(tab).unwrap_or(Value::Null),
            );
        }
        let relay_arguments = Value::Object(relay_args);
        if !request_browser_approval(
            self.approval.as_ref(),
            Self::NAME,
            approval_label(&tool, &relay_arguments),
            "Driving the real browser acts as you (clicks, typing, uploads, handoffs).".to_string(),
        )
        .await
        {
            return Ok(BrowserActOutput {
                success: false,
                message: "The browser action was not approved.".to_string(),
                reason: Some("approval_denied".to_string()),
                needs_approval: Some(true),
                tab: None,
                text: None,
                truncated: false,
            });
        }
        match relay_call(&tool, relay_arguments).await {
            Ok(output) => {
                let (text, tab, is_error) = flatten_output(&output);
                let (text, truncated) = truncate_text_bytes(&text, TEXT_CAP);
                Ok(BrowserActOutput {
                    success: !is_error,
                    message: if is_error {
                        text.clone()
                    } else {
                        "Done.".to_string()
                    },
                    reason: if is_error {
                        Some("relay_error".to_string())
                    } else {
                        None
                    },
                    needs_approval: None,
                    tab,
                    text: Some(text),
                    truncated,
                })
            }
            Err(error) => Ok(BrowserActOutput {
                success: false,
                message: error,
                reason: Some("not_connected".to_string()),
                needs_approval: None,
                tab: None,
                text: None,
                truncated: false,
            }),
        }
    }
}

pub fn create_browser_status_tool() -> BrowserStatusTool {
    BrowserStatusTool
}

pub fn create_browser_snapshot_tool() -> BrowserSnapshotTool {
    BrowserSnapshotTool
}

pub fn create_browser_navigate_tool(
    approval: Option<Arc<dyn CommandApproval>>,
) -> BrowserNavigateTool {
    BrowserNavigateTool { approval }
}

pub fn create_browser_act_tool(approval: Option<Arc<dyn CommandApproval>>) -> BrowserActTool {
    BrowserActTool { approval }
}

/// All four browser tools. Read-only two ignore `approval`; the driving two
/// gate on it (None = deny, mirroring shell-tool replays).
pub fn build_browser_tools(approval: Option<Arc<dyn CommandApproval>>) -> Vec<RegisteredTool> {
    vec![
        RegisteredTool::from_tool(create_browser_status_tool()),
        RegisteredTool::from_tool(create_browser_navigate_tool(approval.clone())),
        RegisteredTool::from_tool(create_browser_snapshot_tool()),
        RegisteredTool::from_tool(create_browser_act_tool(approval)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_token_path_respects_home_override() {
        let old = std::env::var_os("OPENCODE_BROWSER_HOME");
        std::env::set_var("OPENCODE_BROWSER_HOME", "/tmp/gospel-browser-test");
        assert_eq!(
            relay_token_path(),
            PathBuf::from("/tmp/gospel-browser-test/relay-token")
        );
        match old {
            Some(v) => std::env::set_var("OPENCODE_BROWSER_HOME", v),
            None => std::env::remove_var("OPENCODE_BROWSER_HOME"),
        }
    }

    #[test]
    fn relay_ports_default_range_and_pinned_override() {
        let old = std::env::var_os("OPENCODE_BROWSER_PORT");
        std::env::remove_var("OPENCODE_BROWSER_PORT");
        let ports = relay_ports();
        assert_eq!(ports.first(), Some(&19988));
        assert!(ports.contains(&19990) && ports.contains(&19997));
        assert!(!ports.contains(&19989));

        std::env::set_var("OPENCODE_BROWSER_PORT", "20000");
        assert_eq!(relay_ports(), vec![20000]);
        match old {
            Some(v) => std::env::set_var("OPENCODE_BROWSER_PORT", v),
            None => std::env::remove_var("OPENCODE_BROWSER_PORT"),
        }
    }

    #[test]
    fn flatten_output_joins_text_and_reports_tab() {
        let output = json!({
            "content": [{"type": "text", "text": "hello"}, {"type": "text", "text": "world"}],
            "structuredContent": {"tab": 7},
        });
        let (text, tab, is_error) = flatten_output(&output);
        assert_eq!(text, "hello\nworld");
        assert_eq!(tab, Some(BrowserTab::Id(7)));
        assert!(!is_error);
    }

    #[test]
    fn browse_version_probe_requires_rust_relay_markers() {
        assert!(is_browse_version(&json!({
            "runtime": "rust",
            "extensionProtocol": {"version": 1},
            "pairing": "code"
        })));
        assert!(!is_browse_version(&json!({
            "extensionProtocol": {"version": 1},
            "pairing": "code"
        })));
        assert!(!is_browse_version(&json!({"version": "not-browse"})));
    }

    #[test]
    fn approval_label_shows_arguments() {
        let label = approval_label("eval", &json!({"tab": 7, "expression": "document.title"}));
        assert!(label.contains("browser eval"));
        assert!(label.contains("document.title"));
        assert!(label.contains("\"tab\":7"));
    }

    #[test]
    fn approval_label_redacts_sensitive_keys() {
        let label = approval_label(
            "fill",
            &json!({"tab": 7, "selector": "#password", "password": "hunter2", "nested": {"token": "abc"}}),
        );
        assert!(label.contains("#password"));
        assert!(!label.contains("hunter2"));
        assert!(!label.contains("abc"));
        assert!(label.contains("[REDACTED]"));
    }

    #[test]
    fn approval_label_redacts_canonical_typed_values() {
        let label = approval_label(
            "type",
            &json!({"tab": 7, "selector": "#password", "text": "hunter2"}),
        );
        assert!(label.contains("#password"));
        assert!(!label.contains("hunter2"));
        assert!(label.contains("[REDACTED]"));
    }

    #[test]
    fn approval_label_keeps_long_details_visible() {
        let expression = format!("document.title;{}", "x".repeat(1200));
        let label = approval_label("eval", &json!({"expression": expression}));

        assert!(label.contains(&"x".repeat(1200)));
        assert!(!label.contains("[truncated]"));
    }

    #[test]
    fn browser_tab_serializes_numeric_or_chosen_id() {
        assert_eq!(serde_json::to_value(BrowserTab::Id(7)).unwrap(), json!(7));
        assert_eq!(
            serde_json::to_value(BrowserTab::Name("work-mail".to_string())).unwrap(),
            json!("work-mail")
        );
    }

    #[test]
    fn output_connected_reads_structured_status() {
        assert!(output_connected(
            &json!({"structuredContent": {"connected": true}})
        ));
        assert!(!output_connected(
            &json!({"structuredContent": {"connected": false}})
        ));
        assert!(!output_connected(&json!({"content": []})));
    }

    #[test]
    fn browser_tool_names_are_stable() {
        assert_eq!(BrowserStatusTool::NAME, "browser_status");
        assert_eq!(BrowserNavigateTool::NAME, "browser_navigate");
        assert_eq!(BrowserSnapshotTool::NAME, "browser_snapshot");
        assert_eq!(BrowserActTool::NAME, "browser_act");
    }
}
