//! Live MCP connections: spawn/connect, tool discovery, and per-turn dynamic
//! tool registration with approval gating.
//!
//! Connections are app-level: one child process or HTTP session per enabled,
//! approved custom server, reused across turns and sessions. `session_tools`
//! converts a server's cached tool list into rig `DynamicTool`s at turn start;
//! non-`readOnlyHint` tools route through the approval broker before running.

use std::collections::HashMap;
use std::sync::Arc;

use rig::message::ToolName;
use rig::tool::{DynamicTool, RegisteredTool, ToolExecutionError, ToolOutput};
use rmcp::service::{Peer, RoleClient, RunningService, ServiceExt};
use rmcp::transport::auth::{AuthClient, AuthorizationManager, OAuthState};
use rmcp::transport::child_process::{ConfigureCommandExt, TokioChildProcess};
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use crate::app_config::{AppConfigError, AppConfigStore};
use crate::approval_broker::{ApprovalBroker, ApprovalRequest};
use crate::mcp::{
    self, McpRefreshUpdate, McpServer, McpToolInventoryItem, MCP_HEALTH_AUTH_REQUIRED,
    MCP_HEALTH_CONNECTED, MCP_HEALTH_NOT_CONNECTED, MCP_READINESS_AWAITING_FIRST_CONNECTION,
    MCP_READINESS_READY, MCP_TRANSPORT_HTTP, MCP_TRANSPORT_STDIO,
};
use crate::mcp_credentials::{FileCredentialStore, McpServerSecrets};

type ClientService = RunningService<RoleClient, ()>;

const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

struct ActiveConnection {
    service: ClientService,
    tools: Vec<rmcp::model::Tool>,
    slug: String,
}

/// App-level registry of live MCP connections, keyed by server id.
pub struct McpRuntime {
    connections: Mutex<HashMap<String, ActiveConnection>>,
    transitions: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl Default for McpRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl McpRuntime {
    pub fn new() -> Self {
        Self {
            connections: Mutex::new(HashMap::new()),
            transitions: Mutex::new(HashMap::new()),
        }
    }

    pub async fn connect_and_report(
        &self,
        store: &AppConfigStore,
        server_id: &str,
    ) -> Result<McpServer, AppConfigError> {
        let _transition = self.lock_server(server_id).await;
        // Read after acquiring the lock: startup and queued refreshes may have stale state.
        let server = store.get_mcp_server(mcp::MCP_KIND_CUSTOM, server_id)?;
        let update = self.connect(&server).await;
        store.persist_mcp_refresh(mcp::MCP_KIND_CUSTOM, server_id, &update)
    }

    pub async fn delete_server(
        &self,
        store: &AppConfigStore,
        server_id: &str,
    ) -> Result<(), AppConfigError> {
        let _transition = self.lock_server(server_id).await;
        self.disconnect(server_id).await;
        store.delete_mcp_server(server_id)
    }

    async fn lock_server(&self, server_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = self
            .transitions
            .lock()
            .await
            .entry(server_id.to_string())
            .or_default()
            .clone();
        lock.lock_owned().await
    }

    /// Connect (or reconnect) a custom server while holding its transition lock.
    /// Never contacts an unapproved or disabled server — those return a
    /// persisted-state update without any side effects.
    async fn connect(&self, server: &McpServer) -> McpRefreshUpdate {
        self.disconnect(&server.id).await;

        if !server.trusted {
            return mcp::refresh_untrusted(server);
        }
        if !server.enabled {
            return McpRefreshUpdate {
                readiness: MCP_READINESS_AWAITING_FIRST_CONNECTION.to_string(),
                health: MCP_HEALTH_NOT_CONNECTED.to_string(),
                last_error_summary: None,
                last_success_at: None,
                last_resolved_executable_path: server.last_resolved_executable_path.clone(),
                inventory: Vec::new(),
            };
        }

        if server.transport != MCP_TRANSPORT_HTTP {
            // PATH discovery is separate from the server handshake timeout.
            crate::shell_environment::ready().await;
        }
        let secrets = crate::mcp_credentials::load_secrets(&server.id).unwrap_or_default();
        match tokio::time::timeout(CONNECT_TIMEOUT, self.connect_inner(server, &secrets)).await {
            Ok(Ok((service, tools))) => {
                let inventory = tools
                    .iter()
                    .map(|tool| McpToolInventoryItem {
                        name: tool.name.to_string(),
                        description: tool.description.as_deref().map(str::to_string),
                        read_only: tool
                            .annotations
                            .as_ref()
                            .and_then(|a| a.read_only_hint)
                            .unwrap_or(false),
                    })
                    .collect::<Vec<_>>();
                let slug = tool_slug(server);
                self.connections.lock().await.insert(
                    server.id.clone(),
                    ActiveConnection {
                        service,
                        tools,
                        slug,
                    },
                );
                McpRefreshUpdate {
                    readiness: MCP_READINESS_READY.to_string(),
                    health: MCP_HEALTH_CONNECTED.to_string(),
                    last_error_summary: None,
                    last_success_at: Some("CURRENT_TIMESTAMP".to_string()),
                    last_resolved_executable_path: resolved_path_for(server),
                    inventory,
                }
            }
            Ok(Err(error)) => failure_update(server, &error),
            Err(_elapsed) => failure_update(server, "Connection timed out"),
        }
    }

    async fn connect_inner(
        &self,
        server: &McpServer,
        secrets: &McpServerSecrets,
    ) -> Result<(ClientService, Vec<rmcp::model::Tool>), String> {
        if server.transport == MCP_TRANSPORT_HTTP {
            self.connect_http(server, secrets).await
        } else {
            self.connect_stdio(server, secrets).await
        }
    }

    async fn connect_stdio(
        &self,
        server: &McpServer,
        secrets: &McpServerSecrets,
    ) -> Result<(ClientService, Vec<rmcp::model::Tool>), String> {
        let program = server.command.as_deref().unwrap_or_default().trim();
        if program.is_empty() {
            return Err("command is required".to_string());
        }
        if mcp::resolve_executable(program).is_none() {
            return Err(format!("Executable was not found: {program}"));
        }
        let env_pairs: Vec<(String, String)> = server
            .env
            .iter()
            .map(|pair| (pair.key.clone(), pair.value.clone()))
            .chain(secrets.env.clone())
            .collect();
        let args = server.args.clone();
        let transport = TokioChildProcess::new(
            crate::shell_environment::tokio_command(program).configure(move |command| {
                command.args(&args);
                for (key, value) in &env_pairs {
                    command.env(key, value);
                }
            }),
        )
        .map_err(|e| format!("Failed to spawn MCP server: {e}"))?;

        let service = ().serve(transport).await.map_err(|e| format!("MCP handshake failed: {e}"))?;
        let tools = service
            .peer()
            .list_all_tools()
            .await
            .map_err(|e| format!("Failed to list MCP tools: {e}"))?;
        Ok((service, tools))
    }

    async fn connect_http(
        &self,
        server: &McpServer,
        secrets: &McpServerSecrets,
    ) -> Result<(ClientService, Vec<rmcp::model::Tool>), String> {
        let url = server
            .url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| "url is required for HTTP MCP servers".to_string())?
            .to_string();

        let mut custom_headers: HashMap<http::HeaderName, http::HeaderValue> = HashMap::new();
        for pair in server
            .headers
            .iter()
            .map(|pair| (pair.key.clone(), pair.value.clone()))
            .chain(secrets.headers.clone())
        {
            let name = http::HeaderName::from_bytes(pair.0.as_bytes())
                .map_err(|_| format!("invalid header name: {}", pair.0))?;
            let value = http::HeaderValue::from_str(&pair.1)
                .map_err(|_| format!("invalid value for header {}", pair.0))?;
            custom_headers.insert(name, value);
        }
        let config = StreamableHttpClientTransportConfig::with_uri(url.as_str())
            .custom_headers(custom_headers);

        if secrets.oauth.is_some() {
            let manager = oauth_manager(&server.id, &url).await?;
            let service = {
                let client = AuthClient::new(reqwest_rmcp::Client::new(), manager);
                let transport = StreamableHttpClientTransport::with_client(client, config);
                ().serve(transport)
                    .await
                    .map_err(|e| format!("MCP handshake failed: {e}"))?
            };
            match service.peer().list_all_tools().await {
                Ok(tools) => return Ok((service, tools)),
                Err(e) => return Err(format!("Failed to list MCP tools: {e}")),
            }
        }

        let transport =
            StreamableHttpClientTransport::with_client(reqwest_rmcp::Client::new(), config);
        let service = ().serve(transport).await.map_err(|e| format!("MCP handshake failed: {e}"))?;
        let tools = service
            .peer()
            .list_all_tools()
            .await
            .map_err(|e| format!("Failed to list MCP tools: {e}"))?;
        Ok((service, tools))
    }

    /// Drop and cancel a connection. Also tears down the child process for
    /// stdio transports.
    async fn disconnect(&self, server_id: &str) {
        let connection = self.connections.lock().await.remove(server_id);
        if let Some(connection) = connection {
            let _ = connection.service.cancel().await;
        }
    }

    /// Rig tools for a turn: every connected server's cached tool list as
    /// namespaced dynamic tools. Every call waits on the approval broker:
    /// `readOnlyHint` is an unverified server claim, not a capability.
    pub async fn session_tools(
        &self,
        broker: Arc<ApprovalBroker>,
        run_id: Option<String>,
    ) -> Vec<RegisteredTool> {
        let connections = self.connections.lock().await;
        let mut tools = Vec::new();
        for (server_id, connection) in connections.iter() {
            for tool in &connection.tools {
                if let Some(dynamic) = build_session_tool(
                    server_id,
                    &connection.slug,
                    tool.clone(),
                    connection.service.peer().clone(),
                    broker.clone(),
                    run_id.clone(),
                ) {
                    tools.push(RegisteredTool::from_dynamic(dynamic));
                }
            }
        }
        tools
    }
}

fn looks_like_auth_required(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("401")
        || message.contains("unauthorized")
        || message.contains("authorization required")
        || message.contains("auth required")
        || message.contains("insufficient scope")
}

fn failure_update(server: &McpServer, error: &str) -> McpRefreshUpdate {
    // Keep the prior success timestamp + inventory: a failed reconnect
    // shouldn't erase what the server last looked like when it worked.
    let (health, message) =
        if server.transport == MCP_TRANSPORT_HTTP && looks_like_auth_required(error) {
            (MCP_HEALTH_AUTH_REQUIRED, None)
        } else {
            (MCP_HEALTH_NOT_CONNECTED, Some(error.to_string()))
        };
    McpRefreshUpdate {
        readiness: MCP_READINESS_AWAITING_FIRST_CONNECTION.to_string(),
        health: health.to_string(),
        last_error_summary: message,
        last_success_at: server.last_success_at.clone(),
        last_resolved_executable_path: resolved_path_for(server),
        inventory: server.inventory.clone(),
    }
}

fn resolved_path_for(server: &McpServer) -> Option<String> {
    if server.transport != MCP_TRANSPORT_STDIO {
        return None;
    }
    server
        .command
        .as_deref()
        .and_then(mcp::resolve_executable)
        .map(|path| path.display().to_string())
}

/// Keep a readable label; the registration hash carries the server identity.
fn tool_slug(server: &McpServer) -> String {
    let slug: String = server
        .display_name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let slug = slug.trim_matches('_');
    if slug.is_empty() {
        "server".to_string()
    } else {
        slug.chars().take(24).collect()
    }
}

/// Hash the original server/tool identity so normalization and truncation cannot merge names.
fn registered_tool_name(server_id: &str, slug: &str, tool_name: &str) -> String {
    let prefix = format!("mcp_{slug}__");
    let mut hash = Sha256::new();
    hash.update(server_id.as_bytes());
    hash.update([0]);
    hash.update(tool_name.as_bytes());
    let suffix: String = hash.finalize()[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let budget = 64usize.saturating_sub(prefix.len() + suffix.len() + 1);
    let tool_part: String = tool_name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .take(budget)
        .collect();
    format!("{prefix}{tool_part}_{suffix}")
}

fn build_session_tool(
    server_id: &str,
    slug: &str,
    tool: rmcp::model::Tool,
    sink: Peer<RoleClient>,
    broker: Arc<ApprovalBroker>,
    run_id: Option<String>,
) -> Option<DynamicTool> {
    let registered = registered_tool_name(server_id, slug, &tool.name);
    let name = ToolName::new(registered.clone()).ok()?;
    let description = tool.description.as_deref().unwrap_or("").to_string();
    let parameters = tool.schema_as_json_value();
    let rule = format!("mcp://{server_id}/{}", tool.name);
    let reason = format!("The MCP server wants to run {}.", tool.name);
    let original_name = tool.name.to_string();
    let liveness = sink.clone();

    let dynamic = DynamicTool::new(
        name,
        description,
        parameters,
        move |args: serde_json::Value| {
            let sink = sink.clone();
            let original_name = original_name.clone();
            let broker = broker.clone();
            let rule = rule.clone();
            let reason = reason.clone();
            let run_id = run_id.clone();
            let registered = registered.clone();
            Box::pin(async move {
                {
                    let allowed = broker
                        .request(ApprovalRequest::mcp_tool(
                            registered,
                            rule.clone(),
                            reason,
                            run_id.as_deref(),
                        ))
                        .await;
                    if !allowed {
                        return Err(ToolExecutionError::other("The MCP tool call was denied.")
                            .with_model_output(ToolOutput::json(serde_json::json!({
                                "success": false,
                                "reason": "approval_denied",
                                "rule": rule,
                                "message": "The MCP tool call was denied.",
                            }))));
                    }
                }
                let arguments = match args {
                    serde_json::Value::Object(arguments) => arguments,
                    serde_json::Value::Null => serde_json::Map::new(),
                    _ => {
                        return Err(ToolExecutionError::invalid_args(
                            "MCP tool arguments must be an object",
                        ))
                    }
                };
                let result = tokio::time::timeout(
                    rig::tool::rmcp::DEFAULT_MCP_TOOL_TIMEOUT,
                    sink.call_tool(
                        rmcp::model::CallToolRequestParams::new(original_name.clone())
                            .with_arguments(arguments),
                    ),
                )
                .await
                .map_err(|_| ToolExecutionError::timeout("MCP tool timed out"))?
                .map_err(|error| ToolExecutionError::other(error.to_string()))?;
                let is_error = result.is_error == Some(true);
                let output = rig::tool::rmcp::mcp_result_output(&result)?;
                if is_error {
                    Err(ToolExecutionError::other(format!(
                        "MCP tool '{}' reported an execution error",
                        original_name
                    ))
                    .with_model_output(output))
                } else {
                    Ok(output)
                }
            })
        },
    )
    .with_liveness(move || !liveness.is_transport_closed());
    Some(dynamic)
}

/// Build an AuthorizationManager with the server's stored credentials loaded,
/// ready to attach to an `AuthClient`. Errors when no usable credentials are
/// stored.
async fn oauth_manager(server_id: &str, url: &str) -> Result<AuthorizationManager, String> {
    let mut manager = AuthorizationManager::new(url)
        .await
        .map_err(|e| format!("OAuth setup failed: {e}"))?;
    manager.set_credential_store(FileCredentialStore::new(server_id));
    let restored = manager
        .initialize_from_store()
        .await
        .map_err(|e| format!("Failed to restore OAuth credentials: {e}"))?;
    if !restored {
        return Err(rmcp::transport::auth::AuthError::AuthorizationRequired.to_string());
    }
    // A server configured for OAuth must have usable credentials before connecting.
    manager
        .get_access_token()
        .await
        .map_err(|e| e.to_string())?;
    Ok(manager)
}

const OAUTH_CALLBACK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

/// An OAuth flow in progress: owns the loopback listener and the rmcp state
/// machine until the browser callback lands.
pub struct McpOAuthFlow {
    state: OAuthState,
    pub auth_url: String,
    listener: tokio::net::TcpListener,
}

/// Validate an OAuth authorization URL returned by remote server metadata
/// before handing it to the OS URL opener.
pub(crate) fn validate_oauth_auth_url(raw: &str) -> Result<(), String> {
    let parsed =
        reqwest::Url::parse(raw).map_err(|_| "OAuth authorization URL is invalid.".to_string())?;
    let scheme = parsed.scheme();
    if !matches!(scheme, "https" | "http") {
        return Err(format!(
            "OAuth authorization URL uses disallowed scheme '{scheme}'."
        ));
    }
    if !parsed.has_host() {
        return Err("OAuth authorization URL must include a host.".to_string());
    }
    if scheme == "http" && !is_loopback_oauth_host(parsed.host_str().unwrap_or_default()) {
        return Err(
            "OAuth authorization URL must use https except for local development servers."
                .to_string(),
        );
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("OAuth authorization URL must not include embedded credentials.".to_string());
    }
    Ok(())
}

/// Plain `http` authorization URLs are only acceptable for local development
/// servers: an OAuth code exchange over the network would leak tokens.
fn is_loopback_oauth_host(host: &str) -> bool {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return true;
    }
    let ip_candidate = lower
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&lower);
    ip_candidate
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

/// Start OAuth for an HTTP MCP server: discovers the authorization server,
/// registers Gospel as a client dynamically, and binds a loopback redirect
/// listener. `auth_url` is what to open in the browser.
pub async fn start_mcp_oauth(server: &McpServer) -> Result<McpOAuthFlow, String> {
    let url = server
        .url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "This server does not use HTTP transport.".to_string())?
        .to_string();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("Failed to start OAuth callback listener: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");

    let mut state = OAuthState::new(url, None)
        .await
        .map_err(|e| format!("OAuth discovery failed: {e}"))?;
    let mut request = rmcp::transport::auth::AuthorizationRequest::new(redirect_uri);
    request.client_name = Some("Gospel".into());
    state
        .start_authorization(request)
        .await
        .map_err(|e| format!("OAuth setup failed: {e}"))?;
    let auth_url = state
        .get_authorization_url()
        .await
        .map_err(|e| format!("OAuth setup failed: {e}"))?;
    validate_oauth_auth_url(&auth_url)?;
    Ok(McpOAuthFlow {
        state,
        auth_url,
        listener,
    })
}

impl McpOAuthFlow {
    /// Wait for the browser redirect, exchange the code, persist credentials,
    /// and leave the flow ready for a normal `connect_and_report`.
    pub async fn wait_for_callback(mut self, server_id: &str) -> Result<(), String> {
        let callback_url = tokio::time::timeout(
            OAUTH_CALLBACK_TIMEOUT,
            accept_oauth_callback(&self.listener),
        )
        .await
        .map_err(|_| "Sign-in timed out.".to_string())??;
        // rmcp completes the state transition inside handle_callback_url.
        self.state
            .handle_callback_url(&callback_url)
            .await
            .map_err(|e| format!("OAuth callback was rejected: {e}"))?;
        let (client_id, token_response) = self
            .state
            .get_credentials()
            .await
            .map_err(|e| format!("OAuth credential capture failed: {e}"))?;
        crate::mcp_credentials::store_oauth_credentials(
            server_id,
            rmcp::transport::auth::StoredCredentials::new(
                client_id,
                token_response,
                Vec::new(),
                Some(
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs(),
                ),
            ),
        )
        .map_err(|e| format!("Failed to store OAuth credentials: {e}"))?;
        Ok(())
    }
}

/// Accept loopback requests until a valid `/callback` request arrives,
/// ignoring empty preconnects and returning 404 for non-callback paths.
/// Responds to the valid callback with a plain "close this tab" page.
async fn accept_oauth_callback(listener: &tokio::net::TcpListener) -> Result<String, String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const MAX_REQUEST_BYTES: usize = 8192;
    const PER_CONNECTION_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
    const NOT_FOUND_RESPONSE: &str =
        "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
    const OK_RESPONSE: &str = "HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: 146\r\nconnection: close\r\n\r\n<!doctype html><title>Gospel sign-in complete</title><body style=\"font-family:system-ui;padding:2rem\">Sign-in complete. You can close this tab and return to Gospel.</body>";

    let port = listener.local_addr().map_err(|e| e.to_string())?.port();

    loop {
        let (mut stream, _peer) = listener
            .accept()
            .await
            .map_err(|e| format!("OAuth callback listener failed: {e}"))?;

        let read_result = tokio::time::timeout(PER_CONNECTION_READ_TIMEOUT, async {
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let remaining = MAX_REQUEST_BYTES.saturating_sub(buffer.len());
                if remaining == 0 {
                    break;
                }
                let to_read = remaining.min(chunk.len());
                match stream.read(&mut chunk[..to_read]).await {
                    Ok(0) => break,
                    Ok(n) => {
                        buffer.extend_from_slice(&chunk[..n]);
                        if buffer.windows(2).any(|w| w == b"\r\n") || buffer.contains(&b'\n') {
                            break;
                        }
                    }
                    Err(_) => {
                        buffer.clear();
                        break;
                    }
                }
            }
            buffer
        })
        .await;

        let Ok(buffer) = read_result else {
            let _ = stream.shutdown().await;
            continue;
        };
        if buffer.is_empty() {
            let _ = stream.shutdown().await;
            continue;
        }

        let request = String::from_utf8_lossy(&buffer);
        let request_line = request.split(['\r', '\n']).next().unwrap_or_default();
        let path = request_line
            .split_whitespace()
            .nth(1)
            .filter(|p| *p == "/callback" || p.starts_with("/callback?"));

        let Some(path) = path else {
            let _ = stream.write_all(NOT_FOUND_RESPONSE.as_bytes()).await;
            let _ = stream.shutdown().await;
            continue;
        };

        let _ = stream.write_all(OK_RESPONSE.as_bytes()).await;
        let _ = stream.shutdown().await;

        return Ok(format!("http://127.0.0.1:{port}{path}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keychain::{isolate_config_home, lock_config_home};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::Notify;

    struct TestServer {
        url: String,
        listing: Arc<Notify>,
        release: Arc<Notify>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    impl TestServer {
        async fn start() -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            let url = format!("{origin}/mcp");
            let listing = Arc::new(Notify::new());
            let release = Arc::new(Notify::new());
            let (started, resume) = (listing.clone(), release.clone());
            let task = tokio::spawn(async move {
                loop {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut request = Vec::new();
                    let body_start = loop {
                        let mut buffer = [0; 4096];
                        let count = stream.read(&mut buffer).await.unwrap();
                        assert_ne!(count, 0);
                        request.extend_from_slice(&buffer[..count]);
                        if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                            break end + 4;
                        }
                    };
                    let headers = String::from_utf8_lossy(&request[..body_start]);
                    let length: usize = headers
                        .lines()
                        .find_map(|line| {
                            let (key, value) = line.split_once(':')?;
                            key.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse().unwrap())
                        })
                        .unwrap_or(0);
                    let is_post = headers.starts_with("POST ");
                    let path = headers
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or_default()
                        .split('?')
                        .next()
                        .unwrap_or_default()
                        .to_string();
                    while request.len() < body_start + length {
                        let mut buffer = [0; 4096];
                        let count = stream.read(&mut buffer).await.unwrap();
                        assert_ne!(count, 0);
                        request.extend_from_slice(&buffer[..count]);
                    }
                    let (status, body) = match (is_post, path.as_str()) {
                        (false, "/.well-known/oauth-authorization-server/mcp") => (
                            "200 OK",
                            serde_json::json!({
                                "issuer": format!("{origin}/mcp"),
                                "authorization_endpoint": format!("{origin}/authorize"),
                                "token_endpoint": format!("{origin}/token"),
                                "registration_endpoint": format!("{origin}/register"),
                                "response_types_supported": ["code"],
                                "code_challenge_methods_supported": ["S256"],
                            })
                            .to_string(),
                        ),
                        (true, "/register") => (
                            "201 Created",
                            serde_json::json!({"client_id": "test-client", "redirect_uris": []})
                                .to_string(),
                        ),
                        (true, "/token") => (
                            "200 OK",
                            serde_json::json!({
                                "access_token": "test-access-token",
                                "token_type": "Bearer",
                                "expires_in": 3600,
                            })
                            .to_string(),
                        ),
                        (false, _) => ("404 Not Found", String::new()),
                        (true, _) => {
                            let message: serde_json::Value =
                                serde_json::from_slice(&request[body_start..body_start + length])
                                    .unwrap();
                            let result = match message["method"].as_str().unwrap() {
                                "initialize" => Some(serde_json::json!({
                                    "protocolVersion": message["params"]["protocolVersion"],
                                    "capabilities": {"tools": {}},
                                    "serverInfo": {"name": "test", "version": "1"},
                                })),
                                "tools/list" => {
                                    started.notify_one();
                                    resume.notified().await;
                                    Some(serde_json::json!({"tools": [{
                                        "name": "search", "inputSchema": {"type": "object"},
                                        "annotations": {"readOnlyHint": true},
                                    }]}))
                                }
                                "notifications/initialized" => None,
                                other => panic!("unexpected MCP request: {other}"),
                            };
                            match result {
                                Some(result) => (
                                    "200 OK",
                                    serde_json::json!({
                                        "jsonrpc": "2.0", "id": message["id"], "result": result,
                                    })
                                    .to_string(),
                                ),
                                None => ("202 Accepted", String::new()),
                            }
                        }
                    };
                    let response = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                    stream.write_all(response.as_bytes()).await.unwrap();
                    stream.shutdown().await.unwrap();
                }
            });
            Self {
                url,
                listing,
                release,
                task,
            }
        }
    }

    fn enabled_server(store: &AppConfigStore, url: &str) -> McpServer {
        let server = store
            .create_mcp_server(mcp::CreateMcpServerRequest {
                display_name: "Test".into(),
                transport: Some(MCP_TRANSPORT_HTTP.into()),
                url: Some(url.into()),
                ..Default::default()
            })
            .unwrap();
        store.trust_mcp_server(&server.id).unwrap();
        store
            .set_mcp_server_enabled(mcp::MCP_KIND_CUSTOM, &server.id, true)
            .unwrap()
    }

    #[test]
    fn mcp_oauth_callback_completes_and_stores_credentials() {
        let _lock = lock_config_home();
        let dir = tempfile::tempdir().unwrap();
        let _home = isolate_config_home(dir.path());
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let oauth_server = TestServer::start().await;
            let store = AppConfigStore::in_memory_for_test().unwrap();
            let server = enabled_server(&store, &oauth_server.url);
            let flow = start_mcp_oauth(&server).await.unwrap();
            let callback_addr = flow.listener.local_addr().unwrap();
            let state = flow
                .auth_url
                .split('&')
                .find_map(|parameter| parameter.strip_prefix("state="))
                .unwrap()
                .to_string();
            let waiting = tokio::spawn(async move { flow.wait_for_callback("test-server").await });
            let mut callback = tokio::net::TcpStream::connect(callback_addr).await.unwrap();
            callback
                .write_all(
                    format!(
                        "GET /callback?code=test-code&state={state} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();

            let result = waiting.await.unwrap();
            assert!(result.is_ok(), "OAuth callback failed: {result:?}");
            assert!(crate::mcp_credentials::has_oauth_credentials("test-server"));
        });
    }

    #[test]
    fn pending_connect_cannot_survive_disable_revoke_or_delete() {
        let _lock = lock_config_home();
        let dir = tempfile::tempdir().unwrap();
        let _home = isolate_config_home(dir.path());
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            for action in ["disable", "revoke", "delete"] {
                let remote = TestServer::start().await;
                let store = Arc::new(AppConfigStore::in_memory_for_test().unwrap());
                let runtime = Arc::new(McpRuntime::new());
                let server = enabled_server(&store, &remote.url);
                let connecting = {
                    let (runtime, store, id) = (runtime.clone(), store.clone(), server.id.clone());
                    tokio::spawn(async move { runtime.connect_and_report(&store, &id).await })
                };
                tokio::time::timeout(std::time::Duration::from_secs(5), remote.listing.notified())
                    .await
                    .unwrap();
                match action {
                    "disable" => {
                        store
                            .set_mcp_server_enabled(mcp::MCP_KIND_CUSTOM, &server.id, false)
                            .unwrap();
                    }
                    "revoke" => {
                        store.revoke_trust_mcp_server(&server.id).unwrap();
                    }
                    _ => {}
                }
                let stopping = async {
                    if action == "delete" {
                        runtime.delete_server(&store, &server.id).await
                    } else {
                        runtime
                            .connect_and_report(&store, &server.id)
                            .await
                            .map(|_| ())
                    }
                };
                tokio::pin!(stopping);
                assert!(futures::poll!(stopping.as_mut()).is_pending());
                remote.release.notify_one();
                connecting.await.unwrap().unwrap();
                stopping.await.unwrap();
                assert!(runtime.connections.lock().await.is_empty(), "{action}");
                // A startup refresh queued before the change must also read current state.
                let refreshed = runtime.connect_and_report(&store, &server.id).await;
                if action == "delete" {
                    assert!(matches!(
                        refreshed,
                        Err(AppConfigError::McpServerNotFound(_))
                    ));
                } else {
                    assert_ne!(refreshed.unwrap().health, MCP_HEALTH_CONNECTED);
                }
                assert!(runtime.connections.lock().await.is_empty());
            }
        });
    }

    #[test]
    fn denied_mcp_tool_returns_an_approval_denied_result() {
        use crate::approval_broker::{ApprovalDecision, ApprovalEventEmitter, ApprovalResolution};
        use rig::tool::ToolContext;
        use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

        struct ApprovalEvents(UnboundedSender<ApprovalRequest>);
        impl ApprovalEventEmitter for ApprovalEvents {
            fn emit_requested(&self, request: &ApprovalRequest) {
                let _ = self.0.send(request.clone());
            }
            fn emit_resolved(&self, _: &ApprovalResolution) {}
        }

        let _lock = lock_config_home();
        let dir = tempfile::tempdir().unwrap();
        let _home = isolate_config_home(dir.path());
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let remote = TestServer::start().await;
            let store = AppConfigStore::in_memory_for_test().unwrap();
            let server = enabled_server(&store, &remote.url);
            let runtime = McpRuntime::new();
            remote.release.notify_one();
            runtime
                .connect_and_report(&store, &server.id)
                .await
                .unwrap();
            let peer = runtime.connections.lock().await[&server.id]
                .service
                .peer()
                .clone();
            let (send, mut requested) = unbounded_channel();
            let broker = Arc::new(ApprovalBroker::new(Arc::new(ApprovalEvents(send))));
            let tool = rmcp::model::Tool::new("mutate", "test", Arc::new(Default::default()));
            let tool = RegisteredTool::from_dynamic(
                build_session_tool(&server.id, "test", tool, peer, broker.clone(), None).unwrap(),
            );
            let execution = tokio::spawn(async move {
                tool.execute("{}".to_string(), &mut ToolContext::default())
                    .await
            });
            let request = tokio::time::timeout(std::time::Duration::from_secs(5), requested.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(broker.resolve(&request.id, ApprovalDecision::Deny));
            let result = execution.await.unwrap();
            assert!(result.is_error());
            let summary = crate::llm::tool_result_summary(result.output().as_content());
            let payload: serde_json::Value = serde_json::from_str(&summary).unwrap();
            assert_eq!(payload["success"], false);
            assert_eq!(payload["reason"], "approval_denied");
            assert_eq!(payload["rule"], format!("mcp://{}/mutate", server.id));
        });
    }

    #[test]
    fn tool_names_remain_distinct_after_normalization_and_truncation() {
        let names = [
            registered_tool_name("one", "github", "search"),
            registered_tool_name("two", "github", "search"),
            registered_tool_name("one", "github", "search/a"),
            registered_tool_name("one", "github", "search?a"),
            registered_tool_name("one", "github", &format!("{}a", "x".repeat(100))),
            registered_tool_name("one", "github", &format!("{}b", "x".repeat(100))),
        ];
        assert_eq!(
            names.iter().collect::<std::collections::HashSet<_>>().len(),
            names.len()
        );
        for name in names {
            assert!(name.len() <= 64);
            assert!(ToolName::new(name).is_ok());
        }
    }

    #[test]
    fn expired_stored_oauth_credentials_require_sign_in() {
        let _lock = lock_config_home();
        let dir = tempfile::tempdir().unwrap();
        let _home = isolate_config_home(dir.path());
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let remote = TestServer::start().await;
            let store = AppConfigStore::in_memory_for_test().unwrap();
            let server = enabled_server(&store, &remote.url);
            let credentials = serde_json::from_value(serde_json::json!({
                "client_id": "test-client",
                "token_response": {
                    "access_token": "expired", "token_type": "Bearer", "expires_in": 1,
                },
                "token_received_at": 1,
            }))
            .unwrap();
            crate::mcp_credentials::store_oauth_credentials(&server.id, credentials).unwrap();
            let updated = McpRuntime::new()
                .connect_and_report(&store, &server.id)
                .await
                .unwrap();
            assert_eq!(
                updated.health, MCP_HEALTH_AUTH_REQUIRED,
                "{:?}",
                updated.last_error_summary
            );
            assert_eq!(updated.auth_status, mcp::MCP_AUTH_REQUIRED);
            assert!(crate::mcp_credentials::has_oauth_credentials(&server.id));
        });
    }

    #[test]
    fn missing_local_executable_preserves_its_error_even_when_name_contains_401() {
        let _lock = lock_config_home();
        let dir = tempfile::tempdir().unwrap();
        let _home = isolate_config_home(dir.path());
        let store = AppConfigStore::in_memory_for_test().unwrap();
        let server = store
            .create_mcp_server(mcp::CreateMcpServerRequest {
                display_name: "Missing local executable".into(),
                command: dir
                    .path()
                    .join("missing-mcp-401")
                    .to_string_lossy()
                    .into_owned(),
                ..Default::default()
            })
            .unwrap();
        store.trust_mcp_server(&server.id).unwrap();
        store
            .set_mcp_server_enabled(mcp::MCP_KIND_CUSTOM, &server.id, true)
            .unwrap();
        let updated = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(McpRuntime::new().connect_and_report(&store, &server.id))
            .unwrap();
        assert_eq!(updated.health, MCP_HEALTH_NOT_CONNECTED);
        assert_eq!(updated.auth_status, mcp::MCP_AUTH_NONE);
        assert_eq!(
            updated.last_error_summary,
            Some(format!(
                "Executable was not found: {}",
                server.command.unwrap(),
            ))
        );
    }

    #[test]
    fn http_auth_challenges_and_oauth_failures_are_sign_in_errors() {
        use rmcp::transport::auth::AuthError;
        use rmcp::transport::streamable_http_client::{AuthRequiredError, StreamableHttpError};
        let errors = [
            StreamableHttpError::<std::io::Error>::Auth(AuthError::AuthorizationRequired),
            StreamableHttpError::AuthRequired(AuthRequiredError::new("Bearer".into())),
        ];
        for error in errors {
            assert!(looks_like_auth_required(&format!(
                "MCP handshake failed: {error}"
            )));
        }
        assert!(!looks_like_auth_required("Connection timed out"));
    }

    #[test]
    fn failure_update_sets_auth_required_without_redundant_error_summary() {
        let _lock = lock_config_home();
        let dir = tempfile::tempdir().unwrap();
        let _home = isolate_config_home(dir.path());
        let store = AppConfigStore::in_memory_for_test().unwrap();
        let server = enabled_server(&store, "https://example.com/mcp");

        let auth_update = failure_update(&server, "MCP handshake failed: 401 Unauthorized");
        assert_eq!(auth_update.health, MCP_HEALTH_AUTH_REQUIRED);
        assert_eq!(auth_update.last_error_summary, None);

        let timeout_update = failure_update(&server, "Connection timed out");
        assert_eq!(timeout_update.health, MCP_HEALTH_NOT_CONNECTED);
        assert_eq!(
            timeout_update.last_error_summary,
            Some("Connection timed out".into())
        );
    }

    #[test]
    fn validate_oauth_auth_url_accepts_https_and_http() {
        assert!(
            validate_oauth_auth_url("https://auth.example.com/authorize?client_id=abc").is_ok()
        );
        assert!(validate_oauth_auth_url("http://127.0.0.1:8080/authorize").is_ok());
    }

    #[test]
    fn validate_oauth_auth_url_restricts_plain_http_to_loopback() {
        for url in [
            "http://localhost:8080/authorize",
            "http://localhost/authorize",
            "http://127.0.0.1:8080/authorize",
            "http://[::1]:8080/authorize",
        ] {
            assert!(
                validate_oauth_auth_url(url).is_ok(),
                "expected loopback http URL to be accepted: {url}"
            );
        }
        for url in [
            "http://example.com/authorize",
            "http://192.168.1.10/authorize",
            "http://[fd00::1]/authorize",
        ] {
            assert!(
                validate_oauth_auth_url(url).is_err(),
                "expected remote http URL to be rejected: {url}"
            );
        }
    }

    #[test]
    fn validate_oauth_auth_url_rejects_unsafe_schemes_and_invalid_urls() {
        let disallowed = [
            ("file:///etc/passwd", "file"),
            ("smb://host/share", "smb"),
            ("javascript:alert(1)", "javascript"),
            ("ssh://host", "ssh"),
        ];
        for (url, expected_scheme) in disallowed {
            let err = validate_oauth_auth_url(url)
                .expect_err(&format!("expected disallowed scheme error for {url}"));
            assert!(
                err.contains(expected_scheme),
                "expected scheme '{expected_scheme}' in error: {err}"
            );
        }

        let invalid = ["https://user:pass@example.com/auth", "", "/relative/path"];
        for url in invalid {
            assert!(
                validate_oauth_auth_url(url).is_err(),
                "expected error for invalid URL: {url}"
            );
        }
    }

    #[tokio::test]
    async fn accept_oauth_callback_ignores_empty_preconnect_and_favicon_before_callback() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move { accept_oauth_callback(&listener).await });

        // 1. Speculative 0-byte preconnect that closes immediately.
        {
            let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            drop(stream);
        }

        // 2. Stray /favicon.ico request should receive 404 and keep listener open.
        {
            let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            stream
                .write_all(b"GET /favicon.ico HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                .await
                .unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).await.unwrap();
            assert!(
                response.starts_with("HTTP/1.1 404 Not Found\r\n"),
                "unexpected favicon response: {response}"
            );
        }

        // 3. Valid /callback request should receive 200 and complete the accept loop.
        {
            let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            stream
                .write_all(b"GET /callback?code=abc&state=xyz HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                .await
                .unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).await.unwrap();
            assert!(
                response.starts_with("HTTP/1.1 200 OK\r\n"),
                "unexpected callback response: {response}"
            );
        }

        let callback_url = server.await.unwrap().unwrap();
        assert_eq!(
            callback_url,
            format!(
                "http://127.0.0.1:{}/callback?code=abc&state=xyz",
                addr.port()
            )
        );
    }

    #[tokio::test]
    async fn accept_oauth_callback_handles_fragmented_request_line() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move { accept_oauth_callback(&listener).await });

        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(b"GET /call").await.unwrap();
        stream.flush().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        stream
            .write_all(b"back?code=split HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .await
            .unwrap();
        stream.flush().await.unwrap();

        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        assert!(
            response.starts_with("HTTP/1.1 200 OK\r\n"),
            "unexpected fragmented callback response: {response}"
        );

        let callback_url = server.await.unwrap().unwrap();
        assert_eq!(
            callback_url,
            format!("http://127.0.0.1:{}/callback?code=split", addr.port())
        );
    }
}
