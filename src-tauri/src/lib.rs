#![recursion_limit = "2048"]

use std::sync::Arc;

mod acp;
mod agent_runtime;
mod agents;
mod app_config;
pub mod approval_broker;
mod bounty;
mod browser;
mod browser_profile;
mod conversation;
mod copilot_models;
mod credential_failure;
mod git_context;
mod grok_oauth;
mod harness_plan;
mod harness_profile;
mod json_utils;
pub mod keychain;
mod llm;
pub mod mcp;
mod mcp_credentials;
mod mcp_runtime;
mod models;
mod oauth;
mod provider_client;
mod provider_credentials;
mod provider_token_store;
mod providers;
mod review;
mod session_actions;
pub mod session_store;
mod session_turn;
mod shell_environment;
mod shell_tools;
mod skill_opt;
pub mod skills;
mod subagent;
pub mod subprocess_output;
pub(crate) mod symlink_guard;
mod text_utils;
pub mod trace;
pub mod verification;
mod workspace_tools;

#[cfg(not(test))]
mod model_fetch;

#[cfg(test)]
mod ipc_tests;

#[cfg(test)]
mod model_fetch {
    use crate::models::{ModelInfoWithFreshness, ModelRegistry};

    pub async fn fetch_models_for_provider(
        provider: &str,
        _api_key: Option<&str>,
        _force_refresh: bool,
    ) -> ModelInfoWithFreshness {
        ModelInfoWithFreshness {
            models: crate::providers::custom_provider(provider)
                .map(|custom| crate::provider_client::custom_manual_models(&custom))
                .unwrap_or_else(|| ModelRegistry::hardcoded_models_for(provider)),
            is_fresh: true,
            error_kind: None,
            error_detail: None,
        }
    }
}

use app_config::{AppConfigError, AppConfigState, AppConfigStore, Workspace};
use approval_broker::{
    ApprovalBroker, ApprovalDecision, ApprovalEventEmitter, ApprovalPolicyPayload, ApprovalRequest,
    ApprovalResolution, AutonomyMode,
};
use futures::{stream, StreamExt};
use llm::LlmError;
use models::{ModelInfo, ModelRegistry};
use oauth::OauthChallenge;
use serde::Serialize;
use session_store::{
    ArchiveMaintenanceResult, ArchivePolicy, ArchiveSessionsBatchResult, ArchiveStats,
    ArchivedSessionRecord, DeleteArchivedSessionsBatchResult, RestoreArchivedSessionsBatchResult,
    SessionBatchFailure, SessionDetail, SessionRecord, SessionStore, SessionStoreState,
};
use shell_tools::{CommandApproval, CommandApprovalFuture, CommandApprovalRequest};
use skills::SkillSummary;
use std::sync::LazyLock;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::Mutex,
};
use tauri::{Emitter, Manager};
use tauri_plugin_dialog::DialogExt;
use trace::TraceState;
use workspace_tools::{
    ExternalPathApproval, ExternalPathApprovalFuture, ExternalPathApprovalRequest, PathKind,
};

static REJECTION_STORE_LOCK: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

pub struct SkillCache {
    pub loader: skills::SkillLoader,
}

impl SkillCache {
    fn new() -> Self {
        Self {
            loader: skills::SkillLoader::new(),
        }
    }
}

pub struct AgentCache {
    pub loader: agents::AgentLoader,
}

impl AgentCache {
    fn new() -> Self {
        Self {
            loader: agents::AgentLoader::new(),
        }
    }
}

/// Tauri-managed state wrapping the single [`ApprovalBroker`] that owns every
/// pending agent-action approval. The broker outlives any individual command
/// or stream so the frontend can resolve requests issued during streaming.
pub struct ApprovalBrokerState {
    inner: Mutex<Option<Arc<ApprovalBroker>>>,
}

/// A Session stays busy from registration through its last turn's persistence.
pub struct StreamingRunHandles {
    inner: Mutex<StreamingRunRegistry>,
}

struct StreamingRunRegistry {
    by_session: HashMap<String, VecDeque<Arc<StreamingRun>>>,
    by_run: HashMap<String, RunCancel>,
    // A cancel can arrive before its invoke has registered. Run ids are
    // UUIDs, so never-claimed tombstones are negligible and need no expiry;
    // registration consumes one.
    tombstones: HashSet<String>,
}

#[cfg(test)]
impl StreamingRunRegistry {
    fn is_empty(&self) -> bool {
        self.by_session.is_empty() && self.by_run.is_empty()
    }

    fn contains_key(&self, session_id: &str) -> bool {
        self.by_session.contains_key(session_id)
    }
}

struct StreamingRun {
    abort: futures::future::AbortHandle,
    ready: tokio::sync::Notify,
}

struct RunCancel {
    abort: futures::future::AbortHandle,
    session_id: Option<String>,
}

struct RunRegistration<'a> {
    registry: &'a StreamingRunHandles,
    run_id: String,
    // None means sessionless: no FIFO entry and no mutation-exclusion key.
    session_id: Option<String>,
    run: Arc<StreamingRun>,
}

impl Drop for RunRegistration<'_> {
    fn drop(&mut self) {
        let mut handles = self.registry.lock();
        handles.by_run.remove(&self.run_id);
        let Some(session_id) = &self.session_id else {
            return;
        };
        let queue = handles
            .by_session
            .get_mut(session_id)
            .expect("registered session");
        let index = queue
            .iter()
            .position(|run| Arc::ptr_eq(run, &self.run))
            .expect("registered turn");
        queue.remove(index);
        if queue.is_empty() {
            handles.by_session.remove(session_id);
        } else if index == 0 {
            queue[0].ready.notify_one();
        }
    }
}

impl StreamingRunHandles {
    fn new() -> Self {
        Self {
            inner: Mutex::new(StreamingRunRegistry {
                by_session: HashMap::new(),
                by_run: HashMap::new(),
                tombstones: HashSet::new(),
            }),
        }
    }

    // Recover a poisoned lock like the neighboring ACP registry does: the
    // registry itself is only mutated in short non-panicking critical
    // sections, so the map stays consistent even if a mutation closure
    // panicked while holding it. Panicking here instead would turn a
    // RAII drop during unwinding into a process abort.
    fn lock(&self) -> std::sync::MutexGuard<'_, StreamingRunRegistry> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn register<'a>(
        &'a self,
        session_id: Option<&str>,
        run_id: &str,
        abort: futures::future::AbortHandle,
    ) -> RunRegistration<'a> {
        let session_key = session_id.map(str::to_owned);
        let run = Arc::new(StreamingRun {
            abort,
            ready: tokio::sync::Notify::new(),
        });
        let mut handles = self.lock();
        if let Some(sid) = session_id {
            let queue = handles.by_session.entry(sid.to_owned()).or_default();
            if let Some(previous) = queue.back() {
                previous.abort.abort();
            } else {
                run.ready.notify_one();
            }
            queue.push_back(Arc::clone(&run));
        } else {
            // Sessionless turns have no FIFO or mutation-exclusion key; their
            // registration exists only so cancel_run can target them.
            run.ready.notify_one();
        }
        handles.by_run.insert(
            run_id.to_owned(),
            RunCancel {
                abort: run.abort.clone(),
                session_id: session_key.clone(),
            },
        );
        if handles.tombstones.remove(run_id) {
            run.abort.abort();
        }
        RunRegistration {
            registry: self,
            run_id: run_id.to_owned(),
            session_id: session_key,
            run,
        }
    }

    fn cancel(&self, session_id: &str) {
        let handles = self.lock();
        if let Some(run) = handles
            .by_session
            .get(session_id)
            .and_then(|queue| queue.back())
        {
            run.abort.abort();
        }
    }

    fn cancel_run(&self, run_id: &str) {
        let mut handles = self.lock();
        if let Some(cancel) = handles.by_run.get(run_id) {
            if let Some(session_id) = &cancel.session_id {
                debug_assert!(handles.by_session.contains_key(session_id));
            }
            cancel.abort.abort();
        } else {
            handles.tombstones.insert(run_id.to_owned());
        }
    }

    async fn run_turn<T>(
        &self,
        session_id: Option<&str>,
        run_id: &str,
        turn: impl std::future::Future<Output = T>,
        on_cancel: impl FnOnce() -> T,
    ) -> T {
        let (abort, registration) = futures::future::AbortHandle::new_pair();
        let guard = self.register(session_id, run_id, abort);
        // Even a cancelled successor must record its stop after its predecessor.
        guard.run.ready.notified().await;
        let result = futures::future::Abortable::new(turn, registration).await;
        result.unwrap_or_else(|_| on_cancel())
    }

    /// Refuse if any of `session_ids` has a pending or settling turn;
    /// otherwise run `mutate` while holding the handle lock.
    ///
    /// A session key covers its whole FIFO: from registration, through a
    /// cancellation signal, until the last turn's cancellation save has
    /// settled and its registration drops. `complete_streaming` registers a
    /// turn before the turn first reads its session, so holding the lock
    /// across the check and the mutation means a turn either registers first
    /// (and we refuse) or starts after the mutation (and sees the session
    /// already gone).
    fn mutate_if_idle<'a, T>(
        &self,
        session_ids: impl IntoIterator<Item = &'a str>,
        mutate: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let handles = self.lock();
        if session_ids
            .into_iter()
            .any(|session_id| handles.by_session.contains_key(session_id))
        {
            return Err(
                "session has an in-flight turn; cancel it or wait for it to finish".to_string(),
            );
        }
        let result = mutate();
        drop(handles);
        result
    }

    /// Run `mutate` with the ids of sessions that have a pending or settling
    /// turn, holding the handle lock so no new turn registers until it
    /// returns. See `mutate_if_idle` for why holding the lock closes the race.
    fn mutate_excluding_in_flight<T>(&self, mutate: impl FnOnce(&HashSet<String>) -> T) -> T {
        let handles = self.lock();
        let in_flight: HashSet<String> = handles.by_session.keys().cloned().collect();
        let result = mutate(&in_flight);
        drop(handles);
        result
    }
}

impl ApprovalBrokerState {
    fn new() -> Self {
        Self {
            inner: Mutex::new(None),
        }
    }

    /// Install the broker once the Tauri app handle is available (called from
    /// the `setup` hook). Replaces any prior broker; in practice there is
    /// only ever one because Tauri state is constructed once per process.
    fn install(&self, broker: Arc<ApprovalBroker>) {
        let mut guard = self.inner.lock().expect("approval broker state poisoned");
        *guard = Some(broker);
    }

    /// Borrow the broker, returning an error if it has not been installed yet
    /// (e.g. if a command fires before `setup` runs).
    pub fn broker(&self) -> Result<Arc<ApprovalBroker>, String> {
        self.inner
            .lock()
            .expect("approval broker state poisoned")
            .clone()
            .ok_or_else(|| "Approval broker is unavailable".to_string())
    }
}

/// Tauri emitter that forwards broker events to the webview as
/// `approval-requested` / `approval-resolved`. The broker is intentionally
/// decoupled from Tauri; this adapter is the only place that knows about it.
struct TauriApprovalEventEmitter<R: tauri::Runtime> {
    app: tauri::AppHandle<R>,
}

impl<R: tauri::Runtime> ApprovalEventEmitter for TauriApprovalEventEmitter<R> {
    fn emit_requested(&self, request: &ApprovalRequest) {
        if let Err(err) = self
            .app
            .emit(approval_broker::APPROVAL_REQUESTED_EVENT, request)
        {
            tracing::warn!(error = %err, "failed to emit approval-requested event");
        }
    }

    fn emit_resolved(&self, resolution: &ApprovalResolution) {
        if let Err(err) = self
            .app
            .emit(approval_broker::APPROVAL_RESOLVED_EVENT, resolution)
        {
            tracing::warn!(error = %err, "failed to emit approval-resolved event");
        }
    }
}

#[derive(Clone)]
struct BrokerExternalPathApproval {
    broker: Arc<ApprovalBroker>,
    /// Owning streaming run; routes the card to its session.
    run_id: Option<String>,
}

impl ExternalPathApproval for BrokerExternalPathApproval {
    fn request_approval<'a>(
        &'a self,
        request: ExternalPathApprovalRequest,
    ) -> ExternalPathApprovalFuture<'a> {
        let broker = self.broker.clone();
        let run_id = self.run_id.clone();
        let reason = match request.kind {
            PathKind::File => "This file is outside the active workspace.",
            PathKind::Directory => "This directory is outside the active workspace.",
            PathKind::Symlink | PathKind::Other => "This path is outside the active workspace.",
        };
        Box::pin(async move {
            broker
                .request(ApprovalRequest::external_path(
                    request.tool_name,
                    request.path,
                    reason,
                    run_id.as_deref(),
                ))
                .await
        })
    }
}

#[derive(Clone)]
struct BrokerCommandApproval {
    broker: Arc<ApprovalBroker>,
    /// Owning streaming run; routes the card to its session.
    run_id: Option<String>,
}

impl CommandApproval for BrokerCommandApproval {
    fn request_approval<'a>(
        &'a self,
        request: CommandApprovalRequest,
    ) -> CommandApprovalFuture<'a> {
        let broker = self.broker.clone();
        let run_id = self.run_id.clone();
        Box::pin(async move {
            let workspace_scoped = request.workspace_scoped;
            broker
                .request(
                    ApprovalRequest::command(
                        request.tool_name,
                        request.command_label,
                        request.reason,
                        request.risk,
                        run_id.as_deref(),
                    )
                    .with_workspace_scope(workspace_scoped),
                )
                .await
        })
    }

    fn permits_restricted(&self) -> bool {
        self.broker.autonomy_mode() == AutonomyMode::Auto
    }
}

#[derive(Debug, Default)]
struct Cli {
    dir: Option<String>,
}

impl Cli {
    fn parse() -> Self {
        let mut dir = None;
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            if arg == "-d" || arg == "--dir" {
                dir = args.next();
            } else if let Some(rest) = arg.strip_prefix("--dir=") {
                dir = Some(rest.to_string());
            }
        }
        Self { dir }
    }
}

#[derive(Serialize)]
struct ApiKeyStatus {
    configured: bool,
}

#[derive(Serialize, Clone)]
struct ProviderAvailability {
    provider: String,
    display_name: String,
    auth_type: String,
    is_custom: bool,
    credentialed: bool,
    visible: bool,
    model_fetch_status: String,
    model_count: usize,
    error_kind: Option<String>,
    error_detail: Option<String>,
}

#[derive(Serialize, Clone)]
struct ModelAvailabilitySnapshot {
    providers: Vec<ProviderAvailability>,
    available_models: Vec<ModelInfo>,
    empty_reason: Option<String>,
    warnings: Vec<String>,
}

pub(crate) fn validate_active_workspace_path(path: &Path) -> Result<(), String> {
    if !path
        .try_exists()
        .map_err(|e| format!("Failed to inspect workspace path {}: {}", path.display(), e))?
    {
        return Err(format!("Workspace path does not exist: {}", path.display()));
    }

    if !path.is_dir() {
        return Err(format!(
            "Workspace path is not a directory: {}",
            path.display()
        ));
    }

    Ok(())
}

#[tauri::command]
async fn set_api_key(provider: String, api_key: String) -> Result<(), String> {
    provider_credentials::store_api_key(&provider, &api_key).map_err(|e| e.to_string())
}

/// A Custom Provider as the settings UI sees it. The API key itself never leaves the
/// credentials store; the UI only learns whether one is saved.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CustomProviderView {
    #[serde(flatten)]
    provider: providers::CustomProvider,
    has_api_key: bool,
}

impl CustomProviderView {
    fn new(provider: providers::CustomProvider) -> Self {
        let has_api_key = provider_credentials::has_api_key(&provider.id);
        Self {
            provider,
            has_api_key,
        }
    }
}

#[tauri::command]
fn list_custom_providers(
    app_config: tauri::State<'_, AppConfigState>,
) -> Result<Vec<CustomProviderView>, String> {
    let custom = app_config_store(app_config.inner())?
        .list_custom_providers()
        .map_err(|e| e.to_string())?;
    Ok(custom.into_iter().map(CustomProviderView::new).collect())
}

#[derive(Debug, Serialize)]
struct CustomProviderSaveResult {
    provider: CustomProviderView,
    warning: Option<String>,
}

fn save_custom_provider_in(
    store: &AppConfigStore,
    id: Option<String>,
    name: String,
    base_url: String,
    models: Vec<String>,
    api_key: Option<String>,
    remove_key: bool,
) -> Result<CustomProviderSaveResult, String> {
    if remove_key && api_key.as_deref().is_some_and(|key| !key.trim().is_empty()) {
        return Err("Cannot replace and remove the API key at the same time".into());
    }
    if id
        .as_deref()
        .is_some_and(|id| !providers::is_custom_provider(id))
    {
        return Err("Custom provider not found".into());
    }
    let provider = store
        .save_custom_provider(providers::CustomProvider {
            id: id.unwrap_or_else(providers::new_custom_provider_id),
            name,
            base_url,
            models,
        })
        .map_err(|e| e.to_string())?;
    let key_update = if remove_key {
        provider_credentials::delete_api_key(&provider.id)
    } else if let Some(key) = api_key.as_deref().filter(|key| !key.trim().is_empty()) {
        provider_credentials::store_api_key(&provider.id, key)
    } else {
        Ok(())
    };
    Ok(CustomProviderSaveResult {
        provider: CustomProviderView::new(provider),
        warning: key_update
            .err()
            .map(|error| format!("Provider saved, but its API key could not be updated: {error}")),
    })
}

#[tauri::command]
fn save_custom_provider(
    app_config: tauri::State<'_, AppConfigState>,
    id: Option<String>,
    name: String,
    base_url: String,
    models: Vec<String>,
    api_key: Option<String>,
    remove_key: bool,
) -> Result<CustomProviderSaveResult, String> {
    save_custom_provider_in(
        app_config_store(app_config.inner())?,
        id,
        name,
        base_url,
        models,
        api_key,
        remove_key,
    )
}

/// Removes the provider row first, then its saved key. A failed row delete leaves the
/// provider fully intact; a key that cannot be removed afterwards is returned as a warning.
fn delete_custom_provider_in(store: &AppConfigStore, id: &str) -> Result<Option<String>, String> {
    if !providers::is_custom_provider(id) {
        return Err("Custom provider not found".into());
    }
    store
        .delete_custom_provider(id)
        .map_err(|error| error.to_string())?;
    Ok(provider_credentials::delete_api_key(id).err().map(|error| {
        format!("Provider removed, but its saved API key could not be deleted: {error}")
    }))
}

#[tauri::command]
fn delete_custom_provider(
    app_config: tauri::State<'_, AppConfigState>,
    id: String,
) -> Result<Option<String>, String> {
    delete_custom_provider_in(app_config_store(app_config.inner())?, &id)
}

#[tauri::command]
fn delete_api_key(provider: String) -> Result<(), String> {
    provider_credentials::delete_api_key(&provider).map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_model_availability(
    app_config: tauri::State<'_, AppConfigState>,
    force_refresh: Option<bool>,
) -> Result<ModelAvailabilitySnapshot, String> {
    let (visibility, warnings) = read_visibility_snapshot(&app_config);
    Ok(build_model_availability(visibility, warnings, force_refresh.unwrap_or(false)).await)
}

#[tauri::command]
fn set_provider_visibility(
    app_config: tauri::State<'_, AppConfigState>,
    provider: String,
    visible: bool,
) -> Result<(), String> {
    match &app_config.store {
        Some(store) => store
            .set_provider_visibility(&provider, visible)
            .map_err(|e| e.to_string()),
        None => Err(app_config
            .init_warning
            .clone()
            .unwrap_or_else(|| "App config store is unavailable".to_string())),
    }
}

#[tauri::command]
fn get_model_preferences(
    app_config: tauri::State<'_, AppConfigState>,
) -> Result<Option<String>, String> {
    app_config_store(app_config.inner())?
        .get_config_value("model_preferences")
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn set_model_preferences(
    app_config: tauri::State<'_, AppConfigState>,
    value: String,
) -> Result<(), String> {
    app_config_store(app_config.inner())?
        .set_config_value("model_preferences", &value)
        .map_err(|e| e.to_string())
}

fn app_config_store(app_config: &AppConfigState) -> Result<&AppConfigStore, String> {
    app_config.store.as_ref().ok_or_else(|| {
        app_config
            .init_warning
            .clone()
            .unwrap_or_else(|| "App config store is unavailable".to_string())
    })
}

#[tauri::command]
fn list_mcp_servers(
    app_config: tauri::State<'_, AppConfigState>,
) -> Result<Vec<mcp::McpServer>, String> {
    app_config_store(app_config.inner())?
        .list_mcp_servers()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn create_mcp_server(
    app_config: tauri::State<'_, AppConfigState>,
    request: mcp::CreateMcpServerRequest,
) -> Result<mcp::McpServer, String> {
    app_config_store(app_config.inner())?
        .create_mcp_server(request)
        .map_err(|e| e.to_string())
}

/// Run the runtime's connect/teardown for a custom server and persist the
/// resulting diagnostics. Built-ins take the sync refresh path instead.
async fn connect_custom_mcp_server(
    store: &AppConfigStore,
    runtime: &mcp_runtime::McpRuntime,
    id: &str,
) -> Result<mcp::McpServer, String> {
    runtime
        .connect_and_report(store, id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn update_mcp_server(
    app_config: tauri::State<'_, AppConfigState>,
    mcp_runtime_state: tauri::State<'_, mcp_runtime::McpRuntime>,
    id: String,
    request: mcp::UpdateMcpServerRequest,
) -> Result<mcp::McpServer, String> {
    let store = app_config_store(app_config.inner())?;
    store
        .update_mcp_server(&id, request)
        .map_err(|e| e.to_string())?;
    // The update may have revoked approval (transport/command/url change);
    // connect_and_report handles that case without contacting anything.
    connect_custom_mcp_server(store, mcp_runtime_state.inner(), &id).await
}

#[tauri::command]
async fn delete_mcp_server(
    app_config: tauri::State<'_, AppConfigState>,
    mcp_runtime_state: tauri::State<'_, mcp_runtime::McpRuntime>,
    id: String,
) -> Result<(), String> {
    mcp_runtime_state
        .delete_server(app_config_store(app_config.inner())?, &id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn set_mcp_server_enabled(
    app_config: tauri::State<'_, AppConfigState>,
    mcp_runtime_state: tauri::State<'_, mcp_runtime::McpRuntime>,
    kind: String,
    id: String,
    enabled: bool,
) -> Result<mcp::McpServer, String> {
    let store = app_config_store(app_config.inner())?;
    let server = store
        .set_mcp_server_enabled(&kind, &id, enabled)
        .map_err(|e| e.to_string())?;
    if kind != mcp::MCP_KIND_CUSTOM {
        return Ok(server);
    }
    connect_custom_mcp_server(store, mcp_runtime_state.inner(), &id).await
}

#[tauri::command]
async fn trust_mcp_server(
    app_config: tauri::State<'_, AppConfigState>,
    mcp_runtime_state: tauri::State<'_, mcp_runtime::McpRuntime>,
    id: String,
) -> Result<mcp::McpServer, String> {
    let store = app_config_store(app_config.inner())?;
    store.trust_mcp_server(&id).map_err(|e| e.to_string())?;
    connect_custom_mcp_server(store, mcp_runtime_state.inner(), &id).await
}

#[tauri::command]
async fn revoke_trust_mcp_server(
    app_config: tauri::State<'_, AppConfigState>,
    mcp_runtime_state: tauri::State<'_, mcp_runtime::McpRuntime>,
    id: String,
) -> Result<mcp::McpServer, String> {
    let store = app_config_store(app_config.inner())?;
    store
        .revoke_trust_mcp_server(&id)
        .map_err(|e| e.to_string())?;
    connect_custom_mcp_server(store, mcp_runtime_state.inner(), &id).await
}

#[tauri::command]
async fn refresh_mcp_server(
    app_config: tauri::State<'_, AppConfigState>,
    mcp_runtime_state: tauri::State<'_, mcp_runtime::McpRuntime>,
    kind: String,
    id: String,
) -> Result<mcp::McpServer, String> {
    let store = app_config_store(app_config.inner())?;
    if kind == mcp::MCP_KIND_CUSTOM {
        return connect_custom_mcp_server(store, mcp_runtime_state.inner(), &id).await;
    }
    let active_workspace_path = store.get_workspace_path().ok().flatten().map(PathBuf::from);
    store
        .refresh_mcp_server(&kind, &id, active_workspace_path.as_deref())
        .map_err(|e| e.to_string())
}

/// Open the provider's OAuth page in the user's browser, then wait for the
/// loopback callback, store the tokens, and connect. Returns the refreshed
/// server row (auth_status becomes "authorized" on success).
#[tauri::command]
async fn start_mcp_server_oauth(
    app: tauri::AppHandle,
    app_config: tauri::State<'_, AppConfigState>,
    mcp_runtime_state: tauri::State<'_, mcp_runtime::McpRuntime>,
    id: String,
) -> Result<mcp::McpServer, String> {
    use tauri_plugin_opener::OpenerExt;

    let store = app_config_store(app_config.inner())?;
    let server = store
        .get_mcp_server(mcp::MCP_KIND_CUSTOM, &id)
        .map_err(|e| e.to_string())?;
    if server.transport != mcp::MCP_TRANSPORT_HTTP {
        return Err("OAuth sign-in is only available for HTTP MCP servers.".to_string());
    }
    if !server.trusted {
        return Err("Approve the server before signing in.".to_string());
    }

    let flow = mcp_runtime::start_mcp_oauth(&server).await?;
    mcp_runtime::validate_oauth_auth_url(&flow.auth_url)?;
    app.opener()
        .open_url(&flow.auth_url, None::<String>)
        .map_err(|e| format!("Failed to open browser: {e}"))?;
    if let Err(error) = flow.wait_for_callback(&id).await {
        // Record the resulting state (typically "sign-in required") so the
        // row reflects reality rather than looking stuck.
        let _ = connect_custom_mcp_server(store, mcp_runtime_state.inner(), &id).await;
        return Err(error);
    }

    connect_custom_mcp_server(store, mcp_runtime_state.inner(), &id).await
}

/// Remove stored OAuth tokens and disconnect. The server stays approved;
/// signing in again is all that is needed to reconnect.
#[tauri::command]
async fn logout_mcp_server_oauth(
    app_config: tauri::State<'_, AppConfigState>,
    mcp_runtime_state: tauri::State<'_, mcp_runtime::McpRuntime>,
    id: String,
) -> Result<mcp::McpServer, String> {
    let store = app_config_store(app_config.inner())?;
    mcp_credentials::delete_oauth_credentials(&id).map_err(|e| e.to_string())?;
    connect_custom_mcp_server(store, mcp_runtime_state.inner(), &id).await
}

#[tauri::command(async)]
fn preview_import_mcp_servers(
    app_config: tauri::State<'_, AppConfigState>,
    source_path: String,
) -> Result<mcp::McpImportPreview, String> {
    app_config_store(app_config.inner())?
        .preview_import_mcp_servers(&source_path)
        .map_err(|e| e.to_string())
}

#[tauri::command(async)]
fn apply_import_mcp_servers(
    app_config: tauri::State<'_, AppConfigState>,
    request: mcp::McpApplyImportRequest,
) -> Result<mcp::McpApplyImportResult, String> {
    app_config_store(app_config.inner())?
        .apply_import_mcp_servers(request)
        .map_err(|e| e.to_string())
}

async fn build_model_availability(
    visibility_by_provider: HashMap<String, bool>,
    warnings: Vec<String>,
    force_refresh: bool,
) -> ModelAvailabilitySnapshot {
    let provider_ids = providers::all_provider_ids();
    for provider in provider_ids
        .iter()
        .filter(|provider| providers::is_acp_provider(provider))
    {
        let _ = acp::probe_auth_status(provider).await;
    }
    let mut providers: Vec<Option<ProviderAvailability>> = vec![None; provider_ids.len()];
    let mut fetch_inputs = Vec::new();
    let mut all_models = Vec::new();

    for (index, provider) in provider_ids.iter().enumerate() {
        let provider = provider.as_str();
        let credentialed = keychain::provider_has_credentials(provider);
        let visible = if credentialed {
            visibility_by_provider
                .get(provider)
                .copied()
                .unwrap_or(true)
        } else {
            false
        };
        let model_count = 0;

        if !credentialed {
            providers[index] = Some(provider_availability(
                provider,
                credentialed,
                visible,
                "not_credentialed".to_string(),
                model_count,
                None,
                None,
            ));
            continue;
        }

        if !visible {
            providers[index] = Some(provider_availability(
                provider,
                credentialed,
                visible,
                "hidden".to_string(),
                model_count,
                None,
                None,
            ));
            continue;
        }

        let api_key = match provider_credentials::api_key_for_model_fetch(provider) {
            Ok(key) => key,
            Err(_) => {
                providers[index] = Some(provider_availability(
                    provider,
                    credentialed,
                    visible,
                    "failed".to_string(),
                    model_count,
                    Some("credentials_unavailable".to_string()),
                    Some("Saved provider credentials could not be read.".to_string()),
                ));
                continue;
            }
        };

        fetch_inputs.push((index, provider.to_string(), api_key));
    }

    let mut fetched = stream::iter(fetch_inputs)
        .map(|(index, provider, api_key)| async move {
            let result = model_fetch::fetch_models_for_provider(
                &provider,
                api_key.as_deref(),
                force_refresh,
            )
            .await;
            let mut provider_models = result.models;
            provider_models.sort_by(|a, b| a.model.cmp(&b.model));
            let model_count = provider_models.len();
            let model_fetch_status =
                provider_model_fetch_status(model_count, result.is_fresh).to_string();
            let availability = provider_availability(
                &provider,
                true,
                true,
                model_fetch_status,
                model_count,
                result.error_kind,
                result.error_detail,
            );
            (index, availability, provider_models)
        })
        .buffer_unordered(4)
        .collect::<Vec<_>>()
        .await;

    fetched.sort_by_key(|(index, _, _)| *index);
    for (index, availability, provider_models) in fetched {
        providers[index] = Some(availability);
        all_models.extend(provider_models);
    }

    let providers: Vec<ProviderAvailability> = providers.into_iter().flatten().collect();
    let empty_reason = availability_empty_reason(&providers, all_models.len());

    ModelAvailabilitySnapshot {
        providers,
        available_models: all_models,
        empty_reason,
        warnings,
    }
}

fn availability_empty_reason(
    providers: &[ProviderAvailability],
    available_model_count: usize,
) -> Option<String> {
    if available_model_count > 0 {
        return None;
    }

    let credentialed: Vec<&ProviderAvailability> =
        providers.iter().filter(|p| p.credentialed).collect();
    if credentialed.is_empty() {
        return Some("no_credentialed_providers".to_string());
    }

    let visible: Vec<&ProviderAvailability> =
        credentialed.into_iter().filter(|p| p.visible).collect();
    if visible.is_empty() {
        return Some("all_credentialed_providers_hidden".to_string());
    }

    if visible.iter().any(|p| p.model_fetch_status == "failed") {
        return Some("model_fetch_failed".to_string());
    }

    Some("no_visible_provider_models".to_string())
}

fn provider_model_fetch_status(model_count: usize, is_fresh: bool) -> &'static str {
    match (model_count, is_fresh) {
        (0, true) => "empty",
        (0, false) => "failed",
        (_, true) => "loaded",
        (_, false) => "stale",
    }
}

fn read_visibility_snapshot(state: &AppConfigState) -> (HashMap<String, bool>, Vec<String>) {
    let mut visibility_by_provider = HashMap::new();
    let mut warnings = Vec::new();

    if let Some(warning) = state.init_warning.clone() {
        warnings.push(warning);
    }

    if let Some(store) = &state.store {
        for provider in providers::all_provider_ids() {
            match store.provider_visibility(&provider) {
                Ok(visible) => {
                    visibility_by_provider.insert(provider, visible);
                }
                Err(e) => warnings.push(format!(
                    "Failed to read provider visibility for {provider}; using default visible: {e}"
                )),
            }
        }
    }

    (visibility_by_provider, warnings)
}

fn provider_availability(
    provider: &str,
    credentialed: bool,
    visible: bool,
    model_fetch_status: String,
    model_count: usize,
    error_kind: Option<String>,
    error_detail: Option<String>,
) -> ProviderAvailability {
    ProviderAvailability {
        provider: provider.to_string(),
        display_name: providers::display_name(provider),
        auth_type: provider_auth_type(provider).to_string(),
        is_custom: providers::is_custom_provider(provider),
        credentialed,
        visible,
        model_fetch_status,
        model_count,
        error_kind,
        error_detail,
    }
}

fn provider_auth_type(provider: &str) -> &'static str {
    ModelRegistry::provider_auth_type(provider)
}

#[cfg(test)]
mod availability_tests {
    // Tests hold the config-home lock across awaits on purpose: it serializes
    // tests that mutate the process-global config-home env var.
    #![allow(clippy::await_holding_lock)]
    use super::*;

    #[test]
    fn provider_status_distinguishes_loaded_stale_empty_and_failed() {
        assert_eq!(provider_model_fetch_status(2, true), "loaded");
        assert_eq!(provider_model_fetch_status(2, false), "stale");
        assert_eq!(provider_model_fetch_status(0, true), "empty");
        assert_eq!(provider_model_fetch_status(0, false), "failed");
    }

    #[test]
    fn empty_reason_prefers_credentials_then_visibility_then_failures() {
        assert_eq!(
            availability_empty_reason(&[], 0).as_deref(),
            Some("no_credentialed_providers")
        );
        let hidden = vec![provider_availability(
            "openai",
            true,
            false,
            "hidden".to_string(),
            0,
            None,
            None,
        )];
        assert_eq!(
            availability_empty_reason(&hidden, 0).as_deref(),
            Some("all_credentialed_providers_hidden")
        );
        let failed = vec![provider_availability(
            "openai",
            true,
            true,
            "failed".to_string(),
            0,
            None,
            None,
        )];
        assert_eq!(
            availability_empty_reason(&failed, 0).as_deref(),
            Some("model_fetch_failed")
        );
        let empty = vec![provider_availability(
            "openai",
            true,
            true,
            "empty".to_string(),
            0,
            None,
            None,
        )];
        assert_eq!(
            availability_empty_reason(&empty, 0).as_deref(),
            Some("no_visible_provider_models")
        );
        assert_eq!(availability_empty_reason(&empty, 1), None);
    }

    #[tokio::test]
    async fn uncredentialed_grok_does_not_contribute_available_models() {
        let _lock = keychain::lock_config_home();
        let dir = tempfile::tempdir().unwrap();
        let _home = keychain::isolate_config_home(dir.path());

        let snapshot =
            build_model_availability(grok_only_visibility(true), Vec::new(), false).await;
        let grok = snapshot
            .providers
            .iter()
            .find(|provider| provider.provider == "grok")
            .expect("Grok should remain a registered provider");

        assert!(!grok.credentialed);
        assert!(!grok.visible);
        assert_eq!(grok.model_fetch_status, "not_credentialed");
        assert_eq!(grok.model_count, 0);
        assert!(!snapshot
            .available_models
            .iter()
            .any(|model| model.provider == "grok"));
    }

    #[tokio::test]
    async fn credentialed_visible_grok_contributes_available_models() {
        let _lock = keychain::lock_config_home();
        let dir = tempfile::tempdir().unwrap();
        let _home = keychain::isolate_config_home(dir.path());
        write_grok_session(dir.path());

        let snapshot =
            build_model_availability(grok_only_visibility(true), Vec::new(), false).await;
        let grok = snapshot
            .providers
            .iter()
            .find(|provider| provider.provider == "grok")
            .expect("Grok should remain a registered provider");
        let grok_models: Vec<_> = snapshot
            .available_models
            .iter()
            .filter(|model| model.provider == "grok")
            .collect();

        assert!(grok.credentialed);
        assert!(grok.visible);
        assert_eq!(grok.model_fetch_status, "loaded");
        assert_eq!(grok.model_count, grok_models.len());
        assert_eq!(
            grok_models
                .iter()
                .map(|model| model.model.as_str())
                .collect::<Vec<_>>(),
            [
                "grok-2-1212",
                "grok-2-vision-1212",
                "grok-3",
                "grok-3-fast",
                "grok-3-mini",
                "grok-3-mini-fast",
                "grok-4-0709"
            ]
        );
        for model in &grok_models {
            match model.model.as_str() {
                "grok-3-mini" | "grok-3-mini-fast" => assert_eq!(
                    model
                        .variants
                        .iter()
                        .map(|variant| variant.id.as_str())
                        .collect::<Vec<_>>(),
                    ["reasoning-low", "reasoning-high"]
                ),
                _ => assert!(
                    model.variants.is_empty(),
                    "{} has no effort levels",
                    model.model
                ),
            }
        }
    }

    #[tokio::test]
    async fn hidden_credentialed_grok_does_not_contribute_available_models() {
        let _lock = keychain::lock_config_home();
        let dir = tempfile::tempdir().unwrap();
        let _home = keychain::isolate_config_home(dir.path());
        write_grok_session(dir.path());

        let snapshot =
            build_model_availability(grok_only_visibility(false), Vec::new(), false).await;
        let grok = snapshot
            .providers
            .iter()
            .find(|provider| provider.provider == "grok")
            .expect("Grok should remain a registered provider");

        assert!(grok.credentialed);
        assert!(!grok.visible);
        assert_eq!(grok.model_fetch_status, "hidden");
        assert_eq!(grok.model_count, 0);
        assert!(!snapshot
            .available_models
            .iter()
            .any(|model| model.provider == "grok"));
    }

    #[tokio::test]
    async fn uncredentialed_xai_does_not_contribute_available_models() {
        let _lock = keychain::lock_config_home();
        let dir = tempfile::tempdir().unwrap();
        let _home = keychain::isolate_config_home(dir.path());

        let visibility = models::ModelRegistry::all_providers()
            .iter()
            .map(|&provider| (provider.to_string(), provider == "xai"))
            .collect();
        let snapshot = build_model_availability(visibility, Vec::new(), false).await;
        let xai = snapshot
            .providers
            .iter()
            .find(|provider| provider.provider == "xai")
            .expect("xAI should be a registered provider");

        assert!(!xai.credentialed);
        assert!(!xai.visible);
        assert_eq!(xai.model_fetch_status, "not_credentialed");
        assert_eq!(xai.model_count, 0);
        assert!(!snapshot
            .available_models
            .iter()
            .any(|model| model.provider == "xai"));
    }

    fn grok_only_visibility(grok_visible: bool) -> HashMap<String, bool> {
        models::ModelRegistry::all_providers()
            .iter()
            .map(|&provider| (provider.to_string(), provider == "grok" && grok_visible))
            .collect()
    }

    fn write_grok_session(config_home: &std::path::Path) {
        let grok_dir = config_home.join("gospel").join("grok");
        std::fs::create_dir_all(&grok_dir).unwrap();
        std::fs::write(
            grok_dir.join("auth.json"),
            r#"{"access_token":"grok-access-token","refresh_token":"grok-refresh-token"}"#,
        )
        .unwrap();
    }
}

#[cfg(test)]
mod workspace_validation_tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn active_workspace_path_must_exist_and_be_directory() {
        let dir = tempdir().unwrap();
        let missing = dir.path().join("missing");
        let file = dir.path().join("workspace-file");
        fs::write(&file, b"not a directory").unwrap();

        assert!(validate_active_workspace_path(dir.path()).is_ok());
        assert!(validate_active_workspace_path(&missing).is_err());
        assert!(validate_active_workspace_path(&file).is_err());
    }
}

struct TauriSessionTurnAdapters<'a> {
    image: Option<String>,
    app: &'a tauri::AppHandle,
    app_config: &'a AppConfigState,
    session_store_state: &'a SessionStoreState,
    trace_state: &'a TraceState,
    skill_cache: &'a SkillCache,
    agent_cache: &'a AgentCache,
    on_event: Arc<tauri::ipc::Channel<serde_json::Value>>,
}

impl session_turn::SessionTurnWorkspace for TauriSessionTurnAdapters<'_> {
    fn active_workspace_selection(&self) -> Option<session_turn::ActiveWorkspaceSelection> {
        match &self.app_config.store {
            Some(store) => store
                .get_active_workspace()
                .ok()
                .flatten()
                .map(|workspace| session_turn::ActiveWorkspaceSelection {
                    id: workspace.id,
                    path: PathBuf::from(workspace.path),
                }),
            None => None,
        }
    }

    fn validate_workspace_path(&self, workspace_path: &Path) -> Result<(), String> {
        validate_active_workspace_path(workspace_path)
    }
}

impl session_turn::SessionTurnCredentials for TauriSessionTurnAdapters<'_> {
    fn api_key(&self, provider: &str) -> Result<String, LlmError> {
        provider_credentials::api_key_for_rig(provider).map_err(|_| LlmError::ApiKeyMissing)
    }
}

impl session_turn::TurnPersistenceAdapter for TauriSessionTurnAdapters<'_> {
    fn activate_draft_if_needed(&self, session_id: &str) -> Result<(), String> {
        match &self.session_store_state.store {
            Some(store) => store
                .activate_draft_if_needed(session_id)
                .map_err(|e| e.to_string()),
            None => Err("session store unavailable".to_string()),
        }
    }

    fn save_turn_success(
        &self,
        session_id: &str,
        _user_prompt: &str,
        assistant_reply: &str,
        model_history: Option<&str>,
    ) -> Result<(), String> {
        match &self.session_store_state.store {
            Some(store) => store
                .persist_turn(session_id, assistant_reply, model_history)
                .map_err(|e| e.to_string()),
            None => Err("session store unavailable".to_string()),
        }
    }

    fn save_turn_failure(
        &self,
        session_id: &str,
        user_prompt: &str,
        error_message: &str,
    ) -> Result<(), String> {
        self.persist_failed_turn(
            session_id,
            user_prompt,
            &LlmError::ProviderError(error_message.to_string()),
        )
    }

    fn save_turn_stopped(
        &self,
        session_id: &str,
        user_prompt: &str,
        stopped_reason: &str,
    ) -> Result<(), String> {
        self.persist_failed_turn(
            session_id,
            user_prompt,
            &LlmError::ControlledStop(stopped_reason.to_string()),
        )
    }
}

impl TauriSessionTurnAdapters<'_> {
    fn persist_failed_turn(
        &self,
        session_id: &str,
        user_prompt: &str,
        error: &LlmError,
    ) -> Result<(), String> {
        let Some(store) = self.session_store_state.store.as_ref() else {
            return Ok(());
        };
        crate::conversation::Conversation::for_session(store, session_id)
            .record_failure(conversation::transcript::FailedTurn {
                display_prompt: user_prompt,
                model_prompt: user_prompt,
                error,
            })
            .map_err(|failure| failure.to_string())
    }
}

impl session_turn::TurnEventEmitter for TauriSessionTurnAdapters<'_> {
    fn emit_event(&self, session_id: &str, run_id: &str, event: &session_turn::SessionTurnEvent) {
        session_turn::SessionTurnEvents::emit_stream_event(self, session_id, "main", run_id, event);
    }
}

impl session_turn::SessionTurnSessions for TauriSessionTurnAdapters<'_> {
    fn validate_workspace_binding(
        &self,
        session_id: &str,
        active_workspace_id: Option<&str>,
    ) -> Result<(), String> {
        match &self.session_store_state.store {
            Some(store) => store
                .validate_workspace_binding(session_id, active_workspace_id)
                .map_err(|e| e.to_string()),
            None => Err("session store unavailable".to_string()),
        }
    }

    fn unresolved_notes(&self, session_id: &str) -> Vec<session_store::SessionNote> {
        match &self.session_store_state.store {
            Some(store) => store.list_unresolved_notes(session_id).unwrap_or_default(),
            None => Vec::new(),
        }
    }

    fn update_model_selection(
        &self,
        session_id: &str,
        provider: &str,
        model: &str,
        variant: Option<&str>,
    ) -> Result<(), String> {
        match &self.session_store_state.store {
            Some(store) => store
                .update_model_selection(session_id, provider, model, variant)
                .map_err(|e| e.to_string()),
            None => Err("session store unavailable".to_string()),
        }
    }
}

impl session_turn::SessionTurnSkills for TauriSessionTurnAdapters<'_> {
    fn load_skills(&self, workspace_path: Option<&Path>) -> Vec<skills::Skill> {
        self.skill_cache.loader.load(workspace_path)
    }
}

impl session_turn::SessionTurnAgents for TauriSessionTurnAdapters<'_> {
    fn load_agents(&self, workspace_path: Option<&Path>) -> Vec<agents::AgentDefinition> {
        self.agent_cache.loader.load(workspace_path)
    }
}

impl session_turn::SessionTurnLlm for TauriSessionTurnAdapters<'_> {
    fn stream_completion<'b>(
        &'b self,
        request: session_turn::SessionTurnStreamRequest<'b>,
        on_event: Box<dyn FnMut(session_turn::SessionTurnEvent) + Send + 'b>,
    ) -> session_turn::SessionTurnFuture<'b, Result<llm::StreamCompletionResult, LlmError>> {
        let mut on_event = on_event;
        Box::pin(async move {
            let broker = self
                .app
                .state::<ApprovalBrokerState>()
                .broker()
                .expect("approval broker is installed during app setup");
            if providers::is_acp_provider(request.provider) {
                if self.image.is_some() {
                    return Err(LlmError::ProviderError(
                        "Image attachments require a non-ACP vision model.".into(),
                    ));
                }
                if request.custom_profile.is_some() {
                    return Err(LlmError::ProviderError(
                        "ACP providers do not support custom agent profiles with Rig-managed toolsets. Select a non-ACP provider for that agent."
                            .to_string(),
                    ));
                }
                let (existing_acp_session_id, fallback_context_summary) =
                    if let (Some(store), Some(sid)) =
                        (&self.session_store_state.store, request.session_id)
                    {
                        let existing_sid =
                            store.get_session(sid).ok().flatten().and_then(|detail| {
                                detail
                                    .acp_session_id_for_backend(request.provider)
                                    .map(str::to_string)
                            });
                        // The seed is needed precisely when `session/load`
                        // fails for an existing Droid session (expired or
                        // evicted), so compute it regardless of whether an
                        // ACP session id is stored.
                        let fallback = conversation::Conversation::for_session(store, sid)
                            .acp_seed_context()
                            .ok()
                            .flatten();
                        (existing_sid, fallback)
                    } else {
                        (None, None)
                    };
                let acp_runs = Arc::clone(&*self.app.state::<Arc<acp::turn::AcpRunRegistry>>());
                return acp::turn::run_acp_turn(
                    acp::turn::AcpTurnRequest {
                        provider: request.provider,
                        prompt: request.prompt,
                        model: request.model,
                        variant: request.variant,
                        api_key: request.api_key,
                        workspace: request.workspace.as_ref(),
                        existing_acp_session_id: existing_acp_session_id.as_deref(),
                        fallback_context_summary: fallback_context_summary.as_deref(),
                        matched_skills_section: request.matched_skills_section.as_deref(),
                        invoked_skill_section: request.invoked_skill_section.as_deref(),
                        memory_section: request.memory_section.as_deref(),
                        gospel_session_id: request.session_id,
                        run_id: request.run_id,
                        approval_broker: Some(broker),
                        run_registry: Some(acp_runs),
                    },
                    move |event| on_event(session_turn::SessionTurnEvent::from(event)),
                )
                .await;
            }
            let external_path_approval: Arc<dyn ExternalPathApproval> =
                Arc::new(BrokerExternalPathApproval {
                    broker: broker.clone(),
                    run_id: request.run_id.map(str::to_string),
                });
            let command_approval: Arc<dyn CommandApproval> = Arc::new(BrokerCommandApproval {
                broker: broker.clone(),
                run_id: request.run_id.map(str::to_string),
            });
            let mcp_tools = self
                .app
                .state::<mcp_runtime::McpRuntime>()
                .session_tools(broker.clone(), request.run_id.map(str::to_string))
                .await;
            let mut skill_script_tool = request.skill_script_tool;
            if let Some(tool) = &mut skill_script_tool {
                tool.command_approval = Some(command_approval.clone());
            }

            llm::stream_completion(
                request.provider,
                request.prompt,
                self.image.as_deref(),
                request.model,
                request.variant,
                request.api_key,
                request.delegate_provider,
                request.delegate_model,
                request.delegate_api_key,
                request.workspace,
                Some(external_path_approval),
                Some(command_approval),
                request.chat_history,
                request.matched_skills_section,
                request.invoked_skill_section,
                request.memory_section,
                skill_script_tool,
                request.custom_profile,
                request.session_id,
                mcp_tools,
                move |event| on_event(session_turn::SessionTurnEvent::from(event)),
            )
            .await
        })
    }
}

impl session_turn::SessionTurnEvents for TauriSessionTurnAdapters<'_> {
    fn emit_stream_event(
        &self,
        session_id: &str,
        role: &str,
        run_id: &str,
        event: &session_turn::SessionTurnEvent,
    ) {
        if let Some(trace_event) = session_turn::trace_event_for_session_turn_event(
            event,
            session_id,
            role,
            trace::current_timestamp(),
        ) {
            self.trace_state.write_event(&trace_event);
        }

        let ui_event = session_turn::ui_event_payload(event, run_id);
        send_stream_event(&self.on_event, ui_event.name, ui_event.payload);
    }

    fn trace_done(
        &self,
        session_id: &str,
        role: &str,
        response_length: usize,
        prompt_tokens: usize,
        response_tokens: usize,
        tool_calls: usize,
    ) {
        self.trace_state.write_event(&trace::TraceEvent::Done {
            session_id: session_id.to_string(),
            role: role.to_string(),
            response_length,
            prompt_tokens,
            response_tokens,
            tool_calls,
            timestamp: trace::current_timestamp(),
        });
    }

    fn trace_error(&self, session_id: &str, role: &str, error: &LlmError) {
        self.trace_state.write_event(&trace::TraceEvent::Error {
            session_id: session_id.to_string(),
            role: role.to_string(),
            error_code: error.to_dto().code,
            error_message: error.to_dto().message,
            timestamp: trace::current_timestamp(),
        });
    }

    fn emit_done(
        &self,
        run_id: &str,
        response: &str,
        prompt_tokens: usize,
        response_tokens: usize,
        tool_calls: usize,
    ) {
        let payload = serde_json::json!({
            "runId": run_id,
            "response": response,
            "prompt_tokens": prompt_tokens,
            "response_tokens": response_tokens,
            "tool_calls": tool_calls,
        });
        send_stream_event(&self.on_event, "llm-done", payload);
    }

    fn emit_error(&self, run_id: &str, error: &LlmError) {
        let dto = error.to_dto();
        let payload = serde_json::json!({
            "runId": run_id,
            "code": dto.code,
            "message": dto.message,
        });
        send_stream_event(&self.on_event, "llm-error", payload);
    }
}

impl session_turn::SessionTurnVerification for TauriSessionTurnAdapters<'_> {
    fn schedule_verification(&self, job: session_turn::VerificationJobRequest) {
        let app = self.app.clone();
        // Register before spawning: worker start and completion order are both arbitrary.
        let ticket = job
            .session_id
            .as_deref()
            .zip(self.session_store_state.store.as_ref())
            .map(|(sid, store)| store.begin_verification(sid));
        tauri::async_runtime::spawn(async move {
            let emit_step = |step: subagent::SubagentStep| {
                let mut ui_event = session_turn::subagent_ui_event_payload(
                    &job.run_id,
                    None,
                    subagent::SubagentKind::Verification,
                    &step,
                );
                ui_event.payload["sessionId"] = serde_json::json!(job.session_id);
                let _ = app.emit(ui_event.name, ui_event.payload);
            };
            emit_step(subagent::SubagentStep::Phase {
                label: "Checking the response".to_string(),
            });
            let result = verification::run_verification(
                &job.provider,
                &job.model,
                &job.api_key,
                &job.workspace,
                &job.response_to_verify,
                &job.user_prompt,
                job.session_id.as_deref(),
                emit_step,
            )
            .await;

            if let Some(ticket) = ticket {
                let session_store_state = app.state::<SessionStoreState>();
                if let Some(ref session_store) = session_store_state.store {
                    if let Err(e) = session_store.finish_verification(ticket, |notes| {
                        session_turn::verification_note_actions(&result, notes)
                    }) {
                        tracing::warn!("Failed to update verification notes: {e}");
                    }
                }
            }

            let _ = app.emit(
                "llm-verification",
                serde_json::json!({
                    "sessionId": job.session_id,
                    "runId": job.run_id,
                    "status": result.status,
                    "concerns": result.concerns,
                    "summary": result.summary,
                }),
            );
        });
    }
}

fn llm_cancelled_event(run_id: &str) -> (&'static str, serde_json::Value) {
    ("llm-cancelled", serde_json::json!({ "runId": run_id }))
}

// Streaming events travel on the complete_streaming invocation's Channel
// (ordered, scoped to that invoke) instead of the global event bus. The
// frontend bridges them into its listener dispatch. App-wide events that
// outlive an invocation (approvals, verification) still use app.emit.
fn send_stream_event(
    channel: &tauri::ipc::Channel<serde_json::Value>,
    name: &str,
    payload: serde_json::Value,
) {
    let _ = channel.send(serde_json::json!({ "name": name, "payload": payload }));
}

fn send_cancelled_run(channel: &tauri::ipc::Channel<serde_json::Value>, run_id: &str) {
    let (event, payload) = llm_cancelled_event(run_id);
    send_stream_event(channel, event, payload);
}

/// Persist a user-cancelled turn as a Controlled Stop. The abort handle drops
/// `run_streaming_turn` before its own success/failure persistence can run, so
/// without this the prompt and the fact the turn happened vanish from the
/// saved conversation on the next reload.
fn persist_cancelled_turn(store: &session_store::SessionStore, session_id: &str, prompt: &str) {
    if let Err(error) = crate::conversation::Conversation::for_session(store, session_id)
        .record_failure(conversation::transcript::FailedTurn {
            display_prompt: prompt,
            model_prompt: prompt,
            error: &llm::LlmError::ControlledStop("cancelled by user".to_string()),
        })
    {
        tracing::warn!("Failed to persist cancelled session turn: {}", error);
    }
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn complete_streaming(
    app: tauri::AppHandle,
    app_config: tauri::State<'_, AppConfigState>,
    session_store_state: tauri::State<'_, SessionStoreState>,
    trace_state: tauri::State<'_, TraceState>,
    skill_cache: tauri::State<'_, SkillCache>,
    agent_cache: tauri::State<'_, AgentCache>,
    streaming_handles: tauri::State<'_, StreamingRunHandles>,
    provider: String,
    prompt: String,
    model: String,
    variant: Option<String>,
    session_id: Option<String>,
    invoked_skill: Option<session_turn::InvokedSkillRequest>,
    agent_id: Option<String>,
    delegated_agent: Option<session_turn::DelegatedAgentRequest>,
    image: Option<String>,
    run_id: String,
    on_event: tauri::ipc::Channel<serde_json::Value>,
) -> Result<String, llm::LlmErrorDto> {
    let (delegate_provider, delegate_model, delegate_api_key) =
        resolve_delegate_completion_config(app_config.inner(), &provider, &model);

    let on_event = Arc::new(on_event);
    let adapters = TauriSessionTurnAdapters {
        image,
        app: &app,
        app_config: app_config.inner(),
        session_store_state: session_store_state.inner(),
        trace_state: trace_state.inner(),
        skill_cache: skill_cache.inner(),
        agent_cache: agent_cache.inner(),
        on_event: Arc::clone(&on_event),
    };

    // Local-only turns register only their run id: no FIFO wait and no
    // session mutation exclusion.
    let session_key = session_id.clone();
    let cancelled_run_id = run_id.clone();
    let registration_run_id = cancelled_run_id.clone();
    let cancel_on_event = Arc::clone(&on_event);
    let cancel_prompt = prompt.clone();
    let probe_provider = provider.clone();
    let memory = session_turn::NoOpMemory;
    let inner_turn = session_turn::run_streaming_turn(
        session_turn::StreamingTurnDependencies {
            store: session_store_state.store.as_ref(),
            workspace: &adapters,
            credentials: &adapters,
            sessions: &adapters,
            skills: &adapters,
            agents: &adapters,
            llm: &adapters,
            events: &adapters,
            verification: &adapters,
            memory: &memory,
        },
        session_turn::StreamingTurnRequest {
            run_id,
            provider,
            prompt,
            model,
            variant,
            delegate_provider,
            delegate_model,
            delegate_api_key,
            session_id,
            invoked_skill,
            agent_id,
            delegated_agent,
        },
    );

    // The probe only refreshes a credential cache and its result is
    // discarded, so it runs inside the registered turn: before registration
    // it only widened the window in which cancel_streaming could not find
    // the run. Preemption never goes through cancel_streaming, so an aborted
    // turn must tear down its own ACP subprocess here. Run-keyed user Stop
    // relies on this same teardown; only legacy session-wide Stop may already
    // have removed the registry entry, making this call a no-op.
    let acp_runs = Arc::clone(&*app.state::<Arc<acp::turn::AcpRunRegistry>>());
    let turn_future = async move {
        if providers::is_acp_provider(&probe_provider) {
            shell_environment::ready().await;
            if !acp::is_credentialed_sync(&probe_provider) {
                let _ = acp::probe_auth_status(&probe_provider).await;
            }
        }
        inner_turn.await
    };

    streaming_handles
        .run_turn(
            session_key.as_deref(),
            &registration_run_id,
            turn_future,
            || {
                // Abortable resolves at most once, and the UI finalizes from this
                // run-keyed terminal event even when there is no session to persist.
                send_cancelled_run(&cancel_on_event, &cancelled_run_id);
                if let Some(sid) = &session_key {
                    acp_runs.cancel_session(sid);
                    if let Some(store) = session_store_state.store.as_ref() {
                        persist_cancelled_turn(store, sid, &cancel_prompt);
                    }
                }
                // The UI finalizes cancellation; don't turn it into a command error.
                Ok(cancelled_run_id)
            },
        )
        .await
}

#[cfg(test)]
mod cancelled_turn_persistence_tests {
    use super::*;

    #[tokio::test]
    async fn archive_cannot_overtake_cancelled_turn_persistence() {
        let store = SessionStore::in_memory_for_test().unwrap();
        let session = store
            .create_session("Stop", "openai", "gpt-4", None)
            .unwrap();
        let sid = session.id.as_str();
        store.activate_draft_if_needed(sid).unwrap();
        let handles = StreamingRunHandles::new();
        let archive = || {
            handles.mutate_if_idle([sid], || {
                store.archive_session(sid).map_err(|e| e.to_string())
            })
        };
        let mut turn = Box::pin(handles.run_turn(
            Some(sid),
            "run-cancelled-archive",
            futures::future::pending::<()>(),
            || {
                assert!(archive().unwrap_err().contains("in-flight turn"));
                persist_cancelled_turn(&store, sid, "keep this prompt");
            },
        ));
        assert!(futures::poll!(&mut turn).is_pending());
        handles.cancel(sid);
        handles.cancel(sid);
        assert!(archive().unwrap_err().contains("in-flight turn"));
        assert!(futures::poll!(&mut turn).is_ready());
        archive().unwrap();
        let saved = store.get_archived_session(sid).unwrap().unwrap();
        let entries: Vec<serde_json::Value> =
            serde_json::from_str(&saved.display_transcript).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["content"], "keep this prompt");
        assert_eq!(entries[1]["controlled_stop"], true);
    }

    #[tokio::test]
    async fn replacement_waits_for_stops_in_order_without_blocking_other_sessions() {
        let handles = StreamingRunHandles::new();
        let store = SessionStore::in_memory_for_test().unwrap();
        let session = store
            .create_session("Replacing", "openai", "gpt-4", None)
            .unwrap();
        let sid = session.id.as_str();
        let pending = |prompt: &'static str, run_id: &'static str| {
            let store = &store;
            Box::pin(handles.run_turn(
                Some(sid),
                run_id,
                futures::future::pending::<()>(),
                move || {
                    persist_cancelled_turn(store, sid, prompt);
                },
            ))
        };
        let mut first = pending("first", "run-first");
        let mut second = pending("second", "run-second");
        let mut third = Box::pin(handles.run_turn(
            Some(sid),
            "run-third",
            async {
                let detail = store.get_session(sid).unwrap().unwrap();
                let entries: Vec<serde_json::Value> =
                    serde_json::from_str(&detail.display_transcript).unwrap();
                assert_eq!(entries.len(), 4);
                assert_eq!(entries[0]["content"], "first");
                assert_eq!(entries[2]["content"], "second");
            },
            || panic!("latest run was aborted"),
        ));
        assert!(futures::poll!(&mut first).is_pending());
        assert!(futures::poll!(&mut second).is_pending());
        assert!(futures::poll!(&mut third).is_pending());
        assert!(futures::poll!(&mut second).is_pending());
        let mut other =
            Box::pin(handles.run_turn(Some("other"), "run-other", async {}, || unreachable!()));
        assert!(futures::poll!(&mut other).is_ready());
        assert!(futures::poll!(&mut first).is_ready());
        assert!(futures::poll!(&mut third).is_pending());
        assert!(futures::poll!(&mut second).is_ready());
        assert!(futures::poll!(&mut third).is_ready());
        handles.mutate_if_idle([sid], || Ok(())).unwrap();
    }

    #[tokio::test]
    async fn dropped_waiter_does_not_release_the_next_run_early() {
        let handles = StreamingRunHandles::new();
        let pending = |run_id: &'static str| {
            Box::pin(handles.run_turn(Some("s"), run_id, futures::future::pending::<()>(), || {}))
        };
        let mut first = pending("run-first");
        let mut second = pending("run-second");
        let mut last =
            Box::pin(handles.run_turn(Some("s"), "run-last", async {}, || unreachable!()));
        assert!(futures::poll!(&mut first).is_pending());
        assert!(futures::poll!(&mut second).is_pending());
        assert!(futures::poll!(&mut last).is_pending());
        drop(second);
        assert!(futures::poll!(&mut last).is_pending());
        drop(first);
        assert!(futures::poll!(&mut last).is_ready());
        handles.mutate_if_idle(["s"], || Ok(())).unwrap();
    }

    #[test]
    fn cancelled_event_payload_is_run_keyed() {
        assert_eq!(
            llm_cancelled_event("run-42"),
            ("llm-cancelled", serde_json::json!({ "runId": "run-42" }))
        );
    }

    #[tokio::test]
    async fn tombstoned_waiter_settles_in_fifo_order() {
        let handles = StreamingRunHandles::new();
        let events = Arc::new(std::sync::Mutex::new(Vec::<&'static str>::new()));
        let first_events = Arc::clone(&events);
        let mut first = Box::pin(handles.run_turn(
            Some("s"),
            "run-first",
            futures::future::pending::<()>(),
            move || first_events.lock().unwrap().push("first"),
        ));
        assert!(futures::poll!(&mut first).is_pending());

        handles.cancel_run("run-tombstoned");

        let second_events = Arc::clone(&events);
        let mut second = Box::pin(handles.run_turn(
            Some("s"),
            "run-tombstoned",
            async { panic!("tombstoned turn executed") },
            move || second_events.lock().unwrap().push("second"),
        ));
        let third_events = Arc::clone(&events);
        let mut third = Box::pin(handles.run_turn(
            Some("s"),
            "run-third",
            async move {
                assert_eq!(
                    *third_events.lock().unwrap(),
                    vec!["first", "second"],
                    "cancel callbacks must settle in registration order"
                );
            },
            || panic!("latest run was aborted"),
        ));
        assert!(futures::poll!(&mut second).is_pending());
        assert!(futures::poll!(&mut third).is_pending());

        assert!(futures::poll!(&mut first).is_ready());
        assert!(futures::poll!(&mut third).is_pending());
        assert!(futures::poll!(&mut second).is_ready());
        assert!(futures::poll!(&mut third).is_ready());
        assert_eq!(*events.lock().unwrap(), vec!["first", "second"]);
        handles.mutate_if_idle(["s"], || Ok(())).unwrap();
    }

    #[test]
    fn cancelled_turn_is_persisted_as_controlled_stop() {
        let store = session_store::SessionStore::in_memory_for_test().unwrap();
        let session = store
            .create_session("Cancel test", "openai", "gpt-4", None)
            .unwrap();

        persist_cancelled_turn(&store, &session.id, "long running prompt");

        let detail = store.get_session(&session.id).unwrap().unwrap();
        let transcript: Vec<serde_json::Value> =
            serde_json::from_str(&detail.display_transcript).unwrap();
        assert!(
            transcript
                .iter()
                .any(|entry| entry.get("content").and_then(|c| c.as_str())
                    == Some("long running prompt")),
            "cancelled prompt must survive in the display transcript: {transcript:?}"
        );
        assert!(
            transcript
                .iter()
                .any(|entry| entry.get("controlled_stop").and_then(|v| v.as_bool()) == Some(true)),
            "transcript must carry a controlled-stop row: {transcript:?}"
        );
    }
}

/// Cancel an in-flight streaming turn. Idempotent: returns `Ok(())` if no turn
/// is in flight. A run id targets exactly one registration (including a
/// sessionless one); without one, cancellation keeps its legacy session-wide
/// meaning and targets the session's newest run.
#[tauri::command]
fn cancel_streaming(
    streaming_handles: tauri::State<'_, StreamingRunHandles>,
    acp_runs: tauri::State<'_, Arc<acp::turn::AcpRunRegistry>>,
    session_id: Option<String>,
    run_id: Option<String>,
) -> Result<(), String> {
    if let Some(run_id) = run_id {
        streaming_handles.cancel_run(&run_id);
        // ACP processes are session-keyed. Tearing one down here could hit a
        // newer queued run, so run-keyed cancellation relies on the aborted
        // run's own on_cancel callback: FIFO ordering performs that teardown
        // before any successor can start its ACP process.
    } else if let Some(session_id) = session_id {
        // Signal the abort before tearing the ACP session down: once the flag
        // is set the turn future cannot resolve `ControlledStop` first, so a
        // user stop cannot be misreported as an `llm-error`.
        streaming_handles.cancel(&session_id);
        acp_runs.cancel_session(&session_id);
    }
    Ok(())
}

fn resolve_delegate_completion_config(
    _app_config: &AppConfigState,
    provider: &str,
    model: &str,
) -> (String, String, String) {
    // ACP agents handle their own credentials. Checking their CLI here would
    // wait for the shell before the turn is registered for cancellation.
    let delegate_api_key = if providers::is_acp_provider(provider) {
        String::new()
    } else {
        provider_credentials::api_key_for_rig(provider).unwrap_or_default()
    };

    (provider.to_string(), model.to_string(), delegate_api_key)
}

#[cfg(test)]
mod delegate_completion_config_tests {
    use super::*;

    #[test]
    fn delegation_reuses_active_provider_and_model_despite_stale_config() {
        let store = AppConfigStore::in_memory_for_test().unwrap();
        store
            .set_config_value("delegate_provider", "openai")
            .unwrap();
        store.set_config_value("delegate_model", "gpt-4o").unwrap();
        let state = AppConfigState {
            store: Some(store),
            init_warning: None,
        };

        let (provider, model, api_key) =
            resolve_delegate_completion_config(&state, "chatgpt", "gpt-5.6-sol");

        assert_eq!(provider, "chatgpt");
        assert_eq!(model, "gpt-5.6-sol");
        assert!(api_key.is_empty());
    }
}

#[tauri::command]
async fn start_provider_oauth(
    app: tauri::AppHandle,
    provider: String,
) -> Result<OauthChallenge, String> {
    if providers::is_acp_provider(&provider) {
        shell_environment::ready().await;
    }
    oauth::start_provider_oauth(app, &provider).await
}

#[tauri::command]
async fn is_provider_authenticated(provider: String) -> ApiKeyStatus {
    if providers::is_acp_provider(&provider) {
        let _ = acp::probe_auth_status(&provider).await;
    }
    ApiKeyStatus {
        configured: keychain::provider_has_credentials(&provider),
    }
}

#[tauri::command]
fn list_oauth_providers() -> Vec<String> {
    providers::oauth_provider_ids()
        .into_iter()
        .map(str::to_string)
        .collect()
}

#[tauri::command]
async fn logout_provider_oauth(provider: String) -> Result<(), String> {
    if providers::is_acp_provider(&provider) {
        shell_environment::ready().await;
        return acp::logout(&provider).await;
    }
    provider_credentials::logout_oauth(&provider).map_err(|e| e.to_string())
}

#[tauri::command]
async fn pick_workspace_directory(app: tauri::AppHandle) -> Result<Option<String>, String> {
    let folder = app
        .dialog()
        .file()
        .set_title("Select workspace directory")
        .blocking_pick_folder();
    match folder {
        Some(path) => Ok(Some(path.to_string())),
        None => Ok(None),
    }
}

#[tauri::command]
fn resolve_approval_request(
    state: tauri::State<'_, ApprovalBrokerState>,
    id: String,
    decision: ApprovalDecision,
) -> Result<bool, String> {
    let broker = state.broker()?;
    Ok(broker.resolve(&id, decision))
}

#[tauri::command]
fn get_approval_policy(
    state: tauri::State<'_, ApprovalBrokerState>,
) -> Result<ApprovalPolicyPayload, String> {
    let broker = state.broker()?;
    Ok(broker.policy())
}

#[tauri::command]
fn set_autonomy_mode(
    state: tauri::State<'_, ApprovalBrokerState>,
    mode: AutonomyMode,
) -> Result<ApprovalPolicyPayload, String> {
    let broker = state.broker()?;
    broker.set_autonomy_mode(mode);
    Ok(broker.policy())
}

#[tauri::command]
fn add_approval_allow_rule(
    state: tauri::State<'_, ApprovalBrokerState>,
    pattern: String,
) -> Result<ApprovalPolicyPayload, String> {
    let broker = state.broker()?;
    broker.add_allow_rule(pattern);
    Ok(broker.policy())
}

#[tauri::command]
fn add_approval_reject_rule(
    state: tauri::State<'_, ApprovalBrokerState>,
    pattern: String,
) -> Result<ApprovalPolicyPayload, String> {
    let broker = state.broker()?;
    broker.add_reject_rule(pattern);
    Ok(broker.policy())
}

#[tauri::command]
fn remove_approval_rule(
    state: tauri::State<'_, ApprovalBrokerState>,
    pattern: String,
) -> Result<ApprovalPolicyPayload, String> {
    let broker = state.broker()?;
    broker.remove_rule(&pattern);
    Ok(broker.policy())
}

#[tauri::command]
fn clear_approval_rules(
    state: tauri::State<'_, ApprovalBrokerState>,
) -> Result<ApprovalPolicyPayload, String> {
    let broker = state.broker()?;
    broker.clear_rules();
    Ok(broker.policy())
}

fn hydrate_workspace_session_counts(
    workspaces: &mut [Workspace],
    session_store: &SessionStoreState,
) -> Result<(), String> {
    let Some(store) = &session_store.store else {
        for workspace in workspaces {
            workspace.session_count = 0;
        }
        return Ok(());
    };
    let counts = store
        .workspace_session_counts()
        .map_err(|e| e.to_string())?;
    for workspace in workspaces {
        workspace.session_count = *counts.get(&workspace.id).unwrap_or(&0);
    }
    Ok(())
}

fn list_workspaces_response(
    app_config: &AppConfigState,
    session_store: &SessionStoreState,
) -> Result<Vec<Workspace>, String> {
    match &app_config.store {
        Some(store) => {
            let mut workspaces = store.list_workspaces().map_err(|e| e.to_string())?;
            hydrate_workspace_session_counts(&mut workspaces, session_store)?;
            Ok(workspaces)
        }
        None => Err(app_config
            .init_warning
            .clone()
            .unwrap_or_else(|| "App config store is unavailable".to_string())),
    }
}

#[tauri::command]
fn list_workspaces(
    app_config: tauri::State<'_, AppConfigState>,
    session_store: tauri::State<'_, SessionStoreState>,
) -> Result<Vec<Workspace>, String> {
    list_workspaces_response(app_config.inner(), session_store.inner())
}

#[tauri::command]
fn add_workspace(
    app_config: tauri::State<'_, AppConfigState>,
    path: String,
) -> Result<Workspace, String> {
    match &app_config.store {
        Some(store) => store.add_workspace(&path).map_err(|e| e.to_string()),
        None => Err(app_config
            .init_warning
            .clone()
            .unwrap_or_else(|| "App config store is unavailable".to_string())),
    }
}

#[tauri::command]
fn remove_workspace(
    app_config: tauri::State<'_, AppConfigState>,
    skill_cache: tauri::State<'_, SkillCache>,
    agent_cache: tauri::State<'_, AgentCache>,
    id: String,
) -> Result<(), String> {
    match &app_config.store {
        Some(store) => {
            if let Ok(workspaces) = store.list_workspaces() {
                if let Some(ws) = workspaces.into_iter().find(|w| w.id == id) {
                    let ws_path = PathBuf::from(&ws.path);
                    skill_cache.loader.invalidate(&ws_path);
                    agent_cache.loader.invalidate(&ws_path);
                }
            }
            store.remove_workspace(&id).map_err(|e| e.to_string())
        }
        None => Err(app_config
            .init_warning
            .clone()
            .unwrap_or_else(|| "App config store is unavailable".to_string())),
    }
}

#[tauri::command]
fn set_active_workspace(
    app_config: tauri::State<'_, AppConfigState>,
    skill_cache: tauri::State<'_, SkillCache>,
    agent_cache: tauri::State<'_, AgentCache>,
    id: String,
) -> Result<(), String> {
    match &app_config.store {
        Some(store) => {
            let old_path = store.get_workspace_path().ok().flatten();
            store.set_active_workspace(&id).map_err(|e| e.to_string())?;

            if let Some(ref old) = old_path {
                let old_path = PathBuf::from(old);
                skill_cache.loader.invalidate(&old_path);
                agent_cache.loader.invalidate(&old_path);
            }

            match store.get_active_workspace().map_err(|e| e.to_string()) {
                Ok(Some(workspace)) => {
                    tracing::debug!(
                        "active workspace set to {} ({})",
                        workspace.name,
                        workspace.path
                    );
                    let ws_path = PathBuf::from(&workspace.path);
                    skill_cache.loader.invalidate(&ws_path);
                    agent_cache.loader.invalidate(&ws_path);
                }
                Ok(None) => {
                    tracing::debug!("set active workspace succeeded but no workspace is active");
                }
                Err(e) => {
                    tracing::warn!(
                        "set active workspace succeeded but could not read it back: {}",
                        e
                    );
                }
            }
            Ok(())
        }
        None => Err(app_config
            .init_warning
            .clone()
            .unwrap_or_else(|| "App config store is unavailable".to_string())),
    }
}

fn get_active_workspace_response(
    app_config: &AppConfigState,
    session_store: &SessionStoreState,
) -> Result<Option<Workspace>, String> {
    match &app_config.store {
        Some(store) => {
            let mut workspace = store.get_active_workspace().map_err(|e| e.to_string())?;
            if let Some(workspace) = workspace.as_mut() {
                hydrate_workspace_session_counts(std::slice::from_mut(workspace), session_store)?;
            }
            Ok(workspace)
        }
        None => Err(app_config
            .init_warning
            .clone()
            .unwrap_or_else(|| "App config store is unavailable".to_string())),
    }
}

#[tauri::command]
fn get_active_workspace(
    app_config: tauri::State<'_, AppConfigState>,
    session_store: tauri::State<'_, SessionStoreState>,
) -> Result<Option<Workspace>, String> {
    get_active_workspace_response(app_config.inner(), session_store.inner())
}

#[tauri::command]
async fn get_workspace_git_context(
    app_config: tauri::State<'_, AppConfigState>,
    workspace_id: String,
) -> Result<Option<git_context::WorkspaceGitContext>, String> {
    shell_environment::ready().await;
    let store = app_config.store.as_ref().ok_or_else(|| {
        app_config
            .init_warning
            .clone()
            .unwrap_or_else(|| "App config store is unavailable".to_string())
    })?;
    let workspace = store
        .list_workspaces()
        .map_err(|error| error.to_string())?
        .into_iter()
        .find(|workspace| workspace.id == workspace_id)
        .ok_or_else(|| format!("workspace not found: {workspace_id}"))?;

    tokio::task::spawn_blocking(move || git_context::inspect_workspace(Path::new(&workspace.path)))
        .await
        .map_err(|error| error.to_string())?
}

/// Read-only Tauri command that returns the parsed contents of
/// `.gospel/PLAN.md` for the active workspace. If the file does not exist,
/// returns a `PlanFile` sentinel with `has_plan_file == false` and all other
/// fields empty/None — callers render a "No plan yet" state.
///
/// The active workspace is resolved from `AppConfigState`. The plan file path
/// is bounded by the workspace root via the `symlink_guard` helpers, so
/// symlink-escape attacks against `.gospel/PLAN.md` are rejected the same way
/// `write_harness_file` already guards writes.
#[tauri::command]
fn read_harness_plan(
    app_config: tauri::State<'_, AppConfigState>,
) -> Result<harness_plan::PlanFile, String> {
    let workspace = match &app_config.store {
        Some(store) => store
            .get_active_workspace()
            .map_err(|e| format!("Failed to get active workspace: {}", e))?,
        None => return Err("App config store is unavailable".to_string()),
    }
    .ok_or_else(|| "No active workspace selected".to_string())?;

    let workspace_root = PathBuf::from(&workspace.path);
    let workspace_root = symlink_guard::canonical(&workspace_root).map_err(|e| e.to_string())?;
    let plan_path = workspace_root.join(".gospel").join("PLAN.md");

    if !plan_path.exists() {
        return Ok(harness_plan::PlanFile {
            has_plan_file: false,
            ..Default::default()
        });
    }

    // Re-validate the resolved path stays under the workspace root, in case
    // `.gospel/` or `PLAN.md` is a symlink that escapes (matches the write
    // path's `validate_harness_write_target` guard).
    symlink_guard::validate_existing_ancestors(&workspace_root, &plan_path)
        .map_err(|e| e.to_string())?;
    let canonical_plan = symlink_guard::canonical(&plan_path).map_err(|e| e.to_string())?;
    if !symlink_guard::is_within(&workspace_root, &canonical_plan) {
        return Err(format!(
            "Resolved plan path {} escapes the workspace root",
            canonical_plan.display()
        ));
    }

    let content = std::fs::read_to_string(&canonical_plan).map_err(|e| e.to_string())?;
    let mut plan = harness_plan::parse_plan_markdown(&content);
    plan.has_plan_file = true;
    Ok(plan)
}

#[tauri::command(async)]
fn list_skills(
    app_config: tauri::State<'_, AppConfigState>,
    skill_cache: tauri::State<'_, SkillCache>,
) -> Result<Vec<SkillSummary>, String> {
    let workspace_path = match &app_config.store {
        Some(store) => store.get_workspace_path().ok().flatten().map(PathBuf::from),
        None => None,
    };

    let skills = skill_cache.loader.load(workspace_path.as_deref());
    Ok(skills.iter().map(skills::SkillSummary::from).collect())
}

#[tauri::command(async)]
fn reload_skills(
    app_config: tauri::State<'_, AppConfigState>,
    skill_cache: tauri::State<'_, SkillCache>,
) -> Result<Vec<SkillSummary>, String> {
    let workspace_path = match &app_config.store {
        Some(store) => store.get_workspace_path().ok().flatten().map(PathBuf::from),
        None => None,
    };

    if let Some(ref path) = workspace_path {
        skill_cache.loader.invalidate(path);
    }

    let skills = skill_cache.loader.load(workspace_path.as_deref());
    Ok(skills.iter().map(skills::SkillSummary::from).collect())
}

#[tauri::command(async)]
fn list_agents(
    app_config: tauri::State<'_, AppConfigState>,
    agent_cache: tauri::State<'_, AgentCache>,
) -> Result<Vec<agents::AgentSummary>, String> {
    let workspace_path = match &app_config.store {
        Some(store) => store.get_workspace_path().ok().flatten().map(PathBuf::from),
        None => None,
    };

    let agents = agent_cache.loader.load(workspace_path.as_deref());
    Ok(agents.iter().map(agents::AgentSummary::from).collect())
}

#[tauri::command(async)]
fn list_bounty_findings(
    app_config: tauri::State<'_, AppConfigState>,
    run_id: Option<String>,
) -> Result<bounty::findings::BountyFindings, String> {
    let workspace_path = match &app_config.store {
        Some(store) => store.get_workspace_path().ok().flatten().map(PathBuf::from),
        None => None,
    };
    let Some(workspace_path) = workspace_path else {
        return Ok(bounty::findings::BountyFindings {
            run_id: None,
            runs: Vec::new(),
            checkpoint_pending: false,
            signals: Vec::new(),
            verdicts: Vec::new(),
            report: None,
        });
    };
    Ok(bounty::findings::load_findings(
        &workspace_path,
        run_id.as_deref(),
    ))
}

#[tauri::command]
fn set_bounty_verdict(
    app_config: tauri::State<'_, AppConfigState>,
    run_id: String,
    signal_id: String,
    status: String,
    severity: Option<String>,
    rationale: Option<String>,
) -> Result<(), String> {
    let workspace_path = match &app_config.store {
        Some(store) => store.get_workspace_path().ok().flatten().map(PathBuf::from),
        None => None,
    };
    let Some(workspace_path) = workspace_path else {
        return Err("no active workspace".to_string());
    };
    bounty::findings::record_user_verdict(
        &workspace_path,
        &run_id,
        &signal_id,
        &status,
        severity.as_deref(),
        rationale.as_deref(),
    )
}

#[tauri::command]
fn approve_bounty_checkpoint(
    app_config: tauri::State<'_, AppConfigState>,
    run_id: String,
) -> Result<(), String> {
    let workspace_path = match &app_config.store {
        Some(store) => store.get_workspace_path().ok().flatten().map(PathBuf::from),
        None => None,
    };
    let Some(workspace_path) = workspace_path else {
        return Err("no active workspace".to_string());
    };
    bounty::checkpoint::approve_checkpoint(&bounty::http_tool::run_dir(&workspace_path, &run_id))
}

#[tauri::command]
fn store_bounty_secret(name: String, secret: String) -> Result<(), String> {
    keychain::store_bounty_secret(&name, &secret).map_err(|error| error.to_string())
}

#[tauri::command]
fn delete_bounty_secret(name: String) -> Result<(), String> {
    keychain::delete_bounty_secret(&name).map_err(|error| error.to_string())
}

#[tauri::command(async)]
fn reload_agents(
    app_config: tauri::State<'_, AppConfigState>,
    agent_cache: tauri::State<'_, AgentCache>,
) -> Result<Vec<agents::AgentSummary>, String> {
    let workspace_path = match &app_config.store {
        Some(store) => store.get_workspace_path().ok().flatten().map(PathBuf::from),
        None => None,
    };

    if let Some(ref path) = workspace_path {
        agent_cache.loader.invalidate(path);
    }

    let agents = agent_cache.loader.load(workspace_path.as_deref());
    Ok(agents.iter().map(agents::AgentSummary::from).collect())
}

const SKILL_OPT_SESSION_CAP: usize = 50;

#[derive(Serialize)]
struct HarvestSkillTasksResult {
    skill: String,
    train: Vec<skill_opt::SkillTask>,
    selection: Vec<skill_opt::SkillTask>,
}

fn harvest_workspace_skill_tasks(
    app_config: &AppConfigState,
    session_store: &SessionStoreState,
    skill_name: &str,
) -> Result<
    (
        PathBuf,
        Vec<skill_opt::SkillTask>,
        Vec<skill_opt::SkillTask>,
    ),
    String,
> {
    let workspace = match &app_config.store {
        Some(store) => store
            .get_active_workspace()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "No active workspace".to_string())?,
        None => {
            return Err(app_config
                .init_warning
                .clone()
                .unwrap_or_else(|| "App config store is unavailable".to_string()));
        }
    };

    let sessions = match &session_store.store {
        Some(store) => store
            .list_sessions_for_workspace(Some(&workspace.id))
            .map_err(|e| e.to_string())?,
        None => {
            return Err(session_store
                .init_warning
                .clone()
                .unwrap_or_else(|| "Session store is unavailable".to_string()));
        }
    };

    let mut sessions: Vec<_> = sessions.into_iter().take(SKILL_OPT_SESSION_CAP).collect();
    sessions.reverse();

    let mut transcripts = Vec::new();
    for record in sessions {
        let Some(store) = session_store.store.as_ref() else {
            break;
        };
        let Ok(entries) = crate::conversation::Conversation::for_session(store, &record.id)
            .skill_harvest_entries()
        else {
            continue;
        };
        transcripts.push(skill_opt::HarvestedTranscript {
            session_id: record.id.clone(),
            entries,
        });
    }

    let tasks = skill_opt::harvest_skill_tasks(skill_name, &transcripts);
    let (train, selection) = skill_opt::split_skill_tasks(&tasks);
    Ok((PathBuf::from(workspace.path), train, selection))
}

#[tauri::command(async)]
fn harvest_skill_optimization_tasks(
    app_config: tauri::State<'_, AppConfigState>,
    session_store: tauri::State<'_, SessionStoreState>,
    skill_name: String,
) -> Result<HarvestSkillTasksResult, String> {
    let (_workspace_path, train, selection) =
        harvest_workspace_skill_tasks(app_config.inner(), session_store.inner(), &skill_name)?;
    Ok(HarvestSkillTasksResult {
        skill: skill_name,
        train,
        selection,
    })
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn run_skill_selection_replay(
    app_config: tauri::State<'_, AppConfigState>,
    session_store: tauri::State<'_, SessionStoreState>,
    skill_name: String,
    candidate_skill_md: String,
    edits: Vec<skill_opt::SkillEdit>,
    provider: String,
    model: String,
    variant: Option<String>,
) -> Result<skill_opt::OptimizationConclusion, String> {
    if providers::is_acp_provider(&provider) {
        return Err(
            "Skill optimization is not supported for ACP providers yet. Choose a non-ACP model for skill optimization."
                .to_string(),
        );
    }
    let (workspace_path, train, selection) =
        harvest_workspace_skill_tasks(app_config.inner(), session_store.inner(), &skill_name)?;
    let mut tasks = train;
    tasks.extend(selection);
    let current_skill_md = skill_opt::current_skill_document(&workspace_path, &skill_name)
        .map_err(|e| e.to_string())?;
    let api_key = provider_credentials::api_key_for_rig(&provider).map_err(|e| e.to_string())?;
    let workspace = harness_profile::ActiveWorkspaceContext {
        workspace_path: workspace_path.clone(),
        source_edit_allowed: false,
    };
    let executor = skill_opt::LlmStudentExecutor {
        llm: skill_opt::StreamCompletionStudentLlm {
            provider: provider.clone(),
            model: model.clone(),
            variant,
            api_key: api_key.clone(),
            workspace: workspace.clone(),
        },
    };
    let verifier = skill_opt::VerificationAgentVerifier {
        provider,
        model,
        api_key,
        workspace,
    };
    skill_opt::run_selection_replay(
        &workspace_path,
        &skill_name,
        &current_skill_md,
        &candidate_skill_md,
        &edits,
        &tasks,
        &executor,
        &verifier,
    )
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn optimize_skill_from_sessions(
    app_config: tauri::State<'_, AppConfigState>,
    session_store: tauri::State<'_, SessionStoreState>,
    skill_name: String,
    provider: String,
    model: String,
    variant: Option<String>,
) -> Result<skill_opt::OptimizationConclusion, String> {
    if providers::is_acp_provider(&provider) {
        return Err(
            "Skill optimization is not supported for ACP providers yet. Choose a non-ACP model for skill optimization."
                .to_string(),
        );
    }
    let (workspace_path, train, selection) =
        harvest_workspace_skill_tasks(app_config.inner(), session_store.inner(), &skill_name)?;
    let mut tasks = train;
    tasks.extend(selection);
    let current_skill_md = skill_opt::current_skill_document(&workspace_path, &skill_name)
        .map_err(|e| e.to_string())?;
    let api_key = provider_credentials::api_key_for_rig(&provider).map_err(|e| e.to_string())?;
    let workspace = harness_profile::ActiveWorkspaceContext {
        workspace_path: workspace_path.clone(),
        source_edit_allowed: false,
    };
    let optimizer = skill_opt::StreamCompletionSkillOptimizer {
        provider: provider.clone(),
        model: model.clone(),
        variant: variant.clone(),
        api_key: api_key.clone(),
        workspace: workspace.clone(),
    };
    let executor = skill_opt::LlmStudentExecutor {
        llm: skill_opt::StreamCompletionStudentLlm {
            provider: provider.clone(),
            model: model.clone(),
            variant,
            api_key: api_key.clone(),
            workspace: workspace.clone(),
        },
    };
    let verifier = skill_opt::VerificationAgentVerifier {
        provider,
        model,
        api_key,
        workspace,
    };
    skill_opt::optimize_and_replay(
        &workspace_path,
        &skill_name,
        &current_skill_md,
        &tasks,
        &optimizer,
        &executor,
        &verifier,
    )
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn apply_skill_edits(
    skill_md: String,
    edits: Vec<skill_opt::SkillEdit>,
    budget: Option<usize>,
) -> Result<skill_opt::ApplyEditsResult, String> {
    skill_opt::apply_edits(
        &skill_md,
        &edits,
        budget.unwrap_or(skill_opt::DEFAULT_EDIT_BUDGET),
    )
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn evaluate_skill_selection_gate(current: Vec<f64>, candidate: Vec<f64>) -> skill_opt::GateVerdict {
    skill_opt::evaluate_selection_gate(&current, &candidate)
}

#[tauri::command]
fn record_rejected_skill_edits(
    app_config: tauri::State<'_, AppConfigState>,
    skill_name: String,
    edits: Vec<skill_opt::SkillEdit>,
    current_mean: f64,
    candidate_mean: f64,
) -> Result<String, String> {
    let workspace_path = match &app_config.store {
        Some(store) => store
            .get_workspace_path()
            .ok()
            .flatten()
            .map(PathBuf::from)
            .ok_or_else(|| "No active workspace".to_string())?,
        None => {
            return Err(app_config
                .init_warning
                .clone()
                .unwrap_or_else(|| "App config store is unavailable".to_string()));
        }
    };

    skill_opt::record_rejected_edits(
        &workspace_path,
        &skill_name,
        &edits,
        current_mean,
        candidate_mean,
    )
    .map(|path| path.display().to_string())
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn stage_optimized_skill(
    app_config: tauri::State<'_, AppConfigState>,
    skill_name: String,
    skill_md: String,
) -> Result<String, String> {
    let workspace_path = match &app_config.store {
        Some(store) => store
            .get_workspace_path()
            .ok()
            .flatten()
            .map(PathBuf::from)
            .ok_or_else(|| "No active workspace".to_string())?,
        None => {
            return Err(app_config
                .init_warning
                .clone()
                .unwrap_or_else(|| "App config store is unavailable".to_string()));
        }
    };

    skill_opt::stage_skill(&workspace_path, &skill_name, &skill_md)
        .map(|path| path.display().to_string())
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn prepare_student_skill_turn(
    skill_name: String,
    skill_md: String,
    prompt: String,
) -> Result<skill_opt::StudentTurn, String> {
    skill_opt::prepare_student_turn(&skill_name, &skill_md, &prompt).map_err(|e| e.to_string())
}

#[tauri::command]
fn conclude_skill_optimization(
    app_config: tauri::State<'_, AppConfigState>,
    skill_name: String,
    candidate_skill_md: String,
    edits: Vec<skill_opt::SkillEdit>,
    current_scores: Vec<f64>,
    candidate_scores: Vec<f64>,
) -> Result<skill_opt::OptimizationConclusion, String> {
    let workspace_path = match &app_config.store {
        Some(store) => store
            .get_workspace_path()
            .ok()
            .flatten()
            .map(PathBuf::from)
            .ok_or_else(|| "No active workspace".to_string())?,
        None => {
            return Err(app_config
                .init_warning
                .clone()
                .unwrap_or_else(|| "App config store is unavailable".to_string()));
        }
    };

    skill_opt::conclude_optimization(
        &workspace_path,
        &skill_name,
        &candidate_skill_md,
        &edits,
        &current_scores,
        &candidate_scores,
    )
    .map_err(|e| e.to_string())
}

#[derive(Serialize)]
struct SkillReplayScore {
    current: Vec<f64>,
    candidate: Vec<f64>,
    verdict: skill_opt::GateVerdict,
}

#[tauri::command]
fn score_skill_replay(
    current: Vec<verification::VerificationStatus>,
    candidate: Vec<verification::VerificationStatus>,
) -> SkillReplayScore {
    let (current_scores, candidate_scores) = skill_opt::paired_scores(&current, &candidate);
    let verdict = skill_opt::evaluate_selection_gate(&current_scores, &candidate_scores);
    SkillReplayScore {
        current: current_scores,
        candidate: candidate_scores,
        verdict,
    }
}

#[tauri::command]
fn list_staged_skills(
    app_config: tauri::State<'_, AppConfigState>,
) -> Result<Vec<skill_opt::StagedSkillSummary>, String> {
    let workspace_path = match &app_config.store {
        Some(store) => store
            .get_workspace_path()
            .ok()
            .flatten()
            .map(PathBuf::from)
            .ok_or_else(|| "No active workspace".to_string())?,
        None => {
            return Err(app_config
                .init_warning
                .clone()
                .unwrap_or_else(|| "App config store is unavailable".to_string()));
        }
    };

    skill_opt::list_staged_skills(&workspace_path).map_err(|e| e.to_string())
}

#[tauri::command]
fn adopt_staged_skill(
    app_config: tauri::State<'_, AppConfigState>,
    skill_cache: tauri::State<'_, SkillCache>,
    skill_name: String,
) -> Result<SkillSummary, String> {
    let workspace_path = match &app_config.store {
        Some(store) => store
            .get_workspace_path()
            .ok()
            .flatten()
            .map(PathBuf::from)
            .ok_or_else(|| "No active workspace".to_string())?,
        None => {
            return Err(app_config
                .init_warning
                .clone()
                .unwrap_or_else(|| "App config store is unavailable".to_string()));
        }
    };

    skill_opt::adopt_skill(&workspace_path, &skill_name).map_err(|e| e.to_string())?;
    skill_cache.loader.invalidate(&workspace_path);
    let skills = skill_cache.loader.load(Some(&workspace_path));
    skills
        .iter()
        .find(|skill| skill.name == skill_name)
        .map(skills::SkillSummary::from)
        .ok_or_else(|| format!("Adopted skill '{skill_name}' was not rediscovered"))
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn create_session(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    title: String,
    provider: String,
    model: String,
    variant: Option<String>,
    workspace_id: Option<String>,
    agent_id: Option<String>,
) -> Result<SessionRecord, String> {
    validate_optional_workspace_id_access(workspace_id.as_deref(), app_config.inner())?;
    match &session_store.store {
        Some(store) => store
            .create_session_with_selection(
                &title,
                &provider,
                &model,
                variant.as_deref(),
                workspace_id.as_deref(),
                agent_id.as_deref(),
            )
            .map_err(|e| e.to_string()),
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

#[tauri::command]
fn update_session_model_selection(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    session_id: String,
    provider: String,
    model: String,
    variant: Option<String>,
) -> Result<(), String> {
    match &session_store.store {
        Some(store) => {
            validate_session_access(store, &session_id, app_config.inner())?;
            store
                .update_model_selection(&session_id, &provider, &model, variant.as_deref())
                .map_err(|e| e.to_string())
        }
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

#[tauri::command]
fn update_session_title(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    session_id: String,
    title: String,
) -> Result<(), String> {
    match &session_store.store {
        Some(store) => {
            validate_session_access(store, &session_id, app_config.inner())?;
            store
                .update_session_title(&session_id, &title)
                .map_err(|e| e.to_string())
        }
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

#[tauri::command]
fn get_session_agent(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    session_id: String,
) -> Result<Option<String>, String> {
    match &session_store.store {
        Some(store) => {
            validate_session_access(store, &session_id, app_config.inner())?;
            store
                .get_session_agent(&session_id)
                .map_err(|e| e.to_string())
        }
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

#[tauri::command]
fn set_session_agent(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    session_id: String,
    agent_id: Option<String>,
) -> Result<(), String> {
    match &session_store.store {
        Some(store) => {
            validate_session_access(store, &session_id, app_config.inner())?;
            store
                .set_session_agent(&session_id, agent_id.as_deref())
                .map_err(|e| e.to_string())
        }
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

#[tauri::command]
async fn generate_session_title(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    session_id: String,
    prompt: String,
) -> Result<Option<String>, String> {
    let store = session_store.store.as_ref().ok_or_else(|| {
        session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())
    })?;
    let detail = authorized_session_detail(store, &session_id, app_config.inner())?;
    let context = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    if detail.title != "New chat" || context.is_empty() {
        return Ok(None);
    }
    let mut fallback: String = context.chars().take(50).collect();
    if context.chars().count() > 50 {
        fallback.push_str("...");
    }
    if !store
        .update_session_title_if_current(&session_id, "New chat", &fallback)
        .map_err(|error| error.to_string())?
    {
        return Ok(None);
    }

    // The title is metadata: use a separate, tool-free request and retain the
    // persisted excerpt if credentials, the provider, or the deadline fail.
    let generated = if providers::is_acp_provider(&detail.provider) {
        match providers::fallback_rig_credentials() {
            Some((provider, model, api_key)) => {
                llm::generate_session_title(&provider, &model, &api_key, &prompt)
                    .await
                    .unwrap_or_else(|_| fallback.clone())
            }
            None => fallback.clone(),
        }
    } else {
        match provider_credentials::api_key_for_rig(&detail.provider) {
            Ok(api_key) => {
                llm::generate_session_title(&detail.provider, &detail.model, &api_key, &prompt)
                    .await
                    .unwrap_or_else(|_| fallback.clone())
            }
            Err(_) => fallback.clone(),
        }
    };
    store
        .update_session_title_if_current(&session_id, &fallback, &generated)
        .map(|updated| updated.then_some(generated))
        .map_err(|error| error.to_string())
}

#[cfg(test)]
use crate::conversation::projection::{
    project_debug, project_transcript, slice_display_transcript,
};
use crate::conversation::ExportFormat;

/// A page of a session's Display Transcript. `transcript_start` is the index of
/// the first returned entry within the full transcript; `transcript_total` is
/// the full entry count. The UI requests earlier entries with `before`.
#[derive(Debug, Clone, Serialize)]
pub struct SessionTranscriptPage {
    pub id: String,
    pub display_transcript: String,
    pub transcript_start: usize,
    pub transcript_total: usize,
    /// Full transcript's user-turn count; unlike a page window, safe to use
    /// as the optimistic freshness count for message actions.
    pub user_turn_total: usize,
}

#[tauri::command]
fn get_session(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    session_id: String,
    tail: Option<u32>,
    before: Option<u32>,
) -> Result<SessionTranscriptPage, String> {
    let store = match &session_store.store {
        Some(store) => store,
        None => {
            return Err(session_store
                .init_warning
                .clone()
                .unwrap_or_else(|| "Session store is unavailable".to_string()));
        }
    };
    let detail = authorized_session_detail(store, &session_id, app_config.inner())?;

    let conversation = crate::conversation::Conversation::for_session(store, &session_id);
    let (display_transcript, transcript_start, transcript_total, user_turn_total) = conversation
        .transcript_page(tail, before)
        .map_err(|error| error.to_string())?;
    Ok(SessionTranscriptPage {
        id: detail.id,
        display_transcript,
        transcript_start,
        transcript_total,
        user_turn_total,
    })
}

fn run_session_message_action_in(
    store: &SessionStore,
    app_config: &AppConfigState,
    streaming_handles: &StreamingRunHandles,
    request: session_actions::MessageActionRequest,
) -> Result<(SessionDetail, bool), String> {
    streaming_handles.mutate_if_idle([request.session_id.as_str()], || {
        // Workspace authorization stays at the command layer; the
        // Conversation owns every history-shaped consequence of the action.
        validate_session_access(store, &request.session_id, app_config)?;
        let conversation =
            crate::conversation::Conversation::for_session(store, &request.session_id);
        if request.fork {
            let outcome = conversation
                .fork(crate::conversation::ForkTarget {
                    prompt_transcript_index: request.prompt_transcript_index,
                    expected_user_turns: request.expected_user_turns,
                    response_text: &request.response_text,
                    prompt: &request.retry_prompt,
                })
                .map_err(|error| error.to_string())?;
            Ok((outcome.detail, outcome.is_latest))
        } else {
            let detail = conversation
                .retry(crate::conversation::RetryTarget {
                    prompt_transcript_index: request.prompt_transcript_index,
                    expected_user_turns: request.expected_user_turns,
                    prompt: &request.retry_prompt,
                })
                .map_err(|error| error.to_string())?;
            Ok((detail, false))
        }
    })
}

#[tauri::command]
async fn run_session_message_action(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    streaming_handles: tauri::State<'_, StreamingRunHandles>,
    request: session_actions::MessageActionRequest,
) -> Result<SessionDetail, String> {
    let store = session_store
        .store
        .as_ref()
        .ok_or("Session store is unavailable")?;
    let source_detail = if request.fork {
        store.get_session(&request.session_id).ok().flatten()
    } else {
        None
    };
    let (forked, is_latest_fork) = run_session_message_action_in(
        store,
        app_config.inner(),
        streaming_handles.inner(),
        request,
    )?;
    if is_latest_fork && providers::is_acp_provider(&forked.provider) {
        if let Some(src_acp_id) = source_detail
            .as_ref()
            .and_then(|detail| detail.acp_session_id_for_backend(&forked.provider))
        {
            let cwd = app_config
                .store
                .as_ref()
                .and_then(|cfg| cfg.get_active_workspace().ok().flatten())
                .map(|ws| std::path::PathBuf::from(ws.path));
            if let Some(forked_acp_id) =
                acp::turn::fork_acp_session(&forked.provider, src_acp_id, cwd.as_deref()).await
            {
                let _ = store.set_acp_session_id(&forked.id, Some(&forked_acp_id));
            }
        }
    }
    Ok(forked)
}

#[tauri::command]
fn list_sessions(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    streaming_handles: tauri::State<'_, StreamingRunHandles>,
    workspace_id: Option<String>,
) -> Result<Vec<SessionRecord>, String> {
    validate_registered_workspace_id(workspace_id.as_deref(), app_config.inner())?;
    let workspace_id = workspace_id.or_else(|| match &app_config.store {
        Some(store) => store
            .get_workspace_path()
            .ok()
            .flatten()
            .and_then(|_| store.get_active_workspace().ok().flatten().map(|ws| ws.id)),
        None => None,
    });

    match &session_store.store {
        Some(store) => {
            // Clean up stale drafts on list, skipping sessions whose turn is
            // still streaming so the completed turn can persist.
            streaming_handles.mutate_excluding_in_flight(|in_flight| {
                let _ = store.clean_stale_drafts(in_flight);
                run_list_archive_maintenance(
                    store,
                    workspace_id.as_deref(),
                    app_config.inner(),
                    in_flight,
                );
            });
            store
                .list_sessions_for_workspace(workspace_id.as_deref())
                .map_err(|e| e.to_string())
        }
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

#[tauri::command]
fn list_archived_sessions(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    streaming_handles: tauri::State<'_, StreamingRunHandles>,
    workspace_id: Option<String>,
) -> Result<Vec<ArchivedSessionRecord>, String> {
    validate_registered_workspace_id(workspace_id.as_deref(), app_config.inner())?;
    let workspace_id = workspace_id.or_else(|| match &app_config.store {
        Some(store) => store
            .get_workspace_path()
            .ok()
            .flatten()
            .and_then(|_| store.get_active_workspace().ok().flatten().map(|ws| ws.id)),
        None => None,
    });

    match &session_store.store {
        Some(store) => {
            streaming_handles.mutate_excluding_in_flight(|in_flight| {
                run_list_archive_maintenance(
                    store,
                    workspace_id.as_deref(),
                    app_config.inner(),
                    in_flight,
                );
            });
            store
                .list_archived_sessions_for_workspace(workspace_id.as_deref())
                .map_err(|e| e.to_string())
        }
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

#[tauri::command]
fn get_archive_policy(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    workspace_id: Option<String>,
) -> Result<ArchivePolicy, String> {
    validate_optional_workspace_id_access(workspace_id.as_deref(), app_config.inner())?;
    match &session_store.store {
        Some(store) => store
            .get_archive_policy(workspace_id.as_deref())
            .map_err(|e| e.to_string()),
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

#[tauri::command]
fn set_archive_policy(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    workspace_id: Option<String>,
    retention_days: i64,
    auto_archive_hours: i64,
) -> Result<ArchivePolicy, String> {
    validate_archive_policy_values(retention_days, auto_archive_hours)?;
    if let Some(ref workspace_id) = workspace_id {
        validate_workspace_id_access(workspace_id, app_config.inner())?;
    }

    match &session_store.store {
        Some(store) => store
            .set_archive_policy(workspace_id.as_deref(), retention_days, auto_archive_hours)
            .map_err(|e| e.to_string()),
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

#[tauri::command]
fn clear_workspace_archive_policy(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    workspace_id: String,
) -> Result<ArchivePolicy, String> {
    validate_workspace_id_access(&workspace_id, app_config.inner())?;
    match &session_store.store {
        Some(store) => store
            .clear_workspace_archive_policy(&workspace_id)
            .map_err(|e| e.to_string()),
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

#[tauri::command]
fn get_archive_stats(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    workspace_id: Option<String>,
) -> Result<ArchiveStats, String> {
    validate_optional_workspace_id_access(workspace_id.as_deref(), app_config.inner())?;
    match &session_store.store {
        Some(store) => store
            .archive_stats(workspace_id.as_deref())
            .map_err(|e| e.to_string()),
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

#[tauri::command(async)]
fn run_archive_maintenance(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    streaming_handles: tauri::State<'_, StreamingRunHandles>,
    workspace_id: Option<String>,
) -> Result<ArchiveMaintenanceResult, String> {
    validate_optional_workspace_id_access(workspace_id.as_deref(), app_config.inner())?;
    match &session_store.store {
        Some(store) => streaming_handles
            .mutate_excluding_in_flight(|in_flight| {
                store.run_archive_maintenance(workspace_id.as_deref(), in_flight)
            })
            .map_err(|e| e.to_string()),
        None => Ok(ArchiveMaintenanceResult {
            archived_count: 0,
            deleted_count: 0,
        }),
    }
}

fn concise_batch_validation_reason(error: String, not_found_reason: &str) -> String {
    let lowercase = error.to_lowercase();
    if lowercase.contains("workspace") {
        "workspace mismatch".to_string()
    } else if lowercase.contains("not found") {
        not_found_reason.to_string()
    } else {
        error
    }
}

fn validate_batch_access(
    session_ids: &[String],
    not_found_reason: &str,
    validate: impl Fn(&str) -> Result<(), String>,
) -> (Vec<String>, Vec<SessionBatchFailure>) {
    let mut eligible = Vec::new();
    let mut failed = Vec::new();
    for session_id in session_ids {
        match validate(session_id) {
            Ok(()) => eligible.push(session_id.clone()),
            Err(error) => failed.push(SessionBatchFailure {
                id: session_id.clone(),
                reason: concise_batch_validation_reason(error, not_found_reason),
            }),
        }
    }
    (eligible, failed)
}

fn archive_sessions_in(
    store: &SessionStore,
    app_config: &AppConfigState,
    streaming_handles: &StreamingRunHandles,
    session_ids: &[String],
) -> ArchiveSessionsBatchResult {
    let (eligible_ids, validation_failures) =
        validate_batch_access(session_ids, "session not found", |session_id| {
            validate_session_access(store, session_id, app_config)
        });
    let mut result = streaming_handles.mutate_excluding_in_flight(|in_flight| {
        let mut result = ArchiveSessionsBatchResult::default();
        let mut runnable_ids = Vec::new();
        for session_id in eligible_ids {
            if in_flight.contains(&session_id) {
                result.failed.push(SessionBatchFailure {
                    id: session_id,
                    reason: "session is running".to_string(),
                });
            } else {
                runnable_ids.push(session_id);
            }
        }
        let mut store_result = store.archive_sessions_by_ids(&runnable_ids);
        result.archived.append(&mut store_result.archived);
        result.failed.append(&mut store_result.failed);
        result
    });
    let mut failed = validation_failures;
    failed.extend(result.failed);
    result.failed = failed;
    result
}

fn restore_archived_sessions_in(
    store: &SessionStore,
    app_config: &AppConfigState,
    session_ids: &[String],
) -> RestoreArchivedSessionsBatchResult {
    let (eligible_ids, validation_failures) =
        validate_batch_access(session_ids, "archived session not found", |session_id| {
            validate_archived_session_access(store, session_id, app_config)
        });
    let mut result = store.restore_archived_sessions_by_ids(&eligible_ids);
    let mut failed = validation_failures;
    failed.extend(result.failed);
    result.failed = failed;
    result
}

fn delete_archived_sessions_in(
    store: &SessionStore,
    app_config: &AppConfigState,
    session_ids: &[String],
) -> DeleteArchivedSessionsBatchResult {
    let (eligible_ids, validation_failures) =
        validate_batch_access(session_ids, "archived session not found", |session_id| {
            validate_archived_session_access(store, session_id, app_config)
        });
    let mut result = store.delete_archived_sessions_by_ids(&eligible_ids);
    let mut failed = validation_failures;
    failed.extend(result.failed);
    result.failed = failed;
    result
}

#[tauri::command]
fn archive_session(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    streaming_handles: tauri::State<'_, StreamingRunHandles>,
    session_id: String,
) -> Result<ArchivedSessionRecord, String> {
    match &session_store.store {
        Some(store) => {
            validate_session_access(store, &session_id, app_config.inner())?;
            streaming_handles.mutate_if_idle([session_id.as_str()], || {
                store
                    .archive_session(&session_id)
                    .map_err(|e| e.to_string())
            })
        }
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

#[tauri::command(async)]
fn archive_sessions(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    streaming_handles: tauri::State<'_, StreamingRunHandles>,
    session_ids: Vec<String>,
) -> Result<ArchiveSessionsBatchResult, String> {
    match &session_store.store {
        Some(store) => Ok(archive_sessions_in(
            store,
            app_config.inner(),
            streaming_handles.inner(),
            &session_ids,
        )),
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

#[tauri::command]
fn restore_archived_session(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    session_id: String,
) -> Result<SessionRecord, String> {
    match &session_store.store {
        Some(store) => {
            validate_archived_session_access(store, &session_id, app_config.inner())?;
            store
                .restore_archived_session(&session_id)
                .map_err(|e| e.to_string())
        }
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

#[tauri::command(async)]
fn restore_archived_sessions(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    session_ids: Vec<String>,
) -> Result<RestoreArchivedSessionsBatchResult, String> {
    match &session_store.store {
        Some(store) => Ok(restore_archived_sessions_in(
            store,
            app_config.inner(),
            &session_ids,
        )),
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

#[tauri::command]
fn delete_archived_session(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    session_id: String,
) -> Result<(), String> {
    match &session_store.store {
        Some(store) => {
            validate_archived_session_access(store, &session_id, app_config.inner())?;
            store
                .delete_archived_session(&session_id)
                .map_err(|e| e.to_string())
        }
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

#[tauri::command(async)]
fn delete_archived_sessions(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    session_ids: Vec<String>,
) -> Result<DeleteArchivedSessionsBatchResult, String> {
    match &session_store.store {
        Some(store) => Ok(delete_archived_sessions_in(
            store,
            app_config.inner(),
            &session_ids,
        )),
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

#[tauri::command(async)]
fn delete_expired_archived_sessions(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    workspace_id: Option<String>,
) -> Result<usize, String> {
    validate_optional_workspace_id_access(workspace_id.as_deref(), app_config.inner())?;
    match &session_store.store {
        Some(store) => {
            let policy = store
                .get_archive_policy(workspace_id.as_deref())
                .map_err(|e| e.to_string())?;
            store
                .delete_archived_sessions_older_than_days(
                    workspace_id.as_deref(),
                    policy.retention_days,
                )
                .map_err(|e| e.to_string())
        }
        None => Ok(0),
    }
}

#[tauri::command]
fn delete_session_cmd(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    streaming_handles: tauri::State<'_, StreamingRunHandles>,
    session_id: String,
) -> Result<(), String> {
    match &session_store.store {
        Some(store) => {
            validate_session_access(store, &session_id, app_config.inner())?;
            streaming_handles.mutate_if_idle([session_id.as_str()], || {
                store.delete_session(&session_id).map_err(|e| e.to_string())
            })
        }
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

#[tauri::command]
fn cleanup_stale_drafts(
    session_store: tauri::State<'_, SessionStoreState>,
    streaming_handles: tauri::State<'_, StreamingRunHandles>,
) -> Result<usize, String> {
    match &session_store.store {
        Some(store) => streaming_handles
            .mutate_excluding_in_flight(|in_flight| store.clean_stale_drafts(in_flight))
            .map_err(|e| e.to_string()),
        None => Ok(0),
    }
}

#[tauri::command(async)]
fn export_session(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    session_id: String,
    format: ExportFormat,
) -> Result<String, String> {
    match &session_store.store {
        Some(store) => {
            validate_session_access(store, &session_id, app_config.inner())?;

            let conversation = crate::conversation::Conversation::for_session(store, &session_id);
            match format {
                ExportFormat::Transcript => conversation
                    .export_transcript()
                    .map_err(|error| error.to_string()),
                ExportFormat::Debug => conversation
                    .export_debug()
                    .map_err(|error| error.to_string()),
                ExportFormat::Internal => {
                    let (display_transcript, model_history) = conversation
                        .internal_history()
                        .map_err(|error| error.to_string())?;
                    let detail = store
                        .get_session(&session_id)
                        .map_err(|e| e.to_string())?
                        .ok_or_else(|| format!("Session not found: {}", session_id))?;
                    // The command adds the metadata envelope; the history
                    // shapes inside are the Conversation's projection.
                    let export = serde_json::json!({
                        "session": {
                            "id": detail.id,
                            "title": detail.title,
                            "provider": detail.provider,
                            "model": detail.model,
                            "status": detail.status,
                            "workspace_id": detail.workspace_id,
                            "created_at": detail.created_at,
                            "updated_at": detail.updated_at,
                        },
                        "display_transcript": display_transcript,
                        "model_history": model_history,
                    });
                    serde_json::to_string_pretty(&export).map_err(|e| e.to_string())
                }
            }
        }
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

#[tauri::command(async)]
fn export_archived_sessions(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    session_ids: Vec<String>,
) -> Result<String, String> {
    match &session_store.store {
        Some(store) => {
            for session_id in &session_ids {
                validate_archived_session_access(store, session_id, app_config.inner())?;
            }
            store
                .export_archived_sessions(&session_ids)
                .map_err(|e| e.to_string())
        }
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

fn import_archived_sessions_checked(
    store: &SessionStore,
    app_config: &AppConfigState,
    payload: &str,
    workspace_id: Option<&str>,
) -> Result<Vec<ArchivedSessionRecord>, String> {
    validate_optional_workspace_id_access(workspace_id, app_config)?;
    let active_ws_id = active_workspace_id(app_config);
    let authorized_workspace = match (workspace_id, active_ws_id.as_deref()) {
        (Some(requested), Some(active)) if requested == active => Some(active),
        (None, None) => None,
        (Some(_), _) => {
            return Err("Workspace does not match the active workspace".to_string());
        }
        (None, Some(_)) => {
            return Err("Cannot import unscoped sessions while a workspace is active".to_string());
        }
    };
    store
        .import_archived_sessions(payload, authorized_workspace)
        .map_err(|e| e.to_string())
}

#[tauri::command(async)]
fn import_archived_sessions(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    payload: String,
    workspace_id: Option<String>,
) -> Result<Vec<ArchivedSessionRecord>, String> {
    match &session_store.store {
        Some(store) => import_archived_sessions_checked(
            store,
            app_config.inner(),
            &payload,
            workspace_id.as_deref(),
        ),
        None => Err(session_store
            .init_warning
            .clone()
            .unwrap_or_else(|| "Session store is unavailable".to_string())),
    }
}

#[tauri::command]
fn get_workspace_session_count(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    workspace_id: String,
) -> Result<i64, String> {
    validate_workspace_id_access(&workspace_id, app_config.inner())?;
    match &session_store.store {
        Some(store) => store
            .workspace_session_count(&workspace_id)
            .map_err(|e| e.to_string()),
        None => Ok(0),
    }
}

#[tauri::command]
fn create_session_note(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    session_id: String,
    note_type: String,
    content: String,
    source_message_id: Option<String>,
) -> Result<session_store::SessionNote, String> {
    match &session_store.store {
        Some(store) => {
            validate_session_access(store, &session_id, app_config.inner())?;
            store
                .create_note(
                    &session_id,
                    &note_type,
                    &content,
                    source_message_id.as_deref(),
                )
                .map_err(|e| e.to_string())
        }
        None => Err("Session store not initialized".to_string()),
    }
}

#[tauri::command]
fn list_session_notes(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    session_id: String,
) -> Result<Vec<session_store::SessionNote>, String> {
    match &session_store.store {
        Some(store) => {
            validate_session_access(store, &session_id, app_config.inner())?;
            store
                .list_unresolved_notes(&session_id)
                .map_err(|e| e.to_string())
        }
        None => Ok(vec![]),
    }
}

#[tauri::command]
fn resolve_session_note(
    session_store: tauri::State<'_, SessionStoreState>,
    app_config: tauri::State<'_, AppConfigState>,
    note_id: String,
) -> Result<(), String> {
    match &session_store.store {
        Some(store) => {
            validate_note_access(store, &note_id, app_config.inner())?;
            store.resolve_note(&note_id).map_err(|e| e.to_string())
        }
        None => Err("Session store not initialized".to_string()),
    }
}

fn active_workspace_id(app_config: &AppConfigState) -> Option<String> {
    match &app_config.store {
        Some(store) => store.get_active_workspace().ok().flatten().map(|ws| ws.id),
        None => None,
    }
}

fn validate_archive_policy_values(
    retention_days: i64,
    auto_archive_hours: i64,
) -> Result<(), String> {
    let retention_allowed = [7, 30, 90, 365];
    let auto_archive_allowed = [0, 1, 24, 168, 720];
    if !retention_allowed.contains(&retention_days) {
        return Err("retention_days must be one of 7, 30, 90, or 365".to_string());
    }
    if !auto_archive_allowed.contains(&auto_archive_hours) {
        return Err("auto_archive_hours must be one of 0, 1, 24, 168, or 720".to_string());
    }
    Ok(())
}

/// Validate an explicit optional workspace ID for app-wide session summary
/// lists. Unlike `validate_optional_workspace_id_access`, any registered
/// workspace is accepted; transcript access and mutations still require the
/// active workspace.
fn validate_registered_workspace_id(
    workspace_id: Option<&str>,
    app_config: &AppConfigState,
) -> Result<(), String> {
    let Some(id) = workspace_id else {
        return Ok(());
    };
    let store = app_config.store.as_ref().ok_or_else(|| {
        app_config
            .init_warning
            .clone()
            .unwrap_or_else(|| "App config store is unavailable".to_string())
    })?;
    let workspaces = store.list_workspaces().map_err(|e| e.to_string())?;
    if workspaces.iter().any(|workspace| workspace.id == id) {
        Ok(())
    } else {
        Err(format!("Workspace not found: {id}"))
    }
}

const SESSIONS_AUTO_ARCHIVED_EVENT: &str = "sessions-auto-archived";
const AUTO_ARCHIVE_SWEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// Archive maintenance archives and permanently deletes sessions, so listing
/// only runs it for the active workspace (or the unscoped list). Other
/// registered workspaces are listed without being modified.
fn run_list_archive_maintenance(
    store: &SessionStore,
    workspace_id: Option<&str>,
    app_config: &AppConfigState,
    in_flight: &HashSet<String>,
) -> Option<ArchiveMaintenanceResult> {
    let is_active =
        workspace_id.is_none_or(|id| active_workspace_id(app_config).as_deref() == Some(id));
    if !is_active {
        return None;
    }
    store.run_archive_maintenance(workspace_id, in_flight).ok()
}

/// Auto-archives stale live sessions across every registered workspace and
/// unscoped history using each scope's effective archive policy.
fn run_app_wide_auto_archive(
    store: &SessionStore,
    app_config: &AppConfigState,
    in_flight: &HashSet<String>,
) -> usize {
    let workspace_ids: Vec<String> = app_config
        .store
        .as_ref()
        .and_then(|config| config.list_workspaces().ok())
        .unwrap_or_default()
        .into_iter()
        .map(|ws| ws.id)
        .collect();
    let mut scopes: Vec<Option<&str>> = Vec::with_capacity(workspace_ids.len() + 1);
    scopes.push(None);
    scopes.extend(workspace_ids.iter().map(|id| Some(id.as_str())));
    match store.auto_archive_stale_sessions_for_workspaces(&scopes, in_flight) {
        Ok(count) => {
            if count > 0 {
                tracing::info!(
                    archived_count = count,
                    "auto-archived stale sessions across workspaces"
                );
            }
            count
        }
        Err(error) => {
            tracing::warn!(%error, "failed to auto-archive stale sessions");
            0
        }
    }
}

fn validate_workspace_id_access(
    workspace_id: &str,
    app_config: &AppConfigState,
) -> Result<(), String> {
    let active_ws_id = active_workspace_id(app_config)
        .ok_or_else(|| "No active workspace is available".to_string())?;
    if workspace_id != active_ws_id {
        return Err(format!(
            "Workspace {} is not the active workspace {}",
            workspace_id, active_ws_id
        ));
    }
    Ok(())
}

/// Validate an explicit optional workspace ID before a workspace-scoped read
/// or mutation. `None` preserves the existing unscoped/global fallback and is
/// not turned into an arbitrary workspace. `Some(id)` must match the active
/// workspace or be rejected before any store call.
fn validate_optional_workspace_id_access(
    workspace_id: Option<&str>,
    app_config: &AppConfigState,
) -> Result<(), String> {
    if let Some(id) = workspace_id {
        validate_workspace_id_access(id, app_config)?;
    }
    Ok(())
}

fn validate_session_access(
    store: &SessionStore,
    session_id: &str,
    app_config: &AppConfigState,
) -> Result<(), String> {
    let active_ws_id = active_workspace_id(app_config);
    store
        .validate_workspace_binding(session_id, active_ws_id.as_deref())
        .map_err(|e| e.to_string())
}

fn authorized_session_detail(
    store: &SessionStore,
    session_id: &str,
    app_config: &AppConfigState,
) -> Result<SessionDetail, String> {
    validate_session_access(store, session_id, app_config)?;
    store
        .get_session(session_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Session not found: {}", session_id))
}

fn validate_archived_session_access(
    store: &SessionStore,
    session_id: &str,
    app_config: &AppConfigState,
) -> Result<(), String> {
    let active_ws_id = active_workspace_id(app_config);
    store
        .validate_archived_workspace_binding(session_id, active_ws_id.as_deref())
        .map_err(|e| e.to_string())
}

fn validate_note_access(
    store: &SessionStore,
    note_id: &str,
    app_config: &AppConfigState,
) -> Result<(), String> {
    let session_id = store
        .note_session_id(note_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Session note not found: {}", note_id))?;
    validate_session_access(store, &session_id, app_config)
}

pub(crate) fn app_data_dir() -> PathBuf {
    resolve_app_data_dir(std::env::var_os("GOSPEL_DATA_DIR"))
}

fn resolve_app_data_dir(override_dir: Option<std::ffi::OsString>) -> PathBuf {
    match override_dir.filter(|value| !value.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => dirs::data_local_dir()
            .or_else(dirs::data_dir)
            .unwrap_or_else(std::env::temp_dir)
            .join("gospel"),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let cli = Cli::parse();

    // Discover local tools while Tauri starts the window.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    shell_environment::initialize();

    let app_config_state = match app_config::AppConfigStore::new() {
        Ok(store) => {
            match store.list_custom_providers() {
                Ok(providers) => providers::replace_custom_providers(providers),
                Err(error) => eprintln!("Warning: could not load custom providers: {error}"),
            }
            if let Some(ref dir_path) = cli.dir {
                let workspace_for_dir = match store.add_workspace(dir_path) {
                    Ok(ws) => Some(ws),
                    Err(AppConfigError::WorkspacePathExists(existing_path)) => {
                        match store.list_workspaces() {
                            Ok(workspaces) => workspaces
                                .into_iter()
                                .find(|workspace| workspace.path == existing_path),
                            Err(e) => {
                                eprintln!(
                                    "Warning: could not list workspaces for --dir activation: {}",
                                    e
                                );
                                None
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("Warning: could not add --dir workspace: {}", e);
                        None
                    }
                };

                if let Some(workspace) = workspace_for_dir {
                    if let Err(e) = store.set_active_workspace(&workspace.id) {
                        eprintln!("Warning: could not set --dir workspace as active: {}", e);
                    }
                }
            }
            AppConfigState {
                store: Some(store),
                init_warning: None,
            }
        }
        Err(e) => AppConfigState {
            store: None,
            init_warning: Some(format!(
                "App config store unavailable; provider visibility defaults to visible: {e}"
            )),
        },
    };

    let session_store_state = match session_store::SessionStore::new() {
        Ok(store) => SessionStoreState {
            store: Some(store),
            init_warning: None,
        },
        Err(e) => SessionStoreState {
            store: None,
            init_warning: Some(format!("Session store unavailable: {e}")),
        },
    };

    let mut trace_state = TraceState::new();
    trace_state.init();

    let states = AppStates {
        app_config: app_config_state,
        session_store: session_store_state,
        trace: trace_state,
    };

    core_builder(tauri::Builder::default(), states)
        .invoke_handler(dispatch_invoke(
            core_invoke_handler(),
            Some(wry_only_invoke_handler()),
        ))
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

struct AppStates {
    app_config: AppConfigState,
    session_store: SessionStoreState,
    trace: TraceState,
}

/// Commands whose signatures take a concrete Wry `AppHandle` (browser OAuth,
/// native folder dialog, streaming turn adapters). Only callable in the real
/// runtime; MockRuntime IPC tests cover `core_invoke_handler`.
const WRY_ONLY_COMMANDS: [&str; 4] = [
    "complete_streaming",
    "start_provider_oauth",
    "pick_workspace_directory",
    "start_mcp_server_oauth",
];

type InvokeHandler<R> = Box<dyn Fn(tauri::ipc::Invoke<R>) -> bool + Send + Sync + 'static>;

fn core_invoke_handler<R: tauri::Runtime>() -> InvokeHandler<R> {
    Box::new(tauri::generate_handler![
        set_api_key,
        delete_api_key,
        get_model_availability,
        set_provider_visibility,
        get_model_preferences,
        set_model_preferences,
        list_mcp_servers,
        create_mcp_server,
        update_mcp_server,
        delete_mcp_server,
        set_mcp_server_enabled,
        trust_mcp_server,
        revoke_trust_mcp_server,
        refresh_mcp_server,
        list_custom_providers,
        save_custom_provider,
        delete_custom_provider,
        logout_mcp_server_oauth,
        preview_import_mcp_servers,
        apply_import_mcp_servers,
        cancel_streaming,
        is_provider_authenticated,
        list_oauth_providers,
        logout_provider_oauth,
        resolve_approval_request,
        get_approval_policy,
        set_autonomy_mode,
        add_approval_allow_rule,
        add_approval_reject_rule,
        remove_approval_rule,
        clear_approval_rules,
        list_workspaces,
        add_workspace,
        remove_workspace,
        set_active_workspace,
        get_active_workspace,
        get_workspace_git_context,
        list_skills,
        reload_skills,
        list_agents,
        list_bounty_findings,
        set_bounty_verdict,
        approve_bounty_checkpoint,
        store_bounty_secret,
        delete_bounty_secret,
        reload_agents,
        harvest_skill_optimization_tasks,
        run_skill_selection_replay,
        optimize_skill_from_sessions,
        apply_skill_edits,
        evaluate_skill_selection_gate,
        record_rejected_skill_edits,
        stage_optimized_skill,
        prepare_student_skill_turn,
        conclude_skill_optimization,
        score_skill_replay,
        list_staged_skills,
        adopt_staged_skill,
        create_session,
        update_session_model_selection,
        update_session_title,
        get_session_agent,
        set_session_agent,
        generate_session_title,
        get_session,
        run_session_message_action,
        list_sessions,
        list_archived_sessions,
        get_archive_policy,
        set_archive_policy,
        clear_workspace_archive_policy,
        get_archive_stats,
        run_archive_maintenance,
        archive_session,
        archive_sessions,
        restore_archived_session,
        restore_archived_sessions,
        delete_archived_session,
        delete_archived_sessions,
        delete_expired_archived_sessions,
        delete_session_cmd,
        cleanup_stale_drafts,
        export_session,
        export_archived_sessions,
        import_archived_sessions,
        get_workspace_session_count,
        create_session_note,
        list_session_notes,
        resolve_session_note,
        gospel_reject_review_comment,
        gospel_record_review_outcome,
        read_harness_plan,
    ])
}

fn wry_only_invoke_handler() -> InvokeHandler<tauri::Wry> {
    Box::new(tauri::generate_handler![
        complete_streaming,
        start_provider_oauth,
        pick_workspace_directory,
        start_mcp_server_oauth
    ])
}

fn dispatch_invoke<R: tauri::Runtime>(
    core: InvokeHandler<R>,
    wry_only: Option<InvokeHandler<R>>,
) -> impl Fn(tauri::ipc::Invoke<R>) -> bool + Send + Sync + 'static {
    move |invoke| {
        if WRY_ONLY_COMMANDS.contains(&invoke.message.command()) {
            match &wry_only {
                Some(handler) => handler(invoke),
                None => false,
            }
        } else {
            core(invoke)
        }
    }
}

fn core_builder<R: tauri::Runtime>(
    builder: tauri::Builder<R>,
    states: AppStates,
) -> tauri::Builder<R> {
    let builder = builder
        .manage(states.app_config)
        .manage(states.session_store)
        .manage(states.trace)
        .manage(SkillCache::new())
        .manage(AgentCache::new())
        .manage(ApprovalBrokerState::new())
        .manage(StreamingRunHandles::new())
        .manage(Arc::new(acp::turn::AcpRunRegistry::new()))
        .manage(mcp_runtime::McpRuntime::new())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init());
    #[cfg(feature = "e2e")]
    let builder = builder
        .plugin(tauri_plugin_wdio::init())
        .plugin(tauri_plugin_wdio_webdriver::init());

    builder.setup(|app| {
        let emitter = Arc::new(TauriApprovalEventEmitter {
            app: app.handle().clone(),
        });
        let broker = Arc::new(ApprovalBroker::new(emitter));
        app.state::<ApprovalBrokerState>().install(broker);

        // Reconnect previously enabled + approved custom MCP servers in
        // the background; each connect updates its own diagnostics row.
        let handle = app.handle().clone();
        tauri::async_runtime::spawn(async move {
            let app_config = handle.state::<AppConfigState>();
            let Some(store) = app_config.store.as_ref() else {
                return;
            };
            let servers = match store.list_mcp_servers() {
                Ok(servers) => servers,
                Err(error) => {
                    tracing::warn!(%error, "failed to list MCP servers on startup");
                    return;
                }
            };
            let runtime = handle.state::<mcp_runtime::McpRuntime>();
            for server in servers {
                if server.kind != mcp::MCP_KIND_CUSTOM || !server.enabled || !server.trusted {
                    continue;
                }
                let _ = runtime.connect_and_report(store, &server.id).await;
            }
        });

        let sweep_handle = app.handle().clone();
        tauri::async_runtime::spawn(async move {
            // Initial pass runs here, off the main thread, instead of
            // blocking Builder startup before the first window.
            {
                let session_store = sweep_handle.state::<SessionStoreState>();
                if let Some(store) = session_store.store.as_ref() {
                    let app_config = sweep_handle.state::<AppConfigState>();
                    let archived_count =
                        run_app_wide_auto_archive(store, app_config.inner(), &HashSet::new());
                    if archived_count > 0 {
                        let _ = sweep_handle.emit(SESSIONS_AUTO_ARCHIVED_EVENT, archived_count);
                    }
                }
            }
            let mut interval = tokio::time::interval(AUTO_ARCHIVE_SWEEP_INTERVAL);
            // The initial pass above replaces the startup pass; wait a
            // full interval before the first periodic sweep.
            interval.tick().await;
            loop {
                interval.tick().await;
                let session_store = sweep_handle.state::<SessionStoreState>();
                let Some(store) = session_store.store.as_ref() else {
                    continue;
                };
                let app_config = sweep_handle.state::<AppConfigState>();
                let streaming_handles = sweep_handle.state::<StreamingRunHandles>();
                let archived_count = streaming_handles.mutate_excluding_in_flight(|in_flight| {
                    run_app_wide_auto_archive(store, app_config.inner(), in_flight)
                });
                if archived_count > 0 {
                    let _ = sweep_handle.emit(SESSIONS_AUTO_ARCHIVED_EVENT, archived_count);
                }
            }
        });
        Ok(())
    })
}

#[tauri::command]
async fn gospel_reject_review_comment(
    app_config: tauri::State<'_, AppConfigState>,
    comment: review::ReviewComment,
) -> Result<(), String> {
    let workspace = match &app_config.store {
        Some(store) => store
            .get_active_workspace()
            .map_err(|e| format!("Failed to get active workspace: {}", e))?,
        None => return Err("App config store is unavailable".to_string()),
    }
    .ok_or_else(|| "No active workspace selected".to_string())?;

    let workspace_path = PathBuf::from(workspace.path);
    remember_rejected_review_comment(&workspace_path, &comment).await
}

async fn remember_rejected_review_comment(
    workspace_path: &Path,
    comment: &review::ReviewComment,
) -> Result<(), String> {
    let _guard = REJECTION_STORE_LOCK.lock().await;
    validate_active_workspace_path(workspace_path)?;
    let mut store = review::anti_pattern::AntiPatternStore::load(workspace_path)?;
    store.add_rejection(
        comment.focus,
        &comment.file,
        comment.line_start,
        comment.line_end,
        &comment.title,
    );
    store.save(workspace_path)
}

#[tauri::command]
async fn gospel_record_review_outcome(
    app_config: tauri::State<'_, AppConfigState>,
    run_id: String,
    comment_id: String,
    outcome: review::ReviewOutcome,
) -> Result<review::ReviewOutcomeOutput, String> {
    let workspace = match &app_config.store {
        Some(store) => store
            .get_active_workspace()
            .map_err(|e| format!("Failed to get active workspace: {}", e))?,
        None => return Err("App config store is unavailable".to_string()),
    }
    .ok_or_else(|| "No active workspace selected".to_string())?;

    let workspace_path = PathBuf::from(workspace.path);
    let _guard = REJECTION_STORE_LOCK.lock().await;
    validate_active_workspace_path(&workspace_path)?;
    review::outcome::record_review_outcome(&workspace_path, &run_id, &comment_id, outcome)
}

#[cfg(test)]
mod review_rejection_tests {
    use super::*;
    use tempfile::tempdir;

    fn review_comment(title: &str, evidence: &str) -> review::ReviewComment {
        review::ReviewComment {
            comment_id: String::new(),
            file: "src/main.rs".to_string(),
            line_start: 10,
            line_end: 12,
            severity: review::Severity::High,
            category: "injection".to_string(),
            focus: review::ReviewFocus::Security,
            focus_subcategory: None,
            cwe_id: Some("CWE-78".to_string()),
            cwe_name: Some("OS Command Injection".to_string()),
            title: title.to_string(),
            description: "User input reaches a shell command.".to_string(),
            rationale: Some("Rejecting this finding should persist.".to_string()),
            evidence: evidence.to_string(),
            suggestion: Some("Avoid shell execution.".to_string()),
            verification_plan: Some("Run the review again and verify it is filtered.".to_string()),
            signal_tier: review::SignalTier::Tier1,
        }
    }

    #[tokio::test]
    async fn rejected_review_comment_requires_existing_workspace() {
        let dir = tempdir().unwrap();
        let missing = dir.path().join("missing-workspace");
        let comment = review_comment("Unsanitized command", "Command::new(\"sh\")");

        let error = remember_rejected_review_comment(&missing, &comment)
            .await
            .unwrap_err();

        assert!(error.contains("Workspace path does not exist"));
        assert!(!missing.exists());
    }

    #[tokio::test]
    async fn rejected_review_comment_updates_preserve_existing_rejections() {
        let dir = tempdir().unwrap();
        let first = review_comment("Unsanitized command", "Command::new(\"sh\")");
        let second = review_comment("Leaky log", "println!(\"token={token}\")");

        remember_rejected_review_comment(dir.path(), &first)
            .await
            .unwrap();
        remember_rejected_review_comment(dir.path(), &second)
            .await
            .unwrap();

        let store = review::anti_pattern::AntiPatternStore::load(dir.path()).unwrap();
        assert!(store.is_rejected(
            first.focus,
            &first.file,
            first.line_start,
            first.line_end,
            &first.title
        ));
        assert!(store.is_rejected(
            second.focus,
            &second.file,
            second.line_start,
            second.line_end,
            &second.title
        ));
    }
}

#[cfg(test)]
mod workspace_response_tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn list_and_active_workspace_responses_use_derived_session_counts() {
        let root = tempdir().unwrap();
        let first_path = root.path().join("first");
        let second_path = root.path().join("second");
        std::fs::create_dir_all(&first_path).unwrap();
        std::fs::create_dir_all(&second_path).unwrap();

        let app_store = crate::app_config::AppConfigStore::in_memory_for_test().unwrap();
        let first_workspace = app_store
            .add_workspace(first_path.to_str().unwrap())
            .unwrap();
        let second_workspace = app_store
            .add_workspace(second_path.to_str().unwrap())
            .unwrap();
        app_store
            .set_active_workspace(&first_workspace.id)
            .expect("active workspace can be set");

        let session_store = SessionStore::in_memory_for_test().unwrap();
        let active = session_store
            .create_session("Active", "openai", "gpt-4", Some(&first_workspace.id))
            .unwrap();
        let errored = session_store
            .create_session("Errored", "openai", "gpt-4", Some(&first_workspace.id))
            .unwrap();
        let draft = session_store
            .create_session("Draft", "openai", "gpt-4", Some(&first_workspace.id))
            .unwrap();

        session_store.update_status(&active.id, "active").unwrap();
        session_store.update_status(&errored.id, "error").unwrap();

        let app_state = AppConfigState {
            store: Some(app_store),
            init_warning: None,
        };
        let session_state = SessionStoreState {
            store: Some(session_store),
            init_warning: None,
        };

        let workspaces = list_workspaces_response(&app_state, &session_state).unwrap();
        let first = workspaces
            .iter()
            .find(|workspace| workspace.id == first_workspace.id)
            .unwrap();
        let second = workspaces
            .iter()
            .find(|workspace| workspace.id == second_workspace.id)
            .unwrap();

        assert_eq!(first.session_count, 2);
        assert_eq!(second.session_count, 0);

        let active_workspace = get_active_workspace_response(&app_state, &session_state)
            .unwrap()
            .unwrap();
        assert_eq!(active_workspace.id, first_workspace.id);
        assert_eq!(active_workspace.session_count, 2);
        assert_eq!(
            session_state
                .store
                .as_ref()
                .unwrap()
                .get_session(&draft.id)
                .unwrap()
                .unwrap()
                .status,
            "draft"
        );

        let missing_session_state = SessionStoreState {
            store: None,
            init_warning: None,
        };
        let fallback_workspaces =
            list_workspaces_response(&app_state, &missing_session_state).unwrap();
        assert!(fallback_workspaces
            .iter()
            .all(|workspace| workspace.session_count == 0));
    }
}

#[cfg(test)]
mod streaming_run_handles_tests {
    use super::*;

    #[test]
    fn cancel_with_no_in_flight_handle_is_idempotent() {
        let handles = StreamingRunHandles::new();
        // Cancelling a session that was never streamed must not error.
        handles.cancel("never-streamed");
        // The map stays empty.
        assert!(handles.inner.lock().unwrap().is_empty());
    }

    #[test]
    fn dropping_the_only_registration_clears_the_session() {
        let handles = StreamingRunHandles::new();
        let (abort_handle, _reg) = futures::future::AbortHandle::new_pair();
        let probe = abort_handle.clone();
        let guard = handles.register(Some("session-1"), "run-session-1", abort_handle);
        assert!(handles.inner.lock().unwrap().contains_key("session-1"));

        // A run that completes without cancellation is not aborted.
        drop(guard);
        assert!(handles.inner.lock().unwrap().is_empty());
        assert!(!probe.is_aborted());
    }

    #[test]
    fn cancel_signals_but_stays_in_flight_until_the_registration_drops() {
        let handles = StreamingRunHandles::new();
        let (abort_handle, _reg) = futures::future::AbortHandle::new_pair();
        let probe = abort_handle.clone();
        let guard = handles.register(Some("session-1"), "run-session-1", abort_handle);

        handles.cancel("session-1");
        // The cancellation signal fires, but the key still covers the
        // session while its stop is settling.
        assert!(probe.is_aborted());
        assert!(handles.inner.lock().unwrap().contains_key("session-1"));
        assert!(handles.mutate_if_idle(["session-1"], || Ok(())).is_err());

        // A duplicate cancel neither errors nor releases the session early.
        handles.cancel("session-1");
        assert!(handles.mutate_if_idle(["session-1"], || Ok(())).is_err());

        drop(guard);
        assert!(handles.mutate_if_idle(["session-1"], || Ok(())).is_ok());
    }

    #[test]
    fn replacement_aborts_the_old_run_whose_cleanup_retains_the_newer() {
        let handles = StreamingRunHandles::new();
        let (old_handle, old_registration) = futures::future::AbortHandle::new_pair();
        let old_probe = old_handle.clone();
        let old_guard = handles.register(Some("session-1"), "run-old", old_handle);

        let (new_handle, _new_registration) = futures::future::AbortHandle::new_pair();
        let new_probe = new_handle.clone();
        let new_guard = handles.register(Some("session-1"), "run-new", new_handle);

        // Registering the replacement aborts the previous run but keeps its
        // queue entry until its own registration drops.
        assert!(old_probe.is_aborted());
        assert!(!new_probe.is_aborted());
        assert!(futures::executor::block_on(futures::future::Abortable::new(
            futures::future::pending::<()>(),
            old_registration,
        ))
        .is_err());

        // The stale run's completion neither removes nor aborts the newer run.
        drop(old_guard);
        assert!(handles.inner.lock().unwrap().contains_key("session-1"));
        assert!(!new_probe.is_aborted());

        drop(new_guard);
        assert!(handles.inner.lock().unwrap().is_empty());
    }

    #[test]
    fn registrations_on_one_session_do_not_affect_another() {
        let handles = StreamingRunHandles::new();
        let (handle_1, _reg_1) = futures::future::AbortHandle::new_pair();
        let (handle_2, _reg_2) = futures::future::AbortHandle::new_pair();
        let probe_2 = handle_2.clone();
        let guard_1 = handles.register(Some("session-1"), "run-session-1", handle_1);
        let _guard_2 = handles.register(Some("session-2"), "run-session-2", handle_2);
        handles.cancel("session-1");
        assert!(!probe_2.is_aborted());
        drop(guard_1);
        assert!(handles.inner.lock().unwrap().contains_key("session-2"));
    }

    #[test]
    fn mutate_if_idle_refuses_in_flight_sessions_without_mutating() {
        let handles = StreamingRunHandles::new();
        let (handle, _reg) = futures::future::AbortHandle::new_pair();
        let guard = handles.register(Some("session-1"), "run-session-1", handle);

        let mut mutated = false;
        let err = handles
            .mutate_if_idle(["session-2", "session-1"], || {
                mutated = true;
                Ok(())
            })
            .unwrap_err();
        assert!(err.contains("in-flight turn"));
        assert!(!mutated);

        let result = handles.mutate_if_idle(["session-2"], || Ok("archived"));
        assert_eq!(result.unwrap(), "archived");

        drop(guard);
        assert!(handles.mutate_if_idle(["session-1"], || Ok(())).is_ok());
    }

    #[test]
    fn mutations_hold_the_handle_lock_so_no_turn_can_register() {
        let handles = StreamingRunHandles::new();
        handles
            .mutate_if_idle(["session-1"], || {
                assert!(handles.inner.try_lock().is_err());
                Ok(())
            })
            .unwrap();
        handles.mutate_excluding_in_flight(|_| {
            assert!(handles.inner.try_lock().is_err());
        });
        assert!(handles.inner.try_lock().is_ok());
    }

    #[test]
    fn mutate_excluding_in_flight_passes_registered_session_ids() {
        let handles = StreamingRunHandles::new();
        handles.mutate_excluding_in_flight(|in_flight| assert!(in_flight.is_empty()));

        let (handle_1, _reg_1) = futures::future::AbortHandle::new_pair();
        let (handle_2, _reg_2) = futures::future::AbortHandle::new_pair();
        let guard_1 = handles.register(Some("session-1"), "run-session-1", handle_1);
        let _guard_2 = handles.register(Some("session-2"), "run-session-2", handle_2);
        // A cancelled turn is still excluded while its registration lives.
        handles.cancel("session-1");

        let in_flight = handles.mutate_excluding_in_flight(|in_flight| in_flight.clone());
        assert_eq!(
            in_flight,
            HashSet::from(["session-1".to_string(), "session-2".to_string()])
        );

        drop(guard_1);
        let in_flight = handles.mutate_excluding_in_flight(|in_flight| in_flight.clone());
        assert_eq!(in_flight, HashSet::from(["session-2".to_string()]));
    }

    #[tokio::test]
    async fn cancel_run_aborts_only_the_targeted_run() {
        let handles = StreamingRunHandles::new();
        let mut older = Box::pin(handles.run_turn(
            Some("session-1"),
            "run-older",
            futures::future::pending::<()>(),
            || (),
        ));
        let mut newest = Box::pin(handles.run_turn(
            Some("session-1"),
            "run-newest",
            async { "newest ran" },
            || "newest cancelled",
        ));
        assert!(futures::poll!(&mut older).is_pending());
        assert!(futures::poll!(&mut newest).is_pending());

        handles.cancel_run("run-older");

        assert!(futures::poll!(&mut older).is_ready());
        match futures::poll!(&mut newest) {
            futures::task::Poll::Ready(result) => assert_eq!(result, "newest ran"),
            futures::task::Poll::Pending => panic!("newest run remained queued"),
        }
    }

    #[tokio::test]
    async fn tombstoned_registration_is_aborted_on_arrival() {
        let handles = StreamingRunHandles::new();
        handles.cancel_run("run-tombstoned");

        let result = handles
            .run_turn(
                Some("session-1"),
                "run-tombstoned",
                async { panic!("tombstoned turn executed") },
                || "cancelled",
            )
            .await;

        assert_eq!(result, "cancelled");
        assert!(!handles
            .inner
            .lock()
            .unwrap()
            .tombstones
            .contains("run-tombstoned"));
        handles.mutate_if_idle(["session-1"], || Ok(())).unwrap();
    }

    #[tokio::test]
    async fn sessionless_run_can_be_cancelled_by_id() {
        let handles = StreamingRunHandles::new();
        let mut turn = Box::pin(handles.run_turn(
            None,
            "run-local",
            futures::future::pending::<&'static str>(),
            || "cancelled",
        ));
        assert!(futures::poll!(&mut turn).is_pending());
        let mut other =
            Box::pin(handles.run_turn(None, "run-local-other", async { "ran" }, || "cancelled"));
        match futures::poll!(&mut other) {
            futures::task::Poll::Ready(result) => assert_eq!(result, "ran"),
            futures::task::Poll::Pending => panic!("sessionless run waited on a FIFO permit"),
        }

        handles.mutate_excluding_in_flight(|in_flight| assert!(in_flight.is_empty()));
        handles.mutate_if_idle(["any-session"], || Ok(())).unwrap();

        handles.cancel_run("run-local");

        match futures::poll!(&mut turn) {
            futures::task::Poll::Ready(result) => assert_eq!(result, "cancelled"),
            futures::task::Poll::Pending => panic!("sessionless run was not aborted"),
        }
        assert!(handles.inner.lock().unwrap().is_empty());
    }
}

#[cfg(test)]
mod session_export {
    use super::*;

    fn fixture_display_transcript() -> String {
        serde_json::json!([
            {"role": "user", "content": "please read foo"},
            {
                "role": "assistant",
                "content": "Let me check.",
                "blocks": [
                    {"kind": "text", "id": "text-0", "text": "Let me check."},
                    {
                        "kind": "tool",
                        "id": "call-1",
                        "name": "read_file",
                        "arguments": {"path": "src/lib.rs"},
                        "result": "top secret file contents",
                        "status": "completed"
                    }
                ]
            },
            {
                "role": "assistant",
                "content": "",
                "blocks": [
                    {
                        "kind": "tool",
                        "id": "edit-1",
                        "name": "source_edit",
                        "arguments": {"old_text": "secret old", "new_text": "secret new"},
                        "result": null,
                        "status": "completed"
                    }
                ]
            },
            {
                "role": "assistant",
                "content": "Error: boom",
                "blocks": [],
                "error": true,
                "controlled_stop": false
            }
        ])
        .to_string()
    }

    #[test]
    fn slice_display_transcript_returns_tail_and_earlier_pages() {
        let entries = serde_json::json!([
            {"role": "user", "content": "e0"},
            {"role": "assistant", "content": "e1"},
            {"role": "user", "content": "e2"},
            {"role": "assistant", "content": "e3"},
            {"role": "user", "content": "e4"},
        ]);
        let transcript_entries = entries.as_array().unwrap();

        // First page: the last two entries.
        let (page, start, total) = slice_display_transcript(transcript_entries, Some(2), None);
        assert_eq!((start, total), (3, 5));
        let entries: Vec<serde_json::Value> = serde_json::from_str(&page).unwrap();
        assert_eq!(entries[0]["content"], "e3");
        assert_eq!(entries[1]["content"], "e4");

        // Earlier page: the two entries before index 3.
        let (page, start, total) = slice_display_transcript(transcript_entries, Some(2), Some(3));
        assert_eq!((start, total), (1, 5));
        let entries: Vec<serde_json::Value> = serde_json::from_str(&page).unwrap();
        assert_eq!(entries[0]["content"], "e1");
        assert_eq!(entries[1]["content"], "e2");

        // Tail larger than the range clamps to the start of the transcript.
        let (page, start, _) = slice_display_transcript(transcript_entries, Some(50), Some(1));
        assert_eq!(start, 0);
        let entries: Vec<serde_json::Value> = serde_json::from_str(&page).unwrap();
        assert_eq!(entries.len(), 1);

        // No paging returns everything.
        let (page, start, total) = slice_display_transcript(transcript_entries, None, None);
        assert_eq!((start, total), (0, 5));
        let entries: Vec<serde_json::Value> = serde_json::from_str(&page).unwrap();
        assert_eq!(entries.len(), 5);
    }

    #[test]
    fn transcript_projection_removes_tool_blocks_and_arguments() {
        let projected = project_transcript(&fixture_display_transcript());
        let value: serde_json::Value = serde_json::from_str(&projected).unwrap();

        let assistant_with_tools = &value[1];
        assert!(assistant_with_tools.get("blocks").is_none());
        assert!(assistant_with_tools.get("arguments").is_none());
        assert_eq!(assistant_with_tools["role"], "assistant");
        assert_eq!(assistant_with_tools["content"], "Let me check.");

        let edit_entry = &value[2];
        assert!(edit_entry.get("blocks").is_none());
        assert!(edit_entry.get("arguments").is_none());
    }

    #[test]
    fn transcript_projection_preserves_user_assistant_text_and_status() {
        let projected = project_transcript(&fixture_display_transcript());
        let value: serde_json::Value = serde_json::from_str(&projected).unwrap();

        assert_eq!(value[0]["role"], "user");
        assert_eq!(value[0]["content"], "please read foo");

        let error_entry = &value[3];
        assert_eq!(error_entry["content"], "Error: boom");
        assert_eq!(error_entry["error"], true);
        assert_eq!(error_entry["controlled_stop"], false);
    }

    #[test]
    fn transcript_projection_contains_no_tool_names_ids_or_result_bodies() {
        let projected = project_transcript(&fixture_display_transcript());
        assert!(!projected.contains("read_file"));
        assert!(!projected.contains("call-1"));
        assert!(!projected.contains("source_edit"));
        assert!(!projected.contains("top secret file contents"));
        assert!(!projected.contains("old_text"));
        assert!(!projected.contains("new_text"));
    }

    #[test]
    fn debug_projection_keeps_tool_identity_without_result_bodies() {
        let projected = project_debug(&fixture_display_transcript());
        let value: serde_json::Value = serde_json::from_str(&projected).unwrap();

        assert!(projected.contains("read_file"));
        assert!(projected.contains("call-1"));
        assert!(!projected.contains("top secret file contents"));
        assert!(!projected.contains("old_text"));
        assert!(!projected.contains("secret old"));
        assert!(!projected.contains("secret new"));

        let tool_block = &value[1]["blocks"][1];
        assert_eq!(tool_block["name"], "read_file");
        assert_eq!(tool_block["id"], "call-1");
        assert_eq!(tool_block["status"], "completed");
        assert!(tool_block["result"].as_str().unwrap().contains("[redacted"));
        assert!(tool_block.get("arguments").is_none());
    }

    #[test]
    fn debug_projection_redacts_tool_result_with_length_marker() {
        let projected = project_debug(&fixture_display_transcript());
        let value: serde_json::Value = serde_json::from_str(&projected).unwrap();

        let tool_block = &value[1]["blocks"][1];
        let result_marker = tool_block["result"].as_str().unwrap();
        assert!(result_marker.starts_with("[redacted: "));
        assert!(result_marker.contains("bytes]"));
    }

    #[test]
    fn debug_projection_redacts_and_bounds_tool_metadata() {
        let token = format!("sk-{}", "x".repeat(40));
        let oversized_id = "id".repeat(200);
        let raw = serde_json::json!([{
            "role": "assistant",
            "content": "diagnostic",
            "blocks": [{
                "kind": "tool",
                "id": oversized_id,
                "name": token,
                "status": "completed"
            }]
        }])
        .to_string();

        let projected = project_debug(&raw);
        let value: serde_json::Value = serde_json::from_str(&projected).unwrap();
        let tool = &value[0]["blocks"][0];

        assert!(!projected.contains(&token));
        assert!(tool["name"].as_str().unwrap().contains("[REDACTED]"));
        assert!(tool["id"].as_str().unwrap().len() <= 200);
    }

    #[test]
    fn internal_export_is_only_format_with_model_history() {
        // Internal format is exercised via export_session with a live store;
        // here we assert the projections never emit model_history.
        let transcript = project_transcript(&fixture_display_transcript());
        let debug = project_debug(&fixture_display_transcript());
        assert!(!transcript.contains("model_history"));
        assert!(!debug.contains("model_history"));
    }

    #[test]
    fn malformed_display_transcript_does_not_return_raw_input() {
        let raw = "this is not json at all {broken";
        let transcript = project_transcript(raw);
        let debug = project_debug(raw);

        assert_eq!(transcript, "[]");
        assert_eq!(debug, "[]");
        assert_ne!(transcript, raw);
        assert_ne!(debug, raw);
    }

    #[test]
    fn projections_omit_malformed_entries_and_nested_object_values() {
        let raw = serde_json::json!([
            {
                "role": "user",
                "content": {"nested": "secret"},
                "error": "not a bool",
                "controlled_stop": {"nested": true}
            },
            {
                "role": "invalid_role",
                "content": "hello"
            },
            {
                "role": "assistant",
                "content": "valid content",
                "blocks": [
                    "not an object",
                    {
                        "kind": {"nested": "tool"},
                        "id": "call-1",
                        "name": "read_file",
                        "status": "completed",
                        "result": {"nested": "payload"}
                    }
                ]
            }
        ])
        .to_string();

        let transcript = project_transcript(&raw);
        let debug = project_debug(&raw);

        assert!(!transcript.contains("nested"));
        assert!(!transcript.contains("secret"));
        assert!(!transcript.contains("invalid_role"));
        assert!(!debug.contains("secret"));
        assert!(!debug.contains("payload"));
        assert!(!debug.contains("invalid_role"));

        let tr_val: serde_json::Value = serde_json::from_str(&transcript).unwrap();
        assert_eq!(tr_val.as_array().unwrap().len(), 2);
        assert_eq!(tr_val[0]["role"], "user");
        assert!(tr_val[0].get("content").is_none());
        assert!(tr_val[0].get("error").is_none());
        assert!(tr_val[0].get("controlled_stop").is_none());

        let dbg_val: serde_json::Value = serde_json::from_str(&debug).unwrap();
        let blocks = dbg_val[1]["blocks"].as_array().unwrap();
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].get("kind").is_none());
        assert_eq!(blocks[0]["id"], "call-1");
        assert!(blocks[0].get("result").is_none());
    }
}

#[cfg(test)]
mod session_access {
    use super::*;
    use crate::app_config::AppConfigStore;
    use tempfile::tempdir;

    fn setup() -> (
        tempfile::TempDir,
        AppConfigState,
        SessionStore,
        String,
        String,
    ) {
        let root = tempdir().unwrap();
        let first_path = root.path().join("first");
        let second_path = root.path().join("second");
        std::fs::create_dir_all(&first_path).unwrap();
        std::fs::create_dir_all(&second_path).unwrap();

        let app_store = AppConfigStore::in_memory_for_test().unwrap();
        let first_workspace = app_store
            .add_workspace(first_path.to_str().unwrap())
            .unwrap();
        let second_workspace = app_store
            .add_workspace(second_path.to_str().unwrap())
            .unwrap();
        app_store.set_active_workspace(&first_workspace.id).unwrap();

        let app_state = AppConfigState {
            store: Some(app_store),
            init_warning: None,
        };
        let session_store = SessionStore::in_memory_for_test().unwrap();

        (
            root,
            app_state,
            session_store,
            first_workspace.id,
            second_workspace.id,
        )
    }

    fn archivable_session(store: &SessionStore, title: &str, workspace_id: &str) -> SessionRecord {
        let session = store
            .create_session(title, "openai", "gpt-4", Some(workspace_id))
            .unwrap();
        store.update_status(&session.id, "active").unwrap();
        session
    }

    fn failure_reason<'a>(failures: &'a [SessionBatchFailure], id: &str) -> &'a str {
        failures
            .iter()
            .find(|failure| failure.id == id)
            .unwrap_or_else(|| panic!("missing itemized failure for {id}"))
            .reason
            .as_str()
    }

    #[test]
    fn validate_optional_workspace_id_rejects_inactive_workspace() {
        let (_root, app_state, _session_store, first_id, second_id) = setup();

        assert!(validate_optional_workspace_id_access(Some(&second_id), &app_state).is_err());
        assert!(validate_optional_workspace_id_access(Some(&first_id), &app_state).is_ok());
        assert!(validate_optional_workspace_id_access(None, &app_state).is_ok());
    }

    #[test]
    fn session_lists_include_registered_inactive_workspaces() {
        let (_root, app_state, store, first_id, second_id) = setup();
        let live = store
            .create_session("Live", "openai", "gpt-4", Some(&first_id))
            .unwrap();
        store.persist_turn(&live.id, "[]", None).unwrap();
        let archived = store
            .create_session("Archived", "openai", "gpt-4", Some(&second_id))
            .unwrap();
        store.persist_turn(&archived.id, "[]", None).unwrap();
        store.archive_session(&archived.id).unwrap();

        let mut live_ids = Vec::new();
        let mut archived_ids = Vec::new();
        for workspace in app_state.store.as_ref().unwrap().list_workspaces().unwrap() {
            validate_registered_workspace_id(Some(&workspace.id), &app_state).unwrap();
            live_ids.extend(
                store
                    .list_sessions_for_workspace(Some(&workspace.id))
                    .unwrap()
                    .into_iter()
                    .map(|session| session.id),
            );
            archived_ids.extend(
                store
                    .list_archived_sessions_for_workspace(Some(&workspace.id))
                    .unwrap()
                    .into_iter()
                    .map(|session| session.id),
            );
        }
        assert_eq!(live_ids, vec![live.id]);
        assert_eq!(archived_ids, vec![archived.id.clone()]);
        assert_eq!(
            active_workspace_id(&app_state).as_deref(),
            Some(first_id.as_str())
        );
        assert!(validate_archived_session_access(&store, &archived.id, &app_state).is_err());
    }

    #[test]
    fn listing_runs_archive_maintenance_only_for_active_workspace() {
        let (_root, app_state, store, first_id, second_id) = setup();
        store.set_archive_policy(None, 90, 1).unwrap();
        let mut idle_ids = Vec::new();
        for workspace_id in [&first_id, &second_id] {
            let session = store
                .create_session("Idle", "openai", "gpt-4", Some(workspace_id))
                .unwrap();
            store.persist_turn(&session.id, "[]", None).unwrap();
            store.set_updated_at_for_test(&session.id, "-2 days");
            idle_ids.push(session.id);
        }

        let inactive =
            run_list_archive_maintenance(&store, Some(&second_id), &app_state, &HashSet::new());
        assert!(inactive.is_none());
        let inactive_live = store.list_sessions_for_workspace(Some(&second_id)).unwrap();
        assert_eq!(inactive_live.len(), 1);
        assert_eq!(inactive_live[0].id, idle_ids[1]);

        let active =
            run_list_archive_maintenance(&store, Some(&first_id), &app_state, &HashSet::new())
                .unwrap();
        assert_eq!(active.archived_count, 1);
        assert!(store
            .list_sessions_for_workspace(Some(&first_id))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn app_wide_auto_archive_archives_stale_sessions_across_registered_workspaces_and_unscoped() {
        let (_root, app_state, store, first_id, second_id) = setup();

        let first_stale = store
            .create_session("First stale", "openai", "gpt-4", Some(&first_id))
            .unwrap();
        let second_stale = store
            .create_session("Second stale", "openai", "gpt-4", Some(&second_id))
            .unwrap();
        let second_recent = store
            .create_session("Second recent", "openai", "gpt-4", Some(&second_id))
            .unwrap();
        let second_in_flight = store
            .create_session("Second streaming", "openai", "gpt-4", Some(&second_id))
            .unwrap();
        let unscoped_stale = store
            .create_session("Unscoped stale", "openai", "gpt-4", None)
            .unwrap();

        for id in [
            &first_stale.id,
            &second_stale.id,
            &second_recent.id,
            &second_in_flight.id,
            &unscoped_stale.id,
        ] {
            store.persist_turn(id, "[]", None).unwrap();
        }
        store.set_updated_at_for_test(&first_stale.id, "-8 days");
        store.set_updated_at_for_test(&second_stale.id, "-8 days");
        store.set_updated_at_for_test(&second_recent.id, "-6 days");
        store.set_updated_at_for_test(&second_in_flight.id, "-8 days");
        store.set_updated_at_for_test(&unscoped_stale.id, "-8 days");

        let in_flight = HashSet::from([second_in_flight.id.clone()]);
        let archived_count = run_app_wide_auto_archive(&store, &app_state, &in_flight);

        assert_eq!(archived_count, 3);
        assert!(store
            .get_archived_session(&first_stale.id)
            .unwrap()
            .is_some());
        assert!(store
            .get_archived_session(&second_stale.id)
            .unwrap()
            .is_some());
        assert!(store
            .get_archived_session(&unscoped_stale.id)
            .unwrap()
            .is_some());
        assert!(store.get_session(&second_recent.id).unwrap().is_some());
        assert!(store.get_session(&second_in_flight.id).unwrap().is_some());
    }

    #[test]
    fn session_lists_reject_unknown_workspaces_and_unavailable_config() {
        let (_root, app_state, _store, first_id, _) = setup();
        assert!(validate_registered_workspace_id(Some("unknown"), &app_state).is_err());
        assert!(validate_registered_workspace_id(None, &app_state).is_ok());

        let unavailable = AppConfigState {
            store: None,
            init_warning: Some("App config store is unavailable".to_string()),
        };
        assert!(validate_registered_workspace_id(Some(&first_id), &unavailable).is_err());
    }

    #[test]
    fn validate_session_access_rejects_other_workspace_session() {
        let (_root, app_state, session_store, first_id, second_id) = setup();

        let first_session = session_store
            .create_session("first", "openai", "gpt-4", Some(&first_id))
            .unwrap();
        let second_session = session_store
            .create_session("second", "openai", "gpt-4", Some(&second_id))
            .unwrap();

        assert!(validate_session_access(&session_store, &first_session.id, &app_state).is_ok());
        assert!(validate_session_access(&session_store, &second_session.id, &app_state).is_err());
    }

    #[test]
    fn unscoped_session_rejected_while_workspace_active() {
        let (_root, app_state, session_store, _first_id, _second_id) = setup();

        let unscoped = session_store
            .create_session("Unscoped", "openai", "gpt-4", None)
            .unwrap();

        assert!(validate_session_access(&session_store, &unscoped.id, &app_state).is_err());
    }

    #[test]
    fn unscoped_session_accepted_when_no_workspace_active() {
        let app_state = AppConfigState {
            store: Some(AppConfigStore::in_memory_for_test().unwrap()),
            init_warning: None,
        };
        let session_store = SessionStore::in_memory_for_test().unwrap();

        let unscoped = session_store
            .create_session("Unscoped", "openai", "gpt-4", None)
            .unwrap();

        assert!(validate_session_access(&session_store, &unscoped.id, &app_state).is_ok());
    }

    #[test]
    fn validate_workspace_id_access_requires_active_workspace() {
        let app_state = AppConfigState {
            store: Some(AppConfigStore::in_memory_for_test().unwrap()),
            init_warning: None,
        };

        assert!(validate_workspace_id_access("any", &app_state).is_err());
    }

    #[test]
    fn validate_session_access_accepts_active_workspace_session() {
        let (_root, app_state, session_store, first_id, _second_id) = setup();

        let first_session = session_store
            .create_session("first", "openai", "gpt-4", Some(&first_id))
            .unwrap();

        assert!(validate_session_access(&session_store, &first_session.id, &app_state).is_ok());
    }

    #[test]
    fn archive_batch_itemizes_failures_and_continues() {
        let (_root, app_state, store, first_id, second_id) = setup();
        let valid = archivable_session(&store, "Valid", &first_id);
        let draft = store
            .create_session("Draft", "openai", "gpt-4", Some(&first_id))
            .unwrap();
        let mismatched = archivable_session(&store, "Wrong workspace", &second_id);
        let last = archivable_session(&store, "Last", &first_id);
        let streaming_handles = StreamingRunHandles::new();

        let result = archive_sessions_in(
            &store,
            &app_state,
            &streaming_handles,
            &[
                valid.id.clone(),
                draft.id.clone(),
                mismatched.id.clone(),
                last.id.clone(),
            ],
        );

        assert_eq!(
            result
                .archived
                .iter()
                .map(|session| session.id.as_str())
                .collect::<Vec<_>>(),
            vec![valid.id.as_str(), last.id.as_str()]
        );
        assert_eq!(result.failed.len(), 2);
        assert_eq!(
            failure_reason(&result.failed, &draft.id),
            "session is a draft"
        );
        assert_eq!(
            failure_reason(&result.failed, &mismatched.id),
            "workspace mismatch"
        );
        assert!(store.get_session(&draft.id).unwrap().is_some());
        assert!(store.get_session(&mismatched.id).unwrap().is_some());
    }

    #[test]
    fn archive_batch_itemizes_cancelled_in_flight_sessions_without_overtaking_persistence() {
        let (_root, app_state, store, first_id, _second_id) = setup();
        let running = archivable_session(&store, "Running", &first_id);
        let idle = archivable_session(&store, "Idle", &first_id);
        let streaming_handles = StreamingRunHandles::new();
        let (abort_handle, _registration) = futures::future::AbortHandle::new_pair();
        let guard = streaming_handles.register(Some(&running.id), "run-running", abort_handle);
        streaming_handles.cancel(&running.id);

        let result = archive_sessions_in(
            &store,
            &app_state,
            &streaming_handles,
            &[running.id.clone(), idle.id.clone()],
        );

        assert_eq!(result.archived.len(), 1);
        assert_eq!(result.archived[0].id, idle.id);
        assert_eq!(result.failed.len(), 1);
        assert_eq!(
            failure_reason(&result.failed, &running.id),
            "session is running"
        );
        assert!(store.get_session(&running.id).unwrap().is_some());

        drop(guard);
        let next_pass = archive_sessions_in(
            &store,
            &app_state,
            &streaming_handles,
            std::slice::from_ref(&running.id),
        );
        assert_eq!(next_pass.archived.len(), 1);
        assert!(next_pass.failed.is_empty());
        assert!(store.get_archived_session(&running.id).unwrap().is_some());
    }

    #[test]
    fn restore_batch_itemizes_failures_and_continues() {
        let (_root, app_state, store, first_id, second_id) = setup();
        let first = archivable_session(&store, "First", &first_id);
        let mismatched = archivable_session(&store, "Wrong workspace", &second_id);
        let last = archivable_session(&store, "Last", &first_id);
        for id in [&first.id, &mismatched.id, &last.id] {
            store.archive_session(id).unwrap();
        }

        let result = restore_archived_sessions_in(
            &store,
            &app_state,
            &[
                first.id.clone(),
                "missing".to_string(),
                mismatched.id.clone(),
                last.id.clone(),
            ],
        );

        assert_eq!(
            result
                .restored
                .iter()
                .map(|session| session.id.as_str())
                .collect::<Vec<_>>(),
            vec![first.id.as_str(), last.id.as_str()]
        );
        assert_eq!(result.failed.len(), 2);
        assert_eq!(
            failure_reason(&result.failed, "missing"),
            "archived session not found"
        );
        assert_eq!(
            failure_reason(&result.failed, &mismatched.id),
            "workspace mismatch"
        );
        assert!(store.get_session(&first.id).unwrap().is_some());
        assert!(store.get_session(&last.id).unwrap().is_some());
        assert!(store
            .get_archived_session(&mismatched.id)
            .unwrap()
            .is_some());
    }

    #[test]
    fn delete_batch_itemizes_failures_and_continues() {
        let (_root, app_state, store, first_id, second_id) = setup();
        let first = archivable_session(&store, "First", &first_id);
        let mismatched = archivable_session(&store, "Wrong workspace", &second_id);
        let last = archivable_session(&store, "Last", &first_id);
        for id in [&first.id, &mismatched.id, &last.id] {
            store.archive_session(id).unwrap();
        }

        let result = delete_archived_sessions_in(
            &store,
            &app_state,
            &[
                first.id.clone(),
                "missing".to_string(),
                mismatched.id.clone(),
                last.id.clone(),
            ],
        );

        assert_eq!(result.deleted_count, 2);
        assert_eq!(result.failed.len(), 2);
        assert_eq!(
            failure_reason(&result.failed, "missing"),
            "archived session not found"
        );
        assert_eq!(
            failure_reason(&result.failed, &mismatched.id),
            "workspace mismatch"
        );
        assert!(store.get_archived_session(&first.id).unwrap().is_none());
        assert!(store.get_archived_session(&last.id).unwrap().is_none());
        assert!(store
            .get_archived_session(&mismatched.id)
            .unwrap()
            .is_some());
    }

    #[test]
    fn batch_results_serialize_itemized_failures() {
        let archive_result = ArchiveSessionsBatchResult {
            archived: Vec::new(),
            failed: vec![SessionBatchFailure {
                id: "session-1".to_string(),
                reason: "session is running".to_string(),
            }],
        };
        let wire = serde_json::to_value(&archive_result).unwrap();
        assert!(wire.get("archived").is_some());
        assert_eq!(wire["failed"][0]["id"], "session-1");
        assert_eq!(wire["failed"][0]["reason"], "session is running");

        let delete_result = DeleteArchivedSessionsBatchResult {
            deleted_count: 2,
            failed: Vec::new(),
        };
        assert_eq!(
            serde_json::to_value(&delete_result).unwrap()["deleted_count"],
            2
        );
    }

    #[test]
    fn authorized_session_detail_rejects_other_workspace_before_returning_data() {
        let (_root, app_state, session_store, _first_id, second_id) = setup();
        let second_session = session_store
            .create_session("second", "openai", "gpt-4", Some(&second_id))
            .unwrap();

        let error =
            authorized_session_detail(&session_store, &second_session.id, &app_state).unwrap_err();

        assert!(error.contains("active workspace"));
    }

    #[test]
    fn import_archived_sessions_rejects_inactive_workspace_and_unscoped_when_workspace_active() {
        let (_root, app_state, session_store, first_id, second_id) = setup();
        let s = session_store
            .create_session("Archived", "openai", "gpt-4", Some(&first_id))
            .unwrap();
        session_store.persist_turn(&s.id, "[]", None).unwrap();
        session_store.archive_session(&s.id).unwrap();
        let export = session_store
            .export_archived_sessions(std::slice::from_ref(&s.id))
            .unwrap();
        session_store.delete_archived_session(&s.id).unwrap();

        assert!(import_archived_sessions_checked(
            &session_store,
            &app_state,
            &export,
            Some(&second_id)
        )
        .is_err());
        assert!(
            import_archived_sessions_checked(&session_store, &app_state, &export, None).is_err()
        );
    }

    #[test]
    fn import_archived_sessions_allows_active_workspace_and_unscoped_when_no_workspace_active() {
        let (_root, app_state, session_store, first_id, second_id) = setup();
        let s = session_store
            .create_session("Archived", "openai", "gpt-4", Some(&second_id))
            .unwrap();
        session_store.persist_turn(&s.id, "[]", None).unwrap();
        session_store.archive_session(&s.id).unwrap();
        let export = session_store
            .export_archived_sessions(std::slice::from_ref(&s.id))
            .unwrap();
        session_store.delete_archived_session(&s.id).unwrap();

        let imported_active =
            import_archived_sessions_checked(&session_store, &app_state, &export, Some(&first_id))
                .unwrap();
        assert_eq!(imported_active.len(), 1);
        assert_eq!(
            imported_active[0].workspace_id.as_deref(),
            Some(first_id.as_str())
        );

        let unscoped_app_state = AppConfigState {
            store: Some(AppConfigStore::in_memory_for_test().unwrap()),
            init_warning: None,
        };
        let unscoped_store = SessionStore::in_memory_for_test().unwrap();
        let imported_unscoped =
            import_archived_sessions_checked(&unscoped_store, &unscoped_app_state, &export, None)
                .unwrap();
        assert_eq!(imported_unscoped.len(), 1);
        assert_eq!(imported_unscoped[0].workspace_id, None);
    }
}

#[cfg(test)]
mod custom_provider_command_tests {
    // Tests hold the config-home lock across awaits on purpose: it serializes
    // tests that mutate the process-global config-home env var.
    #![allow(clippy::await_holding_lock)]
    use super::*;

    struct CustomProviderFixture {
        _home: keychain::IsolatedConfigHome,
        _registry: providers::RegisteredCustomProviders,
        dir: tempfile::TempDir,
        store: AppConfigStore,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl CustomProviderFixture {
        fn new() -> Self {
            let lock = keychain::lock_config_home();
            let dir = tempfile::tempdir().unwrap();
            let home = keychain::isolate_config_home(dir.path());
            let registry = providers::RegisteredCustomProviders::new(Vec::new());
            let store = AppConfigStore::in_memory_for_test().unwrap();
            Self {
                _home: home,
                _registry: registry,
                dir,
                store,
                _lock: lock,
            }
        }

        fn corrupt_credentials(&self) {
            let path = self.dir.path().join("gospel").join("credentials.json");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "{ invalid json ").unwrap();
        }

        fn save(
            &self,
            id: Option<String>,
            models: Vec<String>,
            api_key: Option<String>,
            remove_key: bool,
        ) -> Result<CustomProviderSaveResult, String> {
            save_custom_provider_in(
                &self.store,
                id,
                "Local".to_string(),
                "https://example.test/v1".to_string(),
                models,
                api_key,
                remove_key,
            )
        }
    }

    #[test]
    fn save_rejects_replacing_and_removing_the_key_at_once() {
        let fixture = CustomProviderFixture::new();
        let error = fixture
            .save(None, Vec::new(), Some("sk-new".into()), true)
            .unwrap_err();
        assert!(error.contains("Cannot replace and remove"));
    }

    #[test]
    fn save_reports_key_presence_and_remove_key_clears_it() {
        let fixture = CustomProviderFixture::new();

        let keyless = fixture.save(None, Vec::new(), None, false).unwrap();
        assert!(!keyless.provider.has_api_key);
        assert!(keyless.warning.is_none());

        let keyed = fixture
            .save(None, Vec::new(), Some("sk-local".into()), false)
            .unwrap();
        assert!(keyed.provider.has_api_key);

        let renamed = fixture
            .save(
                Some(keyed.provider.provider.id.clone()),
                Vec::new(),
                None,
                true,
            )
            .unwrap();
        assert!(!renamed.provider.has_api_key);
        assert!(!provider_credentials::has_api_key(
            &keyed.provider.provider.id
        ));
    }

    #[test]
    fn save_editing_requires_a_registered_custom_provider() {
        let fixture = CustomProviderFixture::new();
        let error = fixture
            .save(
                Some(providers::new_custom_provider_id()),
                Vec::new(),
                None,
                false,
            )
            .unwrap_err();
        assert!(error.contains("Custom provider not found"));
    }

    #[test]
    fn delete_removes_provider_even_when_key_removal_fails() {
        let fixture = CustomProviderFixture::new();
        let saved = fixture
            .save(None, Vec::new(), Some("sk-local".into()), false)
            .unwrap();
        let id = saved.provider.provider.id;

        // A credentials file that cannot be read must not keep the provider row alive.
        fixture.corrupt_credentials();
        let warning = delete_custom_provider_in(&fixture.store, &id).unwrap();

        assert!(warning.is_some());
        assert!(fixture.store.list_custom_providers().unwrap().is_empty());
        assert!(!providers::is_custom_provider(&id));
    }

    #[test]
    fn delete_unknown_provider_is_an_error() {
        let fixture = CustomProviderFixture::new();
        let error = delete_custom_provider_in(&fixture.store, &providers::new_custom_provider_id())
            .unwrap_err();
        assert!(error.contains("Custom provider not found"));
    }

    #[tokio::test]
    async fn availability_marks_custom_providers() {
        let fixture = CustomProviderFixture::new();
        let saved = fixture
            .save(None, vec!["llama-3".into()], None, false)
            .unwrap();
        let id = saved.provider.provider.id;

        let snapshot = build_model_availability(
            [(id.clone(), true)].into_iter().collect(),
            Vec::new(),
            false,
        )
        .await;
        let custom = snapshot
            .providers
            .iter()
            .find(|provider| provider.provider == id)
            .expect("the saved Custom Provider is listed");
        let builtin = snapshot
            .providers
            .iter()
            .find(|provider| provider.provider == "openai")
            .expect("built-in providers are still listed");

        assert!(custom.is_custom);
        assert!(custom.credentialed);
        assert!(!builtin.is_custom);
        assert!(snapshot
            .available_models
            .iter()
            .any(|model| model.provider == id && model.model == "llama-3"));
    }
}

#[cfg(test)]
mod session_message_action_tests {
    use super::*;
    use crate::app_config::AppConfigStore;
    use rig::completion::message::Message;

    #[test]
    fn retry_through_the_command_truncates_the_persisted_history() {
        let session_store = SessionStore::in_memory_for_test().unwrap();
        let app_config = AppConfigState {
            store: Some(AppConfigStore::in_memory_for_test().unwrap()),
            init_warning: None,
        };
        let streaming_handles = StreamingRunHandles::new();

        let session = session_store
            .create_session("Chat", "openai", "gpt-4", None)
            .unwrap();
        let full_history = vec![
            Message::user("first"),
            Message::assistant("answer 1"),
            Message::user("second"),
            Message::assistant("answer 2"),
        ];
        let transcript = serde_json::json!([
            {"role": "user", "content": "first"},
            {"role": "assistant", "content": "answer 1", "blocks": []},
            {"role": "user", "content": "second"},
            {"role": "assistant", "content": "answer 2", "blocks": []},
        ])
        .to_string();
        session_store
            .persist_turn(
                &session.id,
                &transcript,
                Some(&serde_json::to_string(&full_history).unwrap()),
            )
            .unwrap();

        let detail = run_session_message_action_in(
            &session_store,
            &app_config,
            &streaming_handles,
            session_actions::MessageActionRequest {
                session_id: session.id.clone(),
                prompt_transcript_index: 2,
                fork: false,
                response_text: "answer 2".to_string(),
                expected_user_turns: 2,
                retry_prompt: "second".to_string(),
            },
        )
        .unwrap();
        let (detail, _) = detail;

        assert_eq!(detail.id, session.id);
        assert_eq!(
            conversation::parse_model_history(detail.model_history.as_deref().unwrap()).unwrap(),
            full_history[..2],
            "the retried turn and everything after it leave Model History"
        );
    }

    #[test]
    fn twenty_one_pair_paginated_retry_of_the_latest_turn_is_not_stale() {
        let session_store = SessionStore::in_memory_for_test().unwrap();
        let app_config = AppConfigState {
            store: Some(AppConfigStore::in_memory_for_test().unwrap()),
            init_warning: None,
        };
        let streaming_handles = StreamingRunHandles::new();
        let session = session_store
            .create_session("Chat", "openai", "gpt-4", None)
            .unwrap();
        let mut transcript = Vec::new();
        let mut history = Vec::new();
        for turn in 0..21 {
            transcript
                .push(serde_json::json!({"role": "user", "content": format!("prompt {turn}")}));
            transcript.push(serde_json::json!({"role": "assistant", "content": format!("answer {turn}"), "blocks": []}));
            history.push(Message::user(format!("prompt {turn}")));
            history.push(Message::assistant(format!("answer {turn}")));
        }
        session_store
            .persist_turn(
                &session.id,
                &serde_json::to_string(&transcript).unwrap(),
                Some(&serde_json::to_string(&history).unwrap()),
            )
            .unwrap();

        // The first UI page contains only the last 40 entries: 20 of the 21
        // user turns. The request nevertheless carries the prompt's absolute
        // transcript position and the full conversation's user-turn count.
        let detail = run_session_message_action_in(
            &session_store,
            &app_config,
            &streaming_handles,
            session_actions::MessageActionRequest {
                session_id: session.id.clone(),
                prompt_transcript_index: 40,
                fork: false,
                response_text: "answer 20".to_string(),
                expected_user_turns: 21,
                retry_prompt: "prompt 20".to_string(),
            },
        )
        .unwrap();
        let (detail, _) = detail;

        assert_eq!(
            conversation::parse_model_history(detail.model_history.as_deref().unwrap())
                .unwrap()
                .len(),
            40,
            "retrying the latest of 21 turns leaves the first 20 complete pairs"
        );
    }
}
