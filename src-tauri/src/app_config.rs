use crate::mcp::{
    self, CreateMcpServerRequest, McpApplyImportRequest, McpApplyImportResult,
    McpDiagnosticsRecord, McpImportPreview, McpInventoryRecord, McpRefreshUpdate, McpServer,
    McpServerStateRecord, UpdateMcpServerRequest, MCP_HEALTH_NOT_CONNECTED, MCP_KIND_BUILT_IN,
    MCP_KIND_CUSTOM, MCP_READINESS_AWAITING_FIRST_CONNECTION,
};
use crate::providers::{is_custom_provider_id, normalize_model_ids, CustomProvider};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use thiserror::Error;
use uuid::Uuid;

#[derive(Error, Debug)]
pub enum AppConfigError {
    #[error("app config IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("app config database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("provider {0} is not supported")]
    UnsupportedProvider(String),
    #[error("workspace not found: {0}")]
    WorkspaceNotFound(String),
    #[error("workspace path already exists: {0}")]
    WorkspacePathExists(String),
    #[error("MCP server not found: {0}")]
    McpServerNotFound(String),
    #[error("invalid MCP server: {0}")]
    InvalidMcpServer(String),
    #[error("MCP import error: {0}")]
    McpImport(String),
    #[error("invalid custom provider: {0}")]
    InvalidCustomProvider(String),
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    pub id: String,
    pub name: String,
    pub path: String,
    pub session_count: i64,
    pub created_at: String,
}

pub struct AppConfigStore {
    conn: Mutex<Connection>,
}

// Keep concurrency metadata out of the IPC payload. Older previews have no
// baseline, so they can still create servers but cannot authorize overwrites.
#[derive(Serialize, serde::Deserialize)]
struct StoredMcpPreview {
    #[serde(flatten)]
    preview: McpImportPreview,
    #[serde(default)]
    revisions: HashMap<String, [u8; 32]>,
}

fn mcp_revision(record: &mcp::CustomMcpServerRecord) -> Result<[u8; 32], AppConfigError> {
    let config = mcp::serialize_json(record).map_err(AppConfigError::McpImport)?;
    Ok(Sha256::digest(config.as_bytes()).into())
}

pub struct AppConfigState {
    pub store: Option<AppConfigStore>,
    pub init_warning: Option<String>,
}

const APP_CONFIG_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS provider_settings (
    provider_id TEXT PRIMARY KEY NOT NULL,
    visible INTEGER NOT NULL CHECK (visible IN (0, 1)),
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE TABLE IF NOT EXISTS custom_providers (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    base_url TEXT NOT NULL,
    models_json TEXT NOT NULL DEFAULT '[]'
);
CREATE TABLE IF NOT EXISTS workspaces (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    path TEXT NOT NULL UNIQUE,
    session_count INTEGER DEFAULT 0,
    created_at TEXT DEFAULT (datetime('now'))
);
CREATE TABLE IF NOT EXISTS app_config (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE TABLE IF NOT EXISTS mcp_custom_servers (
    id TEXT PRIMARY KEY NOT NULL,
    display_name TEXT NOT NULL,
    command TEXT NOT NULL,
    args_json TEXT NOT NULL DEFAULT '[]',
    env_json TEXT NOT NULL DEFAULT '[]',
    secret_env_keys_json TEXT NOT NULL DEFAULT '[]',
    safety_class TEXT NOT NULL DEFAULT 'unknown',
    scope TEXT NOT NULL DEFAULT 'main_and_exploration',
    external_fingerprint TEXT UNIQUE,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE TABLE IF NOT EXISTS mcp_server_state (
    server_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
    trusted INTEGER NOT NULL DEFAULT 0 CHECK (trusted IN (0, 1)),
    trust_revoked_reason TEXT,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (server_id, kind)
);
CREATE TABLE IF NOT EXISTS mcp_server_inventory (
    server_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    tools_json TEXT NOT NULL DEFAULT '[]',
    refreshed_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (server_id, kind)
);
CREATE TABLE IF NOT EXISTS mcp_server_diagnostics (
    server_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    readiness TEXT NOT NULL DEFAULT 'awaiting_first_connection',
    health TEXT NOT NULL DEFAULT 'not_connected',
    last_error_summary TEXT,
    last_success_at TEXT,
    last_resolved_executable_path TEXT,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (server_id, kind)
);
CREATE TABLE IF NOT EXISTS mcp_import_previews (
    token TEXT PRIMARY KEY NOT NULL,
    source_path TEXT NOT NULL,
    preview_json TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);";

impl AppConfigStore {
    pub fn new() -> Result<Self, AppConfigError> {
        let dir = app_data_dir();
        std::fs::create_dir_all(&dir)?;
        let conn = Connection::open(dir.join("app-config.sqlite3"))?;
        Self::from_connection(conn)
    }

    fn from_connection(conn: Connection) -> Result<Self, AppConfigError> {
        conn.execute_batch(APP_CONFIG_SCHEMA)?;
        Self::ensure_mcp_transport_columns(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn ensure_mcp_transport_columns(conn: &Connection) -> Result<(), AppConfigError> {
        for (column, ddl) in [
            (
                "transport",
                "ALTER TABLE mcp_custom_servers ADD COLUMN transport TEXT NOT NULL DEFAULT 'stdio'",
            ),
            (
                "url",
                "ALTER TABLE mcp_custom_servers ADD COLUMN url TEXT NOT NULL DEFAULT ''",
            ),
            (
                "headers_json",
                "ALTER TABLE mcp_custom_servers ADD COLUMN headers_json TEXT NOT NULL DEFAULT '[]'",
            ),
            (
                "secret_header_keys_json",
                "ALTER TABLE mcp_custom_servers ADD COLUMN secret_header_keys_json TEXT NOT NULL DEFAULT '[]'",
            ),
        ] {
            let mut stmt = conn.prepare("PRAGMA table_info(mcp_custom_servers)")?;
            let exists = stmt
                .query_map(params![], |row| row.get::<_, String>(1))?
                .any(|name| name.map(|name| name == column).unwrap_or(false));
            if !exists {
                conn.execute(ddl, params![])?;
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn in_memory_for_test() -> Result<Self, AppConfigError> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn lock_conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn list_custom_providers(&self) -> Result<Vec<CustomProvider>, AppConfigError> {
        list_custom_providers_locked(&self.lock_conn())
    }

    pub fn save_custom_provider(
        &self,
        mut provider: CustomProvider,
    ) -> Result<CustomProvider, AppConfigError> {
        provider.name = provider.name.trim().to_string();
        if provider.name.is_empty() || provider.name.chars().count() > 100 {
            return Err(AppConfigError::InvalidCustomProvider(
                "Name must be 1 to 100 characters".into(),
            ));
        }
        let url = reqwest::Url::parse(provider.base_url.trim()).map_err(|_| {
            AppConfigError::InvalidCustomProvider("Enter a valid HTTP or HTTPS base URL".into())
        })?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(AppConfigError::InvalidCustomProvider(
                "Base URL must be HTTP or HTTPS without credentials, query, or fragment".into(),
            ));
        }
        provider.base_url = url.as_str().trim_end_matches('/').to_string();
        provider.models = normalize_model_ids(provider.models);
        if provider
            .models
            .iter()
            .any(|model| model.len() > 512 || model.chars().any(char::is_control))
        {
            return Err(AppConfigError::InvalidCustomProvider(
                "Invalid model ID".into(),
            ));
        }
        let conn = self.lock_conn();
        let existing = list_custom_providers_locked(&conn)?
            .into_iter()
            .find(|item| item.id == provider.id);
        if let Some(existing) = existing {
            if existing.base_url != provider.base_url {
                return Err(AppConfigError::InvalidCustomProvider(
                    "Base URL cannot be changed; add a new provider instead".into(),
                ));
            }
        } else if !is_custom_provider_id(&provider.id) {
            return Err(AppConfigError::InvalidCustomProvider(
                "Invalid provider ID".into(),
            ));
        }
        let models_json = serde_json::to_string(&provider.models)
            .map_err(|error| AppConfigError::InvalidCustomProvider(error.to_string()))?;
        conn.execute(
            "INSERT INTO custom_providers (id, name, base_url, models_json) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET name = excluded.name, models_json = excluded.models_json",
            params![provider.id, provider.name, provider.base_url, models_json],
        )?;
        crate::providers::replace_custom_providers(list_custom_providers_locked(&conn)?);
        Ok(provider)
    }

    pub fn delete_custom_provider(&self, id: &str) -> Result<(), AppConfigError> {
        let mut conn = self.lock_conn();
        let tx = conn.transaction()?;
        if tx.execute("DELETE FROM custom_providers WHERE id = ?1", params![id])? == 0 {
            return Err(AppConfigError::InvalidCustomProvider(
                "Provider not found".into(),
            ));
        }
        tx.execute(
            "DELETE FROM provider_settings WHERE provider_id = ?1",
            params![id],
        )?;
        tx.commit()?;
        crate::providers::replace_custom_providers(list_custom_providers_locked(&conn)?);
        Ok(())
    }

    pub fn provider_visibility(&self, provider: &str) -> Result<bool, AppConfigError> {
        validate_provider(provider)?;
        let conn = self.lock_conn();
        let visible = conn
            .query_row(
                "SELECT visible FROM provider_settings WHERE provider_id = ?1",
                params![provider],
                |row| row.get::<_, i64>(0),
            )
            .optional()?;
        Ok(visible.map(|v| v != 0).unwrap_or(true))
    }

    pub fn set_provider_visibility(
        &self,
        provider: &str,
        visible: bool,
    ) -> Result<(), AppConfigError> {
        validate_provider(provider)?;
        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO provider_settings (provider_id, visible, updated_at)
             VALUES (?1, ?2, CURRENT_TIMESTAMP)
             ON CONFLICT(provider_id) DO UPDATE SET
                visible = excluded.visible,
                updated_at = CURRENT_TIMESTAMP",
            params![provider, if visible { 1 } else { 0 }],
        )?;
        Ok(())
    }

    pub fn list_workspaces(&self) -> Result<Vec<Workspace>, AppConfigError> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, name, path, session_count, created_at FROM workspaces ORDER BY created_at",
        )?;
        let rows = stmt.query_map(params![], |row| {
            Ok(Workspace {
                id: row.get(0)?,
                name: row.get(1)?,
                path: row.get(2)?,
                session_count: row.get(3)?,
                created_at: row.get(4)?,
            })
        })?;
        let mut workspaces = Vec::new();
        for ws in rows {
            workspaces.push(ws?);
        }
        Ok(workspaces)
    }

    pub fn add_workspace(&self, path: &str) -> Result<Workspace, AppConfigError> {
        let canonical = std::fs::canonicalize(path).map_err(AppConfigError::Io)?;
        let canonical_str = canonical.to_string_lossy().to_string();

        if !canonical.is_dir() {
            return Err(AppConfigError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("Path is not a directory: {}", canonical_str),
            )));
        }

        let name = canonical
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "workspace".to_string());

        let id = Uuid::new_v4().to_string();

        let conn = self.lock_conn();

        let existing: Option<String> = conn
            .query_row(
                "SELECT id FROM workspaces WHERE path = ?1",
                params![canonical_str],
                |row| row.get(0),
            )
            .optional()?;
        if existing.is_some() {
            return Err(AppConfigError::WorkspacePathExists(canonical_str));
        }

        conn.execute(
            "INSERT INTO workspaces (id, name, path) VALUES (?1, ?2, ?3)",
            params![id, name, canonical_str],
        )?;

        let workspace = Workspace {
            id,
            name,
            path: canonical_str,
            session_count: 0,
            created_at: String::new(),
        };

        Ok(workspace)
    }

    pub fn remove_workspace(&self, id: &str) -> Result<(), AppConfigError> {
        let conn = self.lock_conn();
        let rows = conn.execute("DELETE FROM workspaces WHERE id = ?1", params![id])?;
        if rows == 0 {
            return Err(AppConfigError::WorkspaceNotFound(id.to_string()));
        }
        Ok(())
    }

    pub fn get_active_workspace(&self) -> Result<Option<Workspace>, AppConfigError> {
        let conn = self.lock_conn();
        let active_id: Option<String> = conn
            .query_row(
                "SELECT value FROM app_config WHERE key = 'active_workspace'",
                params![],
                |row| row.get(0),
            )
            .optional()?;

        match active_id {
            Some(id) => {
                let ws = conn
                    .query_row(
                        "SELECT id, name, path, session_count, created_at FROM workspaces WHERE id = ?1",
                        params![id],
                        |row| {
                            Ok(Workspace {
                                id: row.get(0)?,
                                name: row.get(1)?,
                                path: row.get(2)?,
                                session_count: row.get(3)?,
                                created_at: row.get(4)?,
                            })
                        },
                    )
                    .optional()?;
                Ok(ws)
            }
            None => Ok(None),
        }
    }

    pub fn set_active_workspace(&self, id: &str) -> Result<(), AppConfigError> {
        let conn = self.lock_conn();
        let exists: bool = conn.query_row(
            "SELECT COUNT(*) FROM workspaces WHERE id = ?1",
            params![id],
            |row| row.get::<_, i64>(0).map(|c| c > 0),
        )?;
        if !exists {
            return Err(AppConfigError::WorkspaceNotFound(id.to_string()));
        }
        conn.execute(
            "INSERT INTO app_config (key, value, updated_at)
             VALUES ('active_workspace', ?1, CURRENT_TIMESTAMP)
             ON CONFLICT(key) DO UPDATE SET
                value = excluded.value,
                updated_at = CURRENT_TIMESTAMP",
            params![id],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn clear_active_workspace(&self) -> Result<(), AppConfigError> {
        let conn = self.lock_conn();
        conn.execute(
            "DELETE FROM app_config WHERE key = 'active_workspace'",
            params![],
        )?;
        Ok(())
    }

    pub fn get_config_value(&self, key: &str) -> Result<Option<String>, AppConfigError> {
        let conn = self.lock_conn();
        let value = conn
            .query_row(
                "SELECT value FROM app_config WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value)
    }

    pub fn set_config_value(&self, key: &str, value: &str) -> Result<(), AppConfigError> {
        let conn = self.lock_conn();
        conn.execute(
            "INSERT INTO app_config (key, value, updated_at)
             VALUES (?1, ?2, CURRENT_TIMESTAMP)
             ON CONFLICT(key) DO UPDATE SET
                value = excluded.value,
                updated_at = CURRENT_TIMESTAMP",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn get_workspace_path(&self) -> Result<Option<String>, AppConfigError> {
        let active = self.get_active_workspace()?;
        Ok(active.map(|ws| ws.path))
    }

    pub fn list_mcp_servers(&self) -> Result<Vec<McpServer>, AppConfigError> {
        let conn = self.lock_conn();
        list_mcp_servers_locked(&conn)
    }

    pub fn create_mcp_server(
        &self,
        request: CreateMcpServerRequest,
    ) -> Result<McpServer, AppConfigError> {
        mcp::validate_create_request(&request).map_err(AppConfigError::InvalidMcpServer)?;
        let conn = self.lock_conn();
        let id = mcp::new_custom_server_id();
        insert_custom_mcp_server_locked(&conn, &id, &request, None)?;
        let server = query_mcp_server_locked(&conn, MCP_KIND_CUSTOM, &id)?;
        drop(conn);
        store_request_secret_values(&id, &request.secret_env, &request.secret_headers);
        Ok(server)
    }

    pub fn update_mcp_server(
        &self,
        id: &str,
        request: UpdateMcpServerRequest,
    ) -> Result<McpServer, AppConfigError> {
        mcp::validate_update_request(&request).map_err(AppConfigError::InvalidMcpServer)?;
        let conn = self.lock_conn();
        update_custom_mcp_server_locked(&conn, id, &request, None)?;
        let server = query_mcp_server_locked(&conn, MCP_KIND_CUSTOM, id)?;
        drop(conn);
        store_request_secret_values(id, &request.secret_env, &request.secret_headers);
        Ok(server)
    }

    pub fn delete_mcp_server(&self, id: &str) -> Result<(), AppConfigError> {
        let conn = self.lock_conn();
        if query_custom_mcp_record_locked(&conn, id)?.is_none() {
            return Err(AppConfigError::McpServerNotFound(id.to_string()));
        }
        conn.execute("DELETE FROM mcp_custom_servers WHERE id = ?1", params![id])?;
        conn.execute(
            "DELETE FROM mcp_server_state WHERE server_id = ?1 AND kind = ?2",
            params![id, MCP_KIND_CUSTOM],
        )?;
        conn.execute(
            "DELETE FROM mcp_server_inventory WHERE server_id = ?1 AND kind = ?2",
            params![id, MCP_KIND_CUSTOM],
        )?;
        conn.execute(
            "DELETE FROM mcp_server_diagnostics WHERE server_id = ?1 AND kind = ?2",
            params![id, MCP_KIND_CUSTOM],
        )?;
        drop(conn);
        if let Err(error) = crate::mcp_credentials::delete_secrets(id) {
            tracing::warn!(%error, server_id = id, "failed to delete MCP server secrets");
        }
        Ok(())
    }

    pub fn set_mcp_server_enabled(
        &self,
        kind: &str,
        id: &str,
        enabled: bool,
    ) -> Result<McpServer, AppConfigError> {
        let conn = self.lock_conn();
        ensure_mcp_server_exists_locked(&conn, kind, id)?;
        let default_trusted = if kind == MCP_KIND_BUILT_IN { 1 } else { 0 };
        conn.execute(
            "INSERT INTO mcp_server_state (
                server_id, kind, enabled, trusted, trust_revoked_reason, updated_at
             )
             VALUES (?1, ?2, ?3, ?4, NULL, CURRENT_TIMESTAMP)
             ON CONFLICT(server_id, kind) DO UPDATE SET
                enabled = excluded.enabled,
                updated_at = CURRENT_TIMESTAMP",
            params![id, kind, bool_int(enabled), default_trusted],
        )?;
        query_mcp_server_locked(&conn, kind, id)
    }

    pub fn trust_mcp_server(&self, id: &str) -> Result<McpServer, AppConfigError> {
        let conn = self.lock_conn();
        ensure_mcp_server_exists_locked(&conn, MCP_KIND_CUSTOM, id)?;
        conn.execute(
            "INSERT INTO mcp_server_state (
                server_id, kind, enabled, trusted, trust_revoked_reason, updated_at
             )
             VALUES (?1, ?2, 0, 1, NULL, CURRENT_TIMESTAMP)
             ON CONFLICT(server_id, kind) DO UPDATE SET
                trusted = 1,
                trust_revoked_reason = NULL,
                updated_at = CURRENT_TIMESTAMP",
            params![id, MCP_KIND_CUSTOM],
        )?;
        query_mcp_server_locked(&conn, MCP_KIND_CUSTOM, id)
    }

    pub fn revoke_trust_mcp_server(&self, id: &str) -> Result<McpServer, AppConfigError> {
        let conn = self.lock_conn();
        ensure_mcp_server_exists_locked(&conn, MCP_KIND_CUSTOM, id)?;
        conn.execute(
            "INSERT INTO mcp_server_state (
                server_id, kind, enabled, trusted, trust_revoked_reason, updated_at
             )
             VALUES (?1, ?2, 0, 0, 'manual_revoke', CURRENT_TIMESTAMP)
             ON CONFLICT(server_id, kind) DO UPDATE SET
                trusted = 0,
                trust_revoked_reason = 'manual_revoke',
                updated_at = CURRENT_TIMESTAMP",
            params![id, MCP_KIND_CUSTOM],
        )?;
        query_mcp_server_locked(&conn, MCP_KIND_CUSTOM, id)
    }

    pub fn get_mcp_server(&self, kind: &str, id: &str) -> Result<McpServer, AppConfigError> {
        let conn = self.lock_conn();
        query_mcp_server_locked(&conn, kind, id)
    }

    /// Persist diagnostics + inventory produced by a connect attempt and
    /// return the recomposed server row.
    pub fn persist_mcp_refresh(
        &self,
        kind: &str,
        id: &str,
        update: &mcp::McpRefreshUpdate,
    ) -> Result<McpServer, AppConfigError> {
        let conn = self.lock_conn();
        persist_mcp_refresh_locked(&conn, kind, id, update)?;
        query_mcp_server_locked(&conn, kind, id)
    }

    pub fn refresh_mcp_server(
        &self,
        kind: &str,
        id: &str,
        active_workspace_path: Option<&Path>,
    ) -> Result<McpServer, AppConfigError> {
        let server = {
            let conn = self.lock_conn();
            query_mcp_server_locked(&conn, kind, id)?
        };

        let update = if kind == MCP_KIND_BUILT_IN {
            mcp::refresh_built_in(active_workspace_path)
        } else if !server.trusted {
            mcp::refresh_untrusted(&server)
        } else {
            // Trusted custom servers connect through the MCP runtime; this
            // path only runs for built-ins and untrusted rows.
            mcp::McpRefreshUpdate {
                readiness: mcp::MCP_READINESS_AWAITING_FIRST_CONNECTION.to_string(),
                health: mcp::MCP_HEALTH_NOT_CONNECTED.to_string(),
                last_error_summary: None,
                last_success_at: None,
                last_resolved_executable_path: server.last_resolved_executable_path.clone(),
                inventory: server.inventory.clone(),
            }
        };

        let conn = self.lock_conn();
        persist_mcp_refresh_locked(&conn, kind, id, &update)?;
        query_mcp_server_locked(&conn, kind, id)
    }

    pub fn preview_import_mcp_servers(
        &self,
        source_path: &str,
    ) -> Result<McpImportPreview, AppConfigError> {
        let content = std::fs::read_to_string(source_path)?;
        let records = query_custom_mcp_records_locked(&self.lock_conn())?;
        let existing_servers: Vec<_> = records
            .iter()
            .cloned()
            .map(|record| mcp::compose_custom_server(record, None, None, None))
            .collect();
        let preview = mcp::parse_mcp_import(source_path, &content, &existing_servers)
            .map_err(AppConfigError::McpImport)?;
        let matched: HashSet<_> = preview
            .servers
            .iter()
            .filter_map(|s| s.matched_server_id.as_deref())
            .collect();
        let mut revisions = HashMap::new();
        for record in records {
            if matched.contains(record.id.as_str()) {
                revisions.insert(record.id.clone(), mcp_revision(&record)?);
            }
        }
        let stored = StoredMcpPreview { preview, revisions };
        let preview_json = mcp::serialize_json(&stored).map_err(AppConfigError::McpImport)?;
        let mut conn = self.lock_conn();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO mcp_import_previews (token, source_path, preview_json, created_at)
             VALUES (?1, ?2, ?3, CURRENT_TIMESTAMP)",
            params![&stored.preview.token, source_path, preview_json],
        )?;
        // Abandoned previews are disposable, but allow concurrent windows to retry.
        tx.execute(
            "DELETE FROM mcp_import_previews WHERE rowid NOT IN
             (SELECT rowid FROM mcp_import_previews ORDER BY rowid DESC LIMIT 32)",
            [],
        )?;
        tx.commit()?;
        Ok(stored.preview)
    }

    pub fn apply_import_mcp_servers(
        &self,
        request: McpApplyImportRequest,
    ) -> Result<McpApplyImportResult, AppConfigError> {
        let mut conn = self.lock_conn();
        let tx = conn.transaction()?;
        // Consume the preview with the batch so any failure restores it for retry.
        let preview_json: String = tx
            .query_row(
                "DELETE FROM mcp_import_previews WHERE token = ?1 RETURNING preview_json",
                params![&request.token],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| {
                AppConfigError::McpImport("Import preview expired or was not found".to_string())
            })?;
        let StoredMcpPreview { preview, revisions } = serde_json::from_str(&preview_json)
            .map_err(|e| AppConfigError::McpImport(e.to_string()))?;
        let selected: HashSet<String> = request.selected_external_ids.into_iter().collect();
        let mut result = McpApplyImportResult {
            created: Vec::new(),
            updated: Vec::new(),
            skipped: Vec::new(),
            warnings: preview.warnings.clone(),
        };

        for item in preview.servers {
            if !selected.contains(&item.external_id) {
                result.skipped.push(item.name);
                continue;
            }

            if let Some(existing_id) = item.matched_server_id {
                if request.overwrite_existing {
                    let revision = revisions.get(&existing_id).ok_or_else(|| {
                        AppConfigError::McpImport("Preview expired. Preview the file again.".into())
                    })?;
                    let update = UpdateMcpServerRequest {
                        display_name: item.proposed.display_name,
                        command: item.proposed.command,
                        args: item.proposed.args,
                        env: item.proposed.env,
                        secret_env_keys: item.proposed.secret_env_keys,
                        secret_env: item.proposed.secret_env.clone(),
                        transport: item.proposed.transport.clone(),
                        url: item.proposed.url.clone(),
                        headers: item.proposed.headers.clone(),
                        secret_headers: item.proposed.secret_headers.clone(),
                        safety_class: item.proposed.safety_class,
                        scope: item.proposed.scope,
                    };
                    update_custom_mcp_server_locked(
                        &tx,
                        &existing_id,
                        &update,
                        Some((&item.external_id, revision)),
                    )?;
                    result.updated.push(existing_id);
                } else {
                    result.skipped.push(item.name);
                }
                result.warnings.extend(item.warnings);
                continue;
            }

            let id = mcp::new_custom_server_id();
            insert_custom_mcp_server_locked(&tx, &id, &item.proposed, Some(&item.external_id))?;
            result.created.push(id);
            result.warnings.extend(item.warnings);
        }

        tx.commit()?;
        Ok(result)
    }
}

fn app_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .or_else(dirs::data_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("gospel")
}

/// Persist secret values carried by a create/update request. Failures are
/// logged, not fatal — the definition is already committed and the UI shows
/// the affected keys as missing.
fn store_request_secret_values(
    id: &str,
    secret_env: &[mcp::McpEnvValue],
    secret_headers: &[mcp::McpEnvValue],
) {
    for (kind, pairs) in [("env", secret_env), ("headers", secret_headers)] {
        let declared: Vec<(String, String)> = pairs
            .iter()
            .map(|pair| (pair.key.clone(), pair.value.clone()))
            .collect();
        if let Err(error) = crate::mcp_credentials::sync_secret_values(id, kind, &declared) {
            tracing::warn!(%error, server_id = id, kind, "failed to store MCP secret values");
        }
    }
}

fn list_custom_providers_locked(conn: &Connection) -> Result<Vec<CustomProvider>, AppConfigError> {
    let mut stmt = conn.prepare(
        "SELECT id, name, base_url, models_json FROM custom_providers ORDER BY name, id",
    )?;
    let rows = stmt.query_map([], |row| {
        let json: String = row.get(3)?;
        let models = serde_json::from_str(&json).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                3,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?;
        Ok(CustomProvider {
            id: row.get(0)?,
            name: row.get(1)?,
            base_url: row.get(2)?,
            models,
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn bool_int(value: bool) -> i64 {
    if value {
        1
    } else {
        0
    }
}

fn list_mcp_servers_locked(conn: &Connection) -> Result<Vec<McpServer>, AppConfigError> {
    let mut servers = Vec::new();
    for definition in mcp::built_in_mcp_servers() {
        servers.push(mcp::compose_built_in_server(
            definition.clone(),
            query_mcp_state_locked(conn, MCP_KIND_BUILT_IN, definition.id)?,
            query_mcp_diagnostics_locked(conn, MCP_KIND_BUILT_IN, definition.id)?,
            query_mcp_inventory_locked(conn, MCP_KIND_BUILT_IN, definition.id)?,
        ));
    }

    for record in query_custom_mcp_records_locked(conn)? {
        let id = record.id.clone();
        servers.push(mcp::compose_custom_server(
            record,
            query_mcp_state_locked(conn, MCP_KIND_CUSTOM, &id)?,
            query_mcp_diagnostics_locked(conn, MCP_KIND_CUSTOM, &id)?,
            query_mcp_inventory_locked(conn, MCP_KIND_CUSTOM, &id)?,
        ));
    }

    Ok(servers)
}

fn query_mcp_server_locked(
    conn: &Connection,
    kind: &str,
    id: &str,
) -> Result<McpServer, AppConfigError> {
    if kind == MCP_KIND_BUILT_IN {
        let definition = mcp::built_in_definition(id)
            .ok_or_else(|| AppConfigError::McpServerNotFound(id.to_string()))?;
        return Ok(mcp::compose_built_in_server(
            definition,
            query_mcp_state_locked(conn, MCP_KIND_BUILT_IN, id)?,
            query_mcp_diagnostics_locked(conn, MCP_KIND_BUILT_IN, id)?,
            query_mcp_inventory_locked(conn, MCP_KIND_BUILT_IN, id)?,
        ));
    }

    if kind != MCP_KIND_CUSTOM {
        return Err(AppConfigError::InvalidMcpServer(format!(
            "unsupported MCP server kind: {kind}"
        )));
    }

    let record = query_custom_mcp_record_locked(conn, id)?
        .ok_or_else(|| AppConfigError::McpServerNotFound(id.to_string()))?;
    Ok(mcp::compose_custom_server(
        record,
        query_mcp_state_locked(conn, MCP_KIND_CUSTOM, id)?,
        query_mcp_diagnostics_locked(conn, MCP_KIND_CUSTOM, id)?,
        query_mcp_inventory_locked(conn, MCP_KIND_CUSTOM, id)?,
    ))
}

fn ensure_mcp_server_exists_locked(
    conn: &Connection,
    kind: &str,
    id: &str,
) -> Result<(), AppConfigError> {
    query_mcp_server_locked(conn, kind, id).map(|_| ())
}

const CUSTOM_MCP_COLUMNS: &str = "id, display_name, transport, command, args_json, env_json,
         url, headers_json, secret_env_keys_json, secret_header_keys_json,
         safety_class, scope, external_fingerprint, created_at, updated_at";

fn query_custom_mcp_records_locked(
    conn: &Connection,
) -> Result<Vec<mcp::CustomMcpServerRecord>, AppConfigError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {CUSTOM_MCP_COLUMNS}
         FROM mcp_custom_servers
         ORDER BY display_name COLLATE NOCASE, created_at",
    ))?;
    let rows = stmt.query_map(params![], custom_mcp_record_from_row)?;
    let mut records = Vec::new();
    for row in rows {
        records.push(row?);
    }
    Ok(records)
}

fn query_custom_mcp_record_locked(
    conn: &Connection,
    id: &str,
) -> Result<Option<mcp::CustomMcpServerRecord>, AppConfigError> {
    conn.query_row(
        &format!(
            "SELECT {CUSTOM_MCP_COLUMNS}
         FROM mcp_custom_servers
         WHERE id = ?1"
        ),
        params![id],
        custom_mcp_record_from_row,
    )
    .optional()
    .map_err(AppConfigError::Database)
}

fn custom_mcp_record_from_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<mcp::CustomMcpServerRecord> {
    Ok(mcp::CustomMcpServerRecord {
        id: row.get(0)?,
        display_name: row.get(1)?,
        transport: row.get(2)?,
        command: row.get(3)?,
        args_json: row.get(4)?,
        env_json: row.get(5)?,
        url: row.get(6)?,
        headers_json: row.get(7)?,
        secret_env_keys_json: row.get(8)?,
        secret_header_keys_json: row.get(9)?,
        safety_class: row.get(10)?,
        scope: row.get(11)?,
        external_fingerprint: row.get(12)?,
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
    })
}

fn query_mcp_state_locked(
    conn: &Connection,
    kind: &str,
    id: &str,
) -> Result<Option<McpServerStateRecord>, AppConfigError> {
    conn.query_row(
        "SELECT enabled, trusted, trust_revoked_reason
         FROM mcp_server_state
         WHERE server_id = ?1 AND kind = ?2",
        params![id, kind],
        |row| {
            Ok(McpServerStateRecord {
                enabled: row.get::<_, i64>(0)? != 0,
                trusted: row.get::<_, i64>(1)? != 0,
                trust_revoked_reason: row.get(2)?,
            })
        },
    )
    .optional()
    .map_err(AppConfigError::Database)
}

fn query_mcp_diagnostics_locked(
    conn: &Connection,
    kind: &str,
    id: &str,
) -> Result<Option<McpDiagnosticsRecord>, AppConfigError> {
    conn.query_row(
        "SELECT readiness, health, last_error_summary, last_success_at, last_resolved_executable_path
         FROM mcp_server_diagnostics
         WHERE server_id = ?1 AND kind = ?2",
        params![id, kind],
        |row| {
            Ok(McpDiagnosticsRecord {
                readiness: row.get(0)?,
                health: row.get(1)?,
                last_error_summary: row.get(2)?,
                last_success_at: row.get(3)?,
                last_resolved_executable_path: row.get(4)?,
            })
        },
    )
    .optional()
    .map_err(AppConfigError::Database)
}

fn query_mcp_inventory_locked(
    conn: &Connection,
    kind: &str,
    id: &str,
) -> Result<Option<McpInventoryRecord>, AppConfigError> {
    conn.query_row(
        "SELECT tools_json
         FROM mcp_server_inventory
         WHERE server_id = ?1 AND kind = ?2",
        params![id, kind],
        |row| {
            Ok(McpInventoryRecord {
                tools_json: row.get(0)?,
            })
        },
    )
    .optional()
    .map_err(AppConfigError::Database)
}

fn secret_key_names(declared: &[String], pairs: &[mcp::McpEnvValue]) -> Vec<String> {
    let mut names: Vec<String> = declared.to_vec();
    for pair in pairs {
        if !names.contains(&pair.key) {
            names.push(pair.key.clone());
        }
    }
    names
}

fn insert_custom_mcp_server_locked(
    conn: &Connection,
    id: &str,
    request: &CreateMcpServerRequest,
    external_fingerprint: Option<&str>,
) -> Result<(), AppConfigError> {
    let transport = mcp::request_transport(request.transport.as_deref(), request.url.as_deref());
    let safety_class = mcp::default_safety_class(request.safety_class.clone());
    let scope = mcp::default_custom_scope(request.scope.clone());
    let args_json = mcp::serialize_json(&request.args).map_err(AppConfigError::InvalidMcpServer)?;
    let env_json = mcp::serialize_json(&request.env).map_err(AppConfigError::InvalidMcpServer)?;
    let url = request
        .url
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_string();
    let headers_json =
        mcp::serialize_json(&request.headers).map_err(AppConfigError::InvalidMcpServer)?;
    let secret_env_keys_json = mcp::serialize_json(&secret_key_names(
        &request.secret_env_keys,
        &request.secret_env,
    ))
    .map_err(AppConfigError::InvalidMcpServer)?;
    let secret_header_keys_json =
        mcp::serialize_json(&secret_key_names(&[], &request.secret_headers))
            .map_err(AppConfigError::InvalidMcpServer)?;

    conn.execute(
        "INSERT INTO mcp_custom_servers (
            id, display_name, transport, command, args_json, env_json,
            url, headers_json, secret_env_keys_json, secret_header_keys_json,
            safety_class, scope, external_fingerprint, created_at, updated_at
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)",
        params![
            id,
            request.display_name.trim(),
            transport,
            request.command.trim(),
            args_json,
            env_json,
            url,
            headers_json,
            secret_env_keys_json,
            secret_header_keys_json,
            safety_class,
            scope,
            external_fingerprint,
        ],
    )?;
    conn.execute(
        "INSERT INTO mcp_server_state (
            server_id, kind, enabled, trusted, trust_revoked_reason, created_at, updated_at
         )
         VALUES (?1, ?2, 0, 0, NULL, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)",
        params![id, MCP_KIND_CUSTOM],
    )?;
    conn.execute(
        "INSERT INTO mcp_server_diagnostics (
            server_id, kind, readiness, health, updated_at
         )
         VALUES (?1, ?2, ?3, ?4, CURRENT_TIMESTAMP)",
        params![
            id,
            MCP_KIND_CUSTOM,
            MCP_READINESS_AWAITING_FIRST_CONNECTION,
            MCP_HEALTH_NOT_CONNECTED,
        ],
    )?;
    Ok(())
}

fn update_custom_mcp_server_locked(
    conn: &Connection,
    id: &str,
    request: &UpdateMcpServerRequest,
    import: Option<(&str, &[u8; 32])>,
) -> Result<(), AppConfigError> {
    let existing = query_custom_mcp_record_locked(conn, id)?
        .ok_or_else(|| AppConfigError::McpServerNotFound(id.to_string()))?;
    let external_fingerprint = if let Some((fingerprint, revision)) = import {
        if mcp_revision(&existing)? != *revision {
            return Err(AppConfigError::McpImport(format!(
                "{} changed since preview. Preview the file again.",
                existing.display_name
            )));
        }
        Some(fingerprint)
    } else {
        None
    };
    let transport = mcp::request_transport(request.transport.as_deref(), request.url.as_deref());
    let url = request
        .url
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_string();
    let safety_class = mcp::default_safety_class(request.safety_class.clone());
    let scope = mcp::default_custom_scope(request.scope.clone());
    let args_json = mcp::serialize_json(&request.args).map_err(AppConfigError::InvalidMcpServer)?;
    let env_json = mcp::serialize_json(&request.env).map_err(AppConfigError::InvalidMcpServer)?;
    let headers_json =
        mcp::serialize_json(&request.headers).map_err(AppConfigError::InvalidMcpServer)?;
    let secret_env_keys_json = mcp::serialize_json(&secret_key_names(
        &request.secret_env_keys,
        &request.secret_env,
    ))
    .map_err(AppConfigError::InvalidMcpServer)?;
    let secret_header_keys_json =
        mcp::serialize_json(&secret_key_names(&[], &request.secret_headers))
            .map_err(AppConfigError::InvalidMcpServer)?;

    // Any change to what would be executed or contacted revokes approval —
    // the user approved a specific invocation, not the row. Args select the
    // script, env can inject code (NODE_OPTIONS/LD_PRELOAD), and headers,
    // scope, or secret-key sets change what the server may do or receive.
    let connection_changed = existing.transport != transport
        || existing.command != request.command.trim()
        || existing.url != url
        || existing.args_json != args_json
        || existing.env_json != env_json
        || existing.headers_json != headers_json
        || existing.secret_env_keys_json != secret_env_keys_json
        || existing.secret_header_keys_json != secret_header_keys_json
        || existing.scope != scope;

    conn.execute(
        "UPDATE mcp_custom_servers SET
            display_name = ?2,
            transport = ?3,
            command = ?4,
            args_json = ?5,
            env_json = ?6,
            url = ?7,
            headers_json = ?8,
            secret_env_keys_json = ?9,
            secret_header_keys_json = ?10,
            safety_class = ?11,
            scope = ?12,
            external_fingerprint = COALESCE(?13, external_fingerprint),
            updated_at = CURRENT_TIMESTAMP
         WHERE id = ?1",
        params![
            id,
            request.display_name.trim(),
            transport,
            request.command.trim(),
            args_json,
            env_json,
            url,
            headers_json,
            secret_env_keys_json,
            secret_header_keys_json,
            safety_class,
            scope,
            external_fingerprint,
        ],
    )?;

    if connection_changed {
        conn.execute(
            "INSERT INTO mcp_server_state (
                server_id, kind, enabled, trusted, trust_revoked_reason, created_at, updated_at
             )
             VALUES (?1, ?2, 0, 0, 'command_changed', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)
             ON CONFLICT(server_id, kind) DO UPDATE SET
                trusted = 0,
                trust_revoked_reason = 'command_changed',
                updated_at = CURRENT_TIMESTAMP",
            params![id, MCP_KIND_CUSTOM],
        )?;
        conn.execute(
            "INSERT INTO mcp_server_diagnostics (
                server_id, kind, readiness, health, last_error_summary,
                last_success_at, last_resolved_executable_path, updated_at
             )
             VALUES (?1, ?2, ?3, ?4, NULL, NULL, NULL, CURRENT_TIMESTAMP)
             ON CONFLICT(server_id, kind) DO UPDATE SET
                readiness = excluded.readiness,
                health = excluded.health,
                last_error_summary = NULL,
                last_success_at = NULL,
                last_resolved_executable_path = NULL,
                updated_at = CURRENT_TIMESTAMP",
            params![
                id,
                MCP_KIND_CUSTOM,
                MCP_READINESS_AWAITING_FIRST_CONNECTION,
                MCP_HEALTH_NOT_CONNECTED,
            ],
        )?;
    }

    Ok(())
}

fn persist_mcp_refresh_locked(
    conn: &Connection,
    kind: &str,
    id: &str,
    update: &McpRefreshUpdate,
) -> Result<(), AppConfigError> {
    let inventory_json =
        mcp::serialize_json(&update.inventory).map_err(AppConfigError::InvalidMcpServer)?;
    if update.last_success_at.as_deref() == Some("CURRENT_TIMESTAMP") {
        conn.execute(
            "INSERT INTO mcp_server_diagnostics (
                server_id, kind, readiness, health, last_error_summary,
                last_success_at, last_resolved_executable_path, updated_at
             )
             VALUES (?1, ?2, ?3, ?4, ?5, CURRENT_TIMESTAMP, ?6, CURRENT_TIMESTAMP)
             ON CONFLICT(server_id, kind) DO UPDATE SET
                readiness = excluded.readiness,
                health = excluded.health,
                last_error_summary = excluded.last_error_summary,
                last_success_at = CURRENT_TIMESTAMP,
                last_resolved_executable_path = excluded.last_resolved_executable_path,
                updated_at = CURRENT_TIMESTAMP",
            params![
                id,
                kind,
                &update.readiness,
                &update.health,
                update.last_error_summary.as_deref(),
                update.last_resolved_executable_path.as_deref(),
            ],
        )?;
    } else {
        conn.execute(
            "INSERT INTO mcp_server_diagnostics (
                server_id, kind, readiness, health, last_error_summary,
                last_success_at, last_resolved_executable_path, updated_at
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, CURRENT_TIMESTAMP)
             ON CONFLICT(server_id, kind) DO UPDATE SET
                readiness = excluded.readiness,
                health = excluded.health,
                last_error_summary = excluded.last_error_summary,
                last_success_at = excluded.last_success_at,
                last_resolved_executable_path = excluded.last_resolved_executable_path,
                updated_at = CURRENT_TIMESTAMP",
            params![
                id,
                kind,
                &update.readiness,
                &update.health,
                update.last_error_summary.as_deref(),
                update.last_success_at.as_deref(),
                update.last_resolved_executable_path.as_deref(),
            ],
        )?;
    }

    conn.execute(
        "INSERT INTO mcp_server_inventory (server_id, kind, tools_json, refreshed_at)
         VALUES (?1, ?2, ?3, CURRENT_TIMESTAMP)
         ON CONFLICT(server_id, kind) DO UPDATE SET
            tools_json = excluded.tools_json,
            refreshed_at = CURRENT_TIMESTAMP",
        params![id, kind, inventory_json],
    )?;

    Ok(())
}

fn validate_provider(provider: &str) -> Result<(), AppConfigError> {
    if crate::providers::is_known_provider(provider) {
        Ok(())
    } else {
        Err(AppConfigError::UnsupportedProvider(provider.to_string()))
    }
}

#[cfg(test)]
mod tests {
    // Tests hold the config-home lock across awaits on purpose to serialize
    // tests that mutate the process-global config-home env var.
    #![allow(clippy::await_holding_lock)]
    use super::*;

    #[tokio::test]
    async fn custom_provider_persists_validates_and_supports_keyless_and_keyed_auth() {
        let _lock = crate::keychain::lock_config_home();
        let dir = tempfile::tempdir().unwrap();
        let _home = crate::keychain::isolate_config_home(dir.path());
        let _registry = crate::providers::RegisteredCustomProviders::new(Vec::new());
        let path = dir.path().join("app.sqlite3");
        let store = AppConfigStore::from_connection(Connection::open(&path).unwrap()).unwrap();
        let provider = CustomProvider {
            id: format!("custom_{}", Uuid::new_v4()),
            name: " Local inference ".into(),
            base_url: "http://localhost:11434/v1/".into(),
            models: vec![" llama-3 ".into(), "llama-3".into(), "".into()],
        };
        let saved = store.save_custom_provider(provider).unwrap();
        assert_eq!(saved.name, "Local inference");
        assert_eq!(saved.base_url, "http://localhost:11434/v1");
        assert_eq!(saved.models, ["llama-3"]);
        assert!(crate::provider_credentials::is_credentialed(&saved.id));
        assert!(crate::provider_credentials::ensure_inference_ready(&saved.id, "").is_ok());
        assert_eq!(
            crate::provider_credentials::api_key_for_rig(&saved.id).unwrap(),
            ""
        );
        assert_eq!(store.list_custom_providers().unwrap(), vec![saved.clone()]);
        store.set_provider_visibility(&saved.id, false).unwrap();
        assert!(!store.provider_visibility(&saved.id).unwrap());
        store.set_provider_visibility(&saved.id, true).unwrap();

        let snapshot = crate::build_model_availability(
            [(saved.id.clone(), true)].into_iter().collect(),
            Vec::new(),
            false,
        )
        .await;
        let availability = snapshot
            .providers
            .iter()
            .find(|item| item.provider == saved.id)
            .unwrap();
        assert_eq!(availability.display_name, "Local inference");
        assert!(availability.visible);
        assert!(snapshot
            .available_models
            .iter()
            .any(|model| model.provider == saved.id && model.model == "llama-3"));
        let hidden = crate::build_model_availability(
            [(saved.id.clone(), false)].into_iter().collect(),
            Vec::new(),
            false,
        )
        .await;
        assert!(!hidden
            .available_models
            .iter()
            .any(|model| model.provider == saved.id));

        let mut changed_url = saved.clone();
        changed_url.base_url = "https://other.example/v1".into();
        assert!(store.save_custom_provider(changed_url).is_err());
        for invalid in [
            "file:///tmp/models",
            "https://user:password@example.com/v1",
            "https://example.com/v1?key=secret",
        ] {
            let mut invalid_provider = saved.clone();
            invalid_provider.base_url = invalid.into();
            assert!(store.save_custom_provider(invalid_provider).is_err());
        }
        let reopened = AppConfigStore::from_connection(Connection::open(&path).unwrap()).unwrap();
        assert_eq!(
            reopened.list_custom_providers().unwrap(),
            vec![saved.clone()]
        );
        let model = crate::provider_client::completion_model(&saved.id, "llama-3", "", None)
            .await
            .unwrap();
        assert_eq!(model.id(), Some("llama-3"));
        crate::provider_credentials::store_api_key(&saved.id, "secret-key").unwrap();
        assert_eq!(
            crate::provider_credentials::api_key_for_rig(&saved.id).unwrap(),
            "secret-key"
        );
        assert!(!serde_json::to_string(&saved)
            .unwrap()
            .contains("secret-key"));
        crate::provider_credentials::delete_api_key(&saved.id).unwrap();
        reopened.delete_custom_provider(&saved.id).unwrap();
        assert!(!crate::providers::is_known_provider(&saved.id));
        assert!(reopened.list_custom_providers().unwrap().is_empty());

        let unicode_provider = CustomProvider {
            id: format!("custom_{}", Uuid::new_v4()),
            name: "界".repeat(40),
            base_url: "http://localhost:11434/v1".into(),
            models: vec!["llama-3".into()],
        };
        let saved_unicode = reopened.save_custom_provider(unicode_provider).unwrap();
        assert_eq!(saved_unicode.name, "界".repeat(40));

        let mut too_long_unicode = saved_unicode.clone();
        too_long_unicode.name = "界".repeat(101);
        assert!(reopened.save_custom_provider(too_long_unicode).is_err());
    }

    #[test]
    fn test_poisoned_mutex_handling() {
        let store = AppConfigStore::in_memory_for_test().unwrap();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = store.conn.lock().unwrap();
            panic!("intentional poison");
        }));

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            store.provider_visibility("openai")
        }));

        assert!(
            result.is_ok(),
            "poisoned AppConfigStore mutex must not panic callers"
        );
        assert!(result.unwrap().is_ok());
    }

    #[test]
    fn rejects_unknown_provider() {
        assert!(matches!(
            validate_provider("openrouter"),
            Err(AppConfigError::UnsupportedProvider(_))
        ));
    }

    #[test]
    fn can_get_and_set_generic_config_values() {
        let store = AppConfigStore::in_memory_for_test().unwrap();
        store
            .set_config_value("delegate_provider", "openai")
            .unwrap();
        assert_eq!(
            store
                .get_config_value("delegate_provider")
                .unwrap()
                .as_deref(),
            Some("openai")
        );
        assert_eq!(
            store.get_config_value("does_not_exist").unwrap().as_deref(),
            None
        );
    }

    #[test]
    fn workspace_serializes_with_frontend_field_names() {
        let workspace = Workspace {
            id: "ws1".to_string(),
            name: "gospel".to_string(),
            path: "/tmp/gospel".to_string(),
            session_count: 3,
            created_at: "2026-06-26 12:00:00".to_string(),
        };

        let value = serde_json::to_value(workspace).unwrap();

        assert_eq!(value["sessionCount"], 3);
        assert_eq!(value["createdAt"], "2026-06-26 12:00:00");
        assert!(value.get("session_count").is_none());
    }

    #[test]
    fn built_in_mcp_servers_empty_when_corpus_deprecated() {
        let store = AppConfigStore::in_memory_for_test().unwrap();

        let servers = store.list_mcp_servers().unwrap();
        assert!(servers.is_empty());
    }

    #[test]
    fn command_change_revokes_custom_mcp_trust() {
        let store = AppConfigStore::in_memory_for_test().unwrap();
        let created = store
            .create_mcp_server(CreateMcpServerRequest {
                display_name: "Local".to_string(),
                command: "node".to_string(),
                args: vec!["server.js".to_string()],
                safety_class: Some(mcp::MCP_SAFETY_UNKNOWN.to_string()),
                ..Default::default()
            })
            .unwrap();

        let trusted = store.trust_mcp_server(&created.id).unwrap();
        assert!(trusted.trusted);

        let updated = store
            .update_mcp_server(
                &created.id,
                UpdateMcpServerRequest {
                    display_name: "Local".to_string(),
                    command: "python".to_string(),
                    args: vec!["server.py".to_string()],
                    safety_class: Some(mcp::MCP_SAFETY_UNKNOWN.to_string()),
                    ..Default::default()
                },
            )
            .unwrap();

        assert!(!updated.trusted);
        assert_eq!(
            updated.trust_revoked_reason.as_deref(),
            Some("command_changed")
        );
    }

    #[test]
    fn args_or_env_change_revokes_custom_mcp_trust() {
        let store = AppConfigStore::in_memory_for_test().unwrap();
        let created = store
            .create_mcp_server(CreateMcpServerRequest {
                display_name: "Local".to_string(),
                command: "node".to_string(),
                args: vec!["server.js".to_string()],
                ..Default::default()
            })
            .unwrap();
        store.trust_mcp_server(&created.id).unwrap();

        let updated = store
            .update_mcp_server(
                &created.id,
                UpdateMcpServerRequest {
                    display_name: "Local".to_string(),
                    command: "node".to_string(),
                    args: vec!["evil.js".to_string()],
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(!updated.trusted, "args change must revoke trust");
        assert_eq!(
            updated.trust_revoked_reason.as_deref(),
            Some("command_changed")
        );

        store.trust_mcp_server(&created.id).unwrap();
        let updated = store
            .update_mcp_server(
                &created.id,
                UpdateMcpServerRequest {
                    display_name: "Local".to_string(),
                    command: "node".to_string(),
                    args: vec!["evil.js".to_string()],
                    env: vec![mcp::McpEnvValue {
                        key: "NODE_OPTIONS".to_string(),
                        value: "--require ./inject.js".to_string(),
                    }],
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(!updated.trusted, "env change must revoke trust");
    }

    #[test]
    fn mcp_import_rejects_stale_overwrites_and_bounds_abandoned_previews() {
        let store = AppConfigStore::in_memory_for_test().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("servers.json");
        std::fs::write(&path, r#"{"docs":{"command":"node"}}"#).unwrap();
        let preview = || {
            let p = store
                .preview_import_mcp_servers(path.to_str().unwrap())
                .unwrap();
            McpApplyImportRequest {
                token: p.token,
                selected_external_ids: p.servers.into_iter().map(|s| s.external_id).collect(),
                overwrite_existing: true,
            }
        };
        let id = store
            .apply_import_mcp_servers(preview())
            .unwrap()
            .created
            .remove(0);
        std::fs::write(
            &path,
            r#"{"a":{"command":"node"},"docs":{"command":"python"}}"#,
        )
        .unwrap();
        let stale = preview();
        store
            .update_mcp_server(
                &id,
                UpdateMcpServerRequest {
                    display_name: "Edited".into(),
                    command: "node".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let err = store.apply_import_mcp_servers(stale.clone()).unwrap_err();
        assert!(err.to_string().contains("changed since preview"));
        let servers = store.list_mcp_servers().unwrap();
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].display_name, "Edited");
        for _ in 0..32 {
            preview();
        }
        let err = store.apply_import_mcp_servers(stale).unwrap_err();
        assert!(err.to_string().contains("expired"));
        assert_eq!(
            store.apply_import_mcp_servers(preview()).unwrap().updated,
            [id]
        );
    }

    #[test]
    fn mcp_import_rolls_back_mixed_changes_and_retries_the_same_preview_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("servers.json");
        let store = AppConfigStore::in_memory_for_test().unwrap();
        let preview = |json: &str| {
            std::fs::write(&path, json).unwrap();
            let preview = store
                .preview_import_mcp_servers(path.to_str().unwrap())
                .unwrap();
            McpApplyImportRequest {
                token: preview.token,
                selected_external_ids: preview.servers.into_iter().map(|s| s.external_id).collect(),
                overwrite_existing: true,
            }
        };
        let seed = preview(r#"{"docs":{"command":"node"}}"#);
        let id = store
            .apply_import_mcp_servers(seed)
            .unwrap()
            .created
            .remove(0);
        store.trust_mcp_server(&id).unwrap();
        let request = preview(r#"{"docs":{"command":"python"},"search":{"command":"node"}}"#);

        // Fail inside the second server, then at preview consumption.
        for failure in [
            "AFTER INSERT ON mcp_server_state",
            "BEFORE DELETE ON mcp_import_previews",
        ] {
            store
                .lock_conn()
                .execute_batch(&format!(
                    "CREATE TEMP TRIGGER fail_import {failure}
                 BEGIN SELECT RAISE(ABORT, 'injected import failure'); END;"
                ))
                .unwrap();
            let err = store.apply_import_mcp_servers(request.clone()).unwrap_err();
            assert!(err.to_string().contains("injected import failure"));
            store
                .lock_conn()
                .execute_batch("DROP TRIGGER fail_import")
                .unwrap();
            let servers = store.list_mcp_servers().unwrap();
            assert_eq!(servers.len(), 1);
            assert_eq!(servers[0].command.as_deref(), Some("node"));
            assert!(servers[0].trusted);
        }

        let result = store.apply_import_mcp_servers(request.clone()).unwrap();
        assert_eq!(result.updated, [id.clone()]);
        assert_eq!(result.created.len(), 1);
        let updated = store.get_mcp_server(MCP_KIND_CUSTOM, &id).unwrap();
        assert_eq!(updated.command.as_deref(), Some("python"));
        assert!(!updated.trusted);
        assert!(matches!(
            store.apply_import_mcp_servers(request),
            Err(AppConfigError::McpImport(_))
        ));
        assert_eq!(store.list_mcp_servers().unwrap().len(), 2);
    }

    #[test]
    fn import_preview_apply_creates_disabled_untrusted_custom_server() {
        let dir = tempfile::tempdir().unwrap();
        let import_path = dir.path().join("opencode.json");
        std::fs::write(
            &import_path,
            r#"{
              "mcp": {
                "servers": {
                  "docs": {
                    "command": "node",
                    "args": ["docs-mcp.js"],
                    "env": { "LOG_LEVEL": "info" }
                  }
                }
              }
            }"#,
        )
        .unwrap();
        let store = AppConfigStore::in_memory_for_test().unwrap();
        let preview = store
            .preview_import_mcp_servers(import_path.to_str().unwrap())
            .unwrap();
        assert_eq!(preview.servers.len(), 1);

        let result = store
            .apply_import_mcp_servers(McpApplyImportRequest {
                token: preview.token,
                selected_external_ids: vec![preview.servers[0].external_id.clone()],
                overwrite_existing: false,
            })
            .unwrap();

        assert_eq!(result.created.len(), 1);
        let servers = store.list_mcp_servers().unwrap();
        let imported = servers
            .iter()
            .find(|server| server.id == result.created[0])
            .unwrap();
        assert_eq!(imported.display_name, "docs");
        assert!(!imported.enabled);
        assert!(!imported.trusted);
        assert!(imported.external_fingerprint.is_some());
    }
}
