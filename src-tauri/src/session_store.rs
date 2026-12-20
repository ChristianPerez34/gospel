use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;
use thiserror::Error;
use uuid::Uuid;

#[derive(Error, Debug)]
pub enum SessionStoreError {
    #[error("session store IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("session store database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("session not found: {0}")]
    NotFound(String),
    #[error("invalid session status for operation: {0}")]
    InvalidStatus(String),
    #[error("invalid session title: {0}")]
    InvalidTitle(String),
    #[error("{0}")]
    InvalidOperation(String),
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionRecord {
    pub id: String,
    pub title: String,
    pub provider: String,
    pub model: String,
    pub variant: Option<String>,
    pub status: String,
    pub workspace_id: Option<String>,
    pub agent_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionDetail {
    pub id: String,
    pub title: String,
    pub provider: String,
    pub model: String,
    pub variant: Option<String>,
    pub status: String,
    pub workspace_id: Option<String>,
    pub agent_id: Option<String>,
    pub display_transcript: String,
    #[serde(skip_serializing)]
    pub model_history: Option<String>,
    #[serde(skip_serializing)]
    pub acp_session_id: Option<String>,
    pub acp_backend: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl SessionDetail {
    /// Returns the stored ACP session id only when it belongs to `provider`.
    /// Rows predating `acp_backend` fall back to `self.provider`.
    pub fn acp_session_id_for_backend(&self, provider: &str) -> Option<&str> {
        let id = self.acp_session_id.as_deref()?;
        let backend = self
            .acp_backend
            .as_deref()
            .unwrap_or(self.provider.as_str());
        (backend == provider).then_some(id)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ArchivedSessionRecord {
    pub id: String,
    pub title: String,
    pub provider: String,
    pub model: String,
    pub variant: Option<String>,
    pub status: String,
    pub workspace_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub archived_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArchivedSessionDetail {
    pub id: String,
    pub title: String,
    pub provider: String,
    pub model: String,
    pub variant: Option<String>,
    pub status: String,
    pub workspace_id: Option<String>,
    pub display_transcript: String,
    #[serde(skip_serializing)]
    pub model_history: Option<String>,
    #[serde(skip_serializing)]
    pub acp_session_id: Option<String>,
    pub acp_backend: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub archived_at: String,
    pub deleted_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchivePolicy {
    pub workspace_id: Option<String>,
    pub retention_days: i64,
    pub auto_archive_hours: i64,
    pub uses_workspace_override: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArchiveStats {
    pub workspace_id: Option<String>,
    pub live_count: i64,
    pub archived_count: i64,
    pub expired_count: i64,
    pub archived_bytes: i64,
    pub oldest_archived_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArchiveMaintenanceResult {
    pub archived_count: usize,
    pub deleted_count: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SessionBatchFailure {
    pub id: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ArchiveSessionsBatchResult {
    pub archived: Vec<ArchivedSessionRecord>,
    pub failed: Vec<SessionBatchFailure>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RestoreArchivedSessionsBatchResult {
    pub restored: Vec<SessionRecord>,
    pub failed: Vec<SessionBatchFailure>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DeleteArchivedSessionsBatchResult {
    pub deleted_count: usize,
    pub failed: Vec<SessionBatchFailure>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchivedSessionExport {
    pub version: u8,
    pub exported_at: String,
    pub sessions: Vec<ArchivedSessionExportItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchivedSessionExportItem {
    pub id: String,
    pub title: String,
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub variant: Option<String>,
    pub status: String,
    pub workspace_id: Option<String>,
    pub display_transcript: String,
    /// Serialized on purpose: portable archives must carry the provider-native
    /// continuation or an export/import round-trip silently loses it.
    pub model_history: Option<String>,
    #[serde(default)]
    pub acp_session_id: Option<String>,
    pub acp_backend: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub archived_at: String,
    pub notes: Vec<ArchivedSessionExportNote>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchivedSessionExportNote {
    pub id: String,
    pub note_type: String,
    pub content: String,
    pub source_message_id: Option<String>,
    pub resolved: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionNote {
    pub id: String,
    pub session_id: String,
    pub note_type: String,
    pub content: String,
    pub source_message_id: Option<String>,
    pub resolved: bool,
    pub created_at: String,
}

pub struct SessionStore {
    conn: Mutex<Connection>,
    // Background jobs live only in this process. When both locks are needed, take conn first.
    pending_verifications: Mutex<HashMap<String, Uuid>>,
}

pub struct VerificationTicket {
    session_id: String,
    token: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerificationNoteAction {
    Create { note_type: String, content: String },
    Resolve { note_id: String },
}

pub struct SessionStoreState {
    pub store: Option<SessionStore>,
    pub init_warning: Option<String>,
}

/// Archive policy used when neither a workspace nor a global policy is saved.
/// Auto-archives idle sessions after 7 days without activity.
const DEFAULT_RETENTION_DAYS: i64 = 90;
const DEFAULT_AUTO_ARCHIVE_HOURS: i64 = 168;

const SESSION_STORE_SCHEMA: &str = "PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY NOT NULL,
    title TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    variant TEXT,
    status TEXT NOT NULL DEFAULT 'draft',
    workspace_id TEXT,
    display_transcript TEXT NOT NULL DEFAULT '[]',
    model_history TEXT,
    acp_session_id TEXT,
    acp_backend TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_sessions_workspace ON sessions(workspace_id);
CREATE INDEX IF NOT EXISTS idx_sessions_status ON sessions(status);
CREATE INDEX IF NOT EXISTS idx_sessions_updated ON sessions(updated_at DESC);

CREATE TABLE IF NOT EXISTS archived_sessions (
    id TEXT PRIMARY KEY NOT NULL,
    title TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    variant TEXT,
    status TEXT NOT NULL,
    workspace_id TEXT,
    display_transcript TEXT NOT NULL DEFAULT '[]',
    model_history TEXT,
    acp_session_id TEXT,
    acp_backend TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    archived_at TEXT NOT NULL DEFAULT (datetime('now')),
    deleted_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_archived_sessions_workspace ON archived_sessions(workspace_id);
CREATE INDEX IF NOT EXISTS idx_archived_sessions_archived_at ON archived_sessions(archived_at DESC);

CREATE TABLE IF NOT EXISTS session_archive_policies (
    workspace_id TEXT PRIMARY KEY NOT NULL,
    retention_days INTEGER NOT NULL DEFAULT 90,
    auto_archive_hours INTEGER NOT NULL DEFAULT 168,
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS session_notes (
    id TEXT PRIMARY KEY NOT NULL,
    session_id TEXT NOT NULL,
    note_type TEXT NOT NULL,
    content TEXT NOT NULL,
    source_message_id TEXT,
    resolved INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_notes_session ON session_notes(session_id);
CREATE INDEX IF NOT EXISTS idx_notes_unresolved ON session_notes(session_id, resolved);

CREATE TABLE IF NOT EXISTS session_agents (
    session_id TEXT PRIMARY KEY NOT NULL,
    agent_id TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS archived_session_notes (
    id TEXT PRIMARY KEY NOT NULL,
    session_id TEXT NOT NULL,
    note_type TEXT NOT NULL,
    content TEXT NOT NULL,
    source_message_id TEXT,
    resolved INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    FOREIGN KEY (session_id) REFERENCES archived_sessions(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_archived_notes_session ON archived_session_notes(session_id);

CREATE TABLE IF NOT EXISTS archived_session_agents (
    session_id TEXT PRIMARY KEY NOT NULL,
    agent_id TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY (session_id) REFERENCES archived_sessions(id) ON DELETE CASCADE
);";

impl SessionStore {
    pub fn new() -> Result<Self, SessionStoreError> {
        let dir = app_data_dir();
        std::fs::create_dir_all(&dir)?;
        let conn = Connection::open(dir.join("sessions.sqlite3"))?;
        Self::from_connection(conn)
    }

    fn from_connection(conn: Connection) -> Result<Self, SessionStoreError> {
        conn.execute_batch(SESSION_STORE_SCHEMA)?;
        ensure_session_schema_columns(&conn)?;
        // Unscoped sessions (workspace_id IS NULL) are now first-class and must
        // survive reopening the store. Do not delete them on startup.
        Ok(Self {
            conn: Mutex::new(conn),
            pending_verifications: Mutex::default(),
        })
    }

    #[cfg(test)]
    pub(crate) fn in_memory_for_test() -> Result<Self, SessionStoreError> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    #[cfg(test)]
    pub(crate) fn insert_session_with_id_for_test(&self, id: &str) {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, provider, model, status) VALUES (?1, 't', 'p', 'm', 'draft')",
            params![id],
        )
        .unwrap();
    }

    #[cfg(test)]
    pub(crate) fn set_updated_at_for_test(&self, session_id: &str, modifier: &str) {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE sessions SET updated_at = datetime('now', ?2) WHERE id = ?1",
            params![session_id, modifier],
        )
        .unwrap();
    }

    pub fn create_session(
        &self,
        title: &str,
        provider: &str,
        model: &str,
        workspace_id: Option<&str>,
    ) -> Result<SessionRecord, SessionStoreError> {
        self.insert_session(title, provider, model, None, workspace_id, None)
    }

    pub fn create_session_with_selection(
        &self,
        title: &str,
        provider: &str,
        model: &str,
        variant: Option<&str>,
        workspace_id: Option<&str>,
        agent_id: Option<&str>,
    ) -> Result<SessionRecord, SessionStoreError> {
        self.insert_session(title, provider, model, variant, workspace_id, agent_id)
    }

    fn insert_session(
        &self,
        title: &str,
        provider: &str,
        model: &str,
        variant: Option<&str>,
        workspace_id: Option<&str>,
        agent_id: Option<&str>,
    ) -> Result<SessionRecord, SessionStoreError> {
        let id = Uuid::new_v4().to_string();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, provider, model, variant, status, workspace_id)
             VALUES (?1, ?2, ?3, ?4, ?5, 'draft', ?6)",
            params![id, title, provider, model, variant, workspace_id],
        )?;
        if let Some(agent_id) = agent_id {
            conn.execute(
                "INSERT INTO session_agents (session_id, agent_id) VALUES (?1, ?2)",
                params![id, agent_id],
            )?;
        }
        Ok(SessionRecord {
            id,
            title: title.to_string(),
            provider: provider.to_string(),
            model: model.to_string(),
            variant: variant.map(|s| s.to_string()),
            status: "draft".to_string(),
            workspace_id: workspace_id.map(|s| s.to_string()),
            agent_id: agent_id.map(|s| s.to_string()),
            created_at: String::new(),
            updated_at: String::new(),
        })
    }

    #[cfg(test)]
    fn create_unscoped_session_for_test(
        &self,
        title: &str,
        provider: &str,
        model: &str,
    ) -> Result<SessionRecord, SessionStoreError> {
        self.insert_session(title, provider, model, None, None, None)
    }

    pub fn get_session(&self, id: &str) -> Result<Option<SessionDetail>, SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT s.id, s.title, s.provider, s.model, s.variant, s.status, s.workspace_id,
                        s.display_transcript, s.model_history, s.acp_session_id,
                        s.created_at, s.updated_at, sa.agent_id, s.acp_backend
                 FROM sessions s
                 LEFT JOIN session_agents sa ON sa.session_id = s.id
                 WHERE s.id = ?1",
                params![id],
                |row| {
                    Ok(SessionDetail {
                        id: row.get(0)?,
                        title: row.get(1)?,
                        provider: row.get(2)?,
                        model: row.get(3)?,
                        variant: row.get(4)?,
                        status: row.get(5)?,
                        workspace_id: row.get(6)?,
                        display_transcript: row.get(7)?,
                        model_history: row.get(8)?,
                        acp_session_id: row.get(9)?,
                        acp_backend: row.get(13)?,
                        created_at: row.get(10)?,
                        updated_at: row.get(11)?,
                        agent_id: row.get(12)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    fn get_session_record(&self, id: &str) -> Result<Option<SessionRecord>, SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT s.id, s.title, s.provider, s.model, s.variant, s.status, s.workspace_id,
                        s.created_at, s.updated_at, sa.agent_id
                 FROM sessions s
                 LEFT JOIN session_agents sa ON sa.session_id = s.id
                 WHERE s.id = ?1",
                params![id],
                |row| {
                    Ok(SessionRecord {
                        id: row.get(0)?,
                        title: row.get(1)?,
                        provider: row.get(2)?,
                        model: row.get(3)?,
                        variant: row.get(4)?,
                        status: row.get(5)?,
                        workspace_id: row.get(6)?,
                        created_at: row.get(7)?,
                        updated_at: row.get(8)?,
                        agent_id: row.get(9)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_sessions_for_workspace(
        &self,
        workspace_id: Option<&str>,
    ) -> Result<Vec<SessionRecord>, SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT s.id, s.title, s.provider, s.model, s.variant, s.status, s.workspace_id,
                    s.created_at, s.updated_at, sa.agent_id
             FROM sessions s
             LEFT JOIN session_agents sa ON sa.session_id = s.id
             WHERE ((?1 IS NULL AND s.workspace_id IS NULL) OR s.workspace_id = ?1)
                AND s.status != 'draft'
             ORDER BY s.updated_at DESC",
        )?;
        let rows = stmt.query_map(params![workspace_id], |row| {
            Ok(SessionRecord {
                id: row.get(0)?,
                title: row.get(1)?,
                provider: row.get(2)?,
                model: row.get(3)?,
                variant: row.get(4)?,
                status: row.get(5)?,
                workspace_id: row.get(6)?,
                created_at: row.get(7)?,
                updated_at: row.get(8)?,
                agent_id: row.get(9)?,
            })
        })?;
        let mut sessions = Vec::new();
        for s in rows {
            sessions.push(s?);
        }
        Ok(sessions)
    }

    pub fn list_archived_sessions_for_workspace(
        &self,
        workspace_id: Option<&str>,
    ) -> Result<Vec<ArchivedSessionRecord>, SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, title, provider, model, variant, status, workspace_id,
                    created_at, updated_at, archived_at
             FROM archived_sessions
             WHERE deleted_at IS NULL
                AND ((?1 IS NULL AND workspace_id IS NULL) OR workspace_id = ?1)
             ORDER BY archived_at DESC",
        )?;
        let rows = stmt.query_map(params![workspace_id], |row| {
            Ok(ArchivedSessionRecord {
                id: row.get(0)?,
                title: row.get(1)?,
                provider: row.get(2)?,
                model: row.get(3)?,
                variant: row.get(4)?,
                status: row.get(5)?,
                workspace_id: row.get(6)?,
                created_at: row.get(7)?,
                updated_at: row.get(8)?,
                archived_at: row.get(9)?,
            })
        })?;
        let mut sessions = Vec::new();
        for s in rows {
            sessions.push(s?);
        }
        Ok(sessions)
    }

    pub fn get_archive_policy(
        &self,
        workspace_id: Option<&str>,
    ) -> Result<ArchivePolicy, SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        let requested_workspace_id = normalize_workspace_id(workspace_id);
        let scoped = if !requested_workspace_id.is_empty() {
            conn.query_row(
                "SELECT retention_days, auto_archive_hours
                 FROM session_archive_policies
                 WHERE workspace_id = ?1",
                params![requested_workspace_id],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()?
        } else {
            None
        };

        if let Some((retention_days, auto_archive_hours)) = scoped {
            return Ok(ArchivePolicy {
                workspace_id: workspace_id.map(str::to_string),
                retention_days,
                auto_archive_hours,
                uses_workspace_override: true,
            });
        }

        let global = conn
            .query_row(
                "SELECT retention_days, auto_archive_hours
                 FROM session_archive_policies
                 WHERE workspace_id = ''",
                params![],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()?
            .unwrap_or((DEFAULT_RETENTION_DAYS, DEFAULT_AUTO_ARCHIVE_HOURS));

        Ok(ArchivePolicy {
            workspace_id: workspace_id.map(str::to_string),
            retention_days: global.0,
            auto_archive_hours: global.1,
            uses_workspace_override: false,
        })
    }

    pub fn set_archive_policy(
        &self,
        workspace_id: Option<&str>,
        retention_days: i64,
        auto_archive_hours: i64,
    ) -> Result<ArchivePolicy, SessionStoreError> {
        let normalized_workspace_id = normalize_workspace_id(workspace_id);
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO session_archive_policies (
                workspace_id, retention_days, auto_archive_hours, updated_at
             )
             VALUES (?1, ?2, ?3, datetime('now'))
             ON CONFLICT(workspace_id) DO UPDATE SET
                retention_days = excluded.retention_days,
                auto_archive_hours = excluded.auto_archive_hours,
                updated_at = datetime('now')",
            params![normalized_workspace_id, retention_days, auto_archive_hours],
        )?;
        drop(conn);
        self.get_archive_policy(workspace_id)
    }

    pub fn clear_workspace_archive_policy(
        &self,
        workspace_id: &str,
    ) -> Result<ArchivePolicy, SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM session_archive_policies WHERE workspace_id = ?1",
            params![workspace_id],
        )?;
        drop(conn);
        self.get_archive_policy(Some(workspace_id))
    }

    pub fn update_status(&self, id: &str, status: &str) -> Result<(), SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        let rows = conn.execute(
            "UPDATE sessions SET status = ?1, updated_at = datetime('now') WHERE id = ?2",
            params![status, id],
        )?;
        if rows == 0 {
            return Err(SessionStoreError::NotFound(id.to_string()));
        }
        Ok(())
    }

    pub fn update_session_title(&self, id: &str, title: &str) -> Result<(), SessionStoreError> {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err(SessionStoreError::InvalidTitle(
                "session title must not be empty".to_string(),
            ));
        }
        let conn = self.conn.lock().unwrap();
        let rows = conn.execute(
            "UPDATE sessions SET title = ?1, updated_at = datetime('now') WHERE id = ?2",
            params![trimmed, id],
        )?;
        if rows == 0 {
            return Err(SessionStoreError::NotFound(id.to_string()));
        }
        Ok(())
    }

    /// Apply an automatic title only while the previous title is still current.
    /// A rename or deletion during inference must win over the generated title.
    pub fn update_session_title_if_current(
        &self,
        id: &str,
        expected: &str,
        title: &str,
    ) -> Result<bool, SessionStoreError> {
        let title = title.trim();
        if title.is_empty() {
            return Err(SessionStoreError::InvalidTitle(
                "session title must not be empty".to_string(),
            ));
        }
        let conn = self.conn.lock().unwrap();
        let rows = conn.execute(
            "UPDATE sessions SET title = ?1, updated_at = datetime('now') WHERE id = ?2 AND title = ?3",
            params![title, id, expected],
        )?;
        Ok(rows > 0)
    }

    pub fn update_model_selection(
        &self,
        id: &str,
        provider: &str,
        model: &str,
        variant: Option<&str>,
    ) -> Result<(), SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        let (current_provider, display_transcript): (String, String) = conn
            .query_row(
                "SELECT provider, display_transcript FROM sessions WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| SessionStoreError::NotFound(id.to_string()))?;
        let has_turns = serde_json::from_str::<Vec<serde_json::Value>>(&display_transcript)
            .is_ok_and(|entries| !entries.is_empty());
        let current_is_acp = crate::providers::is_acp_provider(&current_provider);
        let next_is_acp = crate::providers::is_acp_provider(provider);
        if has_turns
            && (current_is_acp != next_is_acp
                || (current_is_acp && next_is_acp && current_provider != provider))
        {
            return Err(SessionStoreError::InvalidOperation(
                "Cannot switch between ACP and other providers after conversation turns exist. Fork or start a new session instead.".to_string(),
            ));
        }
        let rows = conn.execute(
            "UPDATE sessions SET provider = ?1, model = ?2, variant = ?3,
                    updated_at = datetime('now')
             WHERE id = ?4",
            params![provider, model, variant, id],
        )?;
        if rows == 0 {
            return Err(SessionStoreError::NotFound(id.to_string()));
        }
        Ok(())
    }

    pub fn get_session_agent(&self, session_id: &str) -> Result<Option<String>, SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT agent_id FROM session_agents WHERE session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(SessionStoreError::from)
    }

    pub fn set_session_agent(
        &self,
        session_id: &str,
        agent_id: Option<&str>,
    ) -> Result<(), SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        match agent_id {
            Some(agent_id) => {
                conn.execute(
                    "INSERT INTO session_agents (session_id, agent_id, updated_at)
                     VALUES (?1, ?2, datetime('now'))
                     ON CONFLICT(session_id) DO UPDATE SET
                        agent_id = excluded.agent_id,
                        updated_at = datetime('now')",
                    params![session_id, agent_id],
                )?;
            }
            None => {
                conn.execute(
                    "DELETE FROM session_agents WHERE session_id = ?1",
                    params![session_id],
                )?;
            }
        }
        Ok(())
    }

    pub fn persist_turn(
        &self,
        id: &str,
        display_transcript: &str,
        model_history: Option<&str>,
    ) -> Result<(), SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        let rows = conn.execute(
            "UPDATE sessions SET display_transcript = ?1, model_history = ?2,
                    status = 'active', updated_at = datetime('now')
             WHERE id = ?3",
            params![display_transcript, model_history, id],
        )?;
        if rows == 0 {
            return Err(SessionStoreError::NotFound(id.to_string()));
        }
        Ok(())
    }

    pub fn persist_turn_with_acp(
        &self,
        id: &str,
        display_transcript: &str,
        model_history: Option<&str>,
        acp_session_id: Option<&str>,
    ) -> Result<(), SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        let rows = conn.execute(
            "UPDATE sessions SET display_transcript = ?1, model_history = ?2,
                    acp_session_id = ?3,
                    acp_backend = CASE WHEN ?3 IS NULL THEN NULL ELSE COALESCE(acp_backend, provider) END,
                    status = 'active', updated_at = datetime('now')
             WHERE id = ?4",
            params![display_transcript, model_history, acp_session_id, id],
        )?;
        if rows == 0 {
            return Err(SessionStoreError::NotFound(id.to_string()));
        }
        Ok(())
    }

    pub fn set_acp_session_id(
        &self,
        id: &str,
        acp_session_id: Option<&str>,
    ) -> Result<(), SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        let rows = conn.execute(
            "UPDATE sessions SET acp_session_id = ?1,
                    acp_backend = CASE WHEN ?1 IS NULL THEN NULL ELSE COALESCE(acp_backend, provider) END, updated_at = datetime('now') WHERE id = ?2",
            params![acp_session_id, id],
        )?;
        if rows == 0 {
            return Err(SessionStoreError::NotFound(id.to_string()));
        }
        Ok(())
    }

    pub fn fork_session(
        &self,
        source_id: &str,
        display_transcript: &str,
        model_history: &str,
    ) -> Result<SessionDetail, SessionStoreError> {
        self.fork_session_with_acp(source_id, display_transcript, Some(model_history), None)
    }

    pub fn fork_session_with_acp(
        &self,
        source_id: &str,
        display_transcript: &str,
        model_history: Option<&str>,
        acp_session_id: Option<&str>,
    ) -> Result<SessionDetail, SessionStoreError> {
        let id = Uuid::new_v4().to_string();
        let conn = self.conn.lock().unwrap();
        let rows = conn.execute(
            "INSERT INTO sessions (id, title, provider, model, variant, status, workspace_id,
                                   display_transcript, model_history, acp_session_id, acp_backend)
             SELECT ?1, title || ' (fork)', provider, model, variant, 'active', workspace_id, ?2, ?3, ?4,
                    CASE WHEN ?4 IS NULL THEN NULL ELSE COALESCE(acp_backend, provider) END
             FROM sessions WHERE id = ?5",
            params![id, display_transcript, model_history, acp_session_id, source_id],
        )?;
        if rows == 0 {
            return Err(SessionStoreError::NotFound(source_id.to_string()));
        }
        conn.execute(
            "INSERT INTO session_agents (session_id, agent_id, updated_at)
             SELECT ?1, agent_id, updated_at FROM session_agents WHERE session_id = ?2",
            params![id, source_id],
        )?;
        drop(conn);
        self.get_session(&id)?
            .ok_or(SessionStoreError::NotFound(id))
    }

    pub fn activate_draft_if_needed(&self, id: &str) -> Result<(), SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE sessions SET status = 'active', updated_at = datetime('now') WHERE id = ?1 AND status = 'draft'",
            params![id],
        )?;
        Ok(())
    }

    pub fn delete_session(&self, id: &str) -> Result<(), SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        let rows = conn.execute("DELETE FROM sessions WHERE id = ?1", params![id])?;
        if rows == 0 {
            return Err(SessionStoreError::NotFound(id.to_string()));
        }
        self.pending_verifications.lock().unwrap().remove(id);
        Ok(())
    }

    pub fn archive_session(&self, id: &str) -> Result<ArchivedSessionRecord, SessionStoreError> {
        {
            let mut conn = self.conn.lock().unwrap();
            let tx = conn.transaction()?;
            let status = tx
                .query_row(
                    "SELECT status FROM sessions WHERE id = ?1",
                    params![id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
                .ok_or_else(|| SessionStoreError::NotFound(id.to_string()))?;

            if status == "draft" {
                return Err(SessionStoreError::InvalidStatus(format!(
                    "draft sessions cannot be archived: {}",
                    id
                )));
            }

            tx.execute(
                "INSERT INTO archived_sessions (
                    id, title, provider, model, variant, status, workspace_id,
                    display_transcript, model_history, acp_session_id, acp_backend, created_at, updated_at, archived_at
                 )
                 SELECT id, title, provider, model, variant, status, workspace_id,
                        display_transcript, model_history, acp_session_id, acp_backend, created_at, updated_at, datetime('now')
                 FROM sessions
                 WHERE id = ?1",
                params![id],
            )?;
            tx.execute(
                "INSERT INTO archived_session_notes (
                    id, session_id, note_type, content, source_message_id, resolved, created_at
                 )
                 SELECT id, session_id, note_type, content, source_message_id, resolved, created_at
                 FROM session_notes
                 WHERE session_id = ?1",
                params![id],
            )?;
            tx.execute(
                "INSERT INTO archived_session_agents (session_id, agent_id, updated_at)
                 SELECT session_id, agent_id, updated_at
                 FROM session_agents
                 WHERE session_id = ?1",
                params![id],
            )?;
            tx.execute("DELETE FROM sessions WHERE id = ?1", params![id])?;
            tx.commit()?;
            self.pending_verifications.lock().unwrap().remove(id);
        }

        self.get_archived_session_record(id)?
            .ok_or_else(|| SessionStoreError::NotFound(id.to_string()))
    }

    pub fn restore_archived_session(&self, id: &str) -> Result<SessionRecord, SessionStoreError> {
        {
            let mut conn = self.conn.lock().unwrap();
            let tx = conn.transaction()?;
            let exists = tx
                .query_row(
                    "SELECT 1 FROM archived_sessions WHERE id = ?1 AND deleted_at IS NULL",
                    params![id],
                    |_| Ok(()),
                )
                .optional()?;
            if exists.is_none() {
                return Err(SessionStoreError::NotFound(id.to_string()));
            }

            // Refresh updated_at on restore so auto-archive does not immediately re-archive it.
            tx.execute(
                "INSERT INTO sessions (
                    id, title, provider, model, variant, status, workspace_id,
                    display_transcript, model_history, acp_session_id, acp_backend, created_at, updated_at
                 )
                 SELECT id, title, provider, model, variant, status, workspace_id,
                        display_transcript, model_history, acp_session_id, acp_backend, created_at, datetime('now')
                 FROM archived_sessions
                 WHERE id = ?1 AND deleted_at IS NULL",
                params![id],
            )?;
            tx.execute(
                "INSERT OR REPLACE INTO session_notes (
                    id, session_id, note_type, content, source_message_id, resolved, created_at
                 )
                 SELECT id, session_id, note_type, content, source_message_id, resolved, created_at
                 FROM archived_session_notes
                 WHERE session_id = ?1",
                params![id],
            )?;
            tx.execute(
                "INSERT OR REPLACE INTO session_agents (session_id, agent_id, updated_at)
                 SELECT session_id, agent_id, updated_at
                 FROM archived_session_agents
                 WHERE session_id = ?1",
                params![id],
            )?;
            tx.execute("DELETE FROM archived_sessions WHERE id = ?1", params![id])?;
            tx.commit()?;
        }

        self.get_session_record(id)?
            .ok_or_else(|| SessionStoreError::NotFound(id.to_string()))
    }

    pub fn delete_archived_session(&self, id: &str) -> Result<(), SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        let rows = conn.execute(
            "DELETE FROM archived_sessions WHERE id = ?1 AND deleted_at IS NULL",
            params![id],
        )?;
        if rows == 0 {
            return Err(SessionStoreError::NotFound(id.to_string()));
        }
        Ok(())
    }

    fn batch_failure(id: &str, reason: impl Into<String>) -> SessionBatchFailure {
        SessionBatchFailure {
            id: id.to_string(),
            reason: reason.into(),
        }
    }

    fn archive_batch_failure_reason(&self, id: &str, error: &SessionStoreError) -> String {
        match error {
            SessionStoreError::InvalidStatus(message) if message.contains("draft") => {
                "session is a draft".to_string()
            }
            SessionStoreError::NotFound(_)
                if self
                    .get_archived_session_record(id)
                    .ok()
                    .flatten()
                    .is_some() =>
            {
                "already archived".to_string()
            }
            SessionStoreError::NotFound(_) => "session not found".to_string(),
            other => other.to_string(),
        }
    }

    fn restore_batch_failure_reason(&self, id: &str, error: &SessionStoreError) -> String {
        match error {
            SessionStoreError::NotFound(_)
                if self.get_session_record(id).ok().flatten().is_some() =>
            {
                "already restored".to_string()
            }
            SessionStoreError::NotFound(_) => "archived session not found".to_string(),
            other => other.to_string(),
        }
    }

    pub fn archive_sessions_by_ids(&self, ids: &[String]) -> ArchiveSessionsBatchResult {
        let mut result = ArchiveSessionsBatchResult::default();
        for id in ids {
            match self.archive_session(id) {
                Ok(record) => result.archived.push(record),
                Err(error) => {
                    let reason = self.archive_batch_failure_reason(id, &error);
                    result.failed.push(Self::batch_failure(id, reason));
                }
            }
        }
        result
    }

    pub fn restore_archived_sessions_by_ids(
        &self,
        ids: &[String],
    ) -> RestoreArchivedSessionsBatchResult {
        let mut result = RestoreArchivedSessionsBatchResult::default();
        for id in ids {
            match self.restore_archived_session(id) {
                Ok(record) => result.restored.push(record),
                Err(error) => {
                    let reason = self.restore_batch_failure_reason(id, &error);
                    result.failed.push(Self::batch_failure(id, reason));
                }
            }
        }
        result
    }

    pub fn delete_archived_sessions_by_ids(
        &self,
        ids: &[String],
    ) -> DeleteArchivedSessionsBatchResult {
        let mut result = DeleteArchivedSessionsBatchResult::default();
        for id in ids {
            match self.delete_archived_session(id) {
                Ok(()) => result.deleted_count += 1,
                Err(SessionStoreError::NotFound(_)) => {
                    result
                        .failed
                        .push(Self::batch_failure(id, "archived session not found"));
                }
                Err(error) => {
                    result
                        .failed
                        .push(Self::batch_failure(id, error.to_string()));
                }
            }
        }
        result
    }

    pub fn archive_sessions_older_than_hours(
        &self,
        workspace_id: Option<&str>,
        hours: i64,
        in_flight: &HashSet<String>,
    ) -> Result<ArchiveSessionsBatchResult, SessionStoreError> {
        if hours <= 0 {
            return Ok(ArchiveSessionsBatchResult::default());
        }

        let ids = {
            let conn = self.conn.lock().unwrap();
            let age_modifier = format!("-{} hours", hours);
            query_session_ids_not_in_flight(
                &conn,
                "SELECT id
                 FROM sessions
                 WHERE status != 'draft'
                    AND updated_at < datetime('now', ?2)
                    AND ((?1 IS NULL AND workspace_id IS NULL) OR workspace_id = ?1)
                 ORDER BY updated_at ASC",
                params![workspace_id, age_modifier],
                in_flight,
            )?
        };

        Ok(self.archive_sessions_by_ids(&ids))
    }

    pub fn delete_archived_sessions_older_than_days(
        &self,
        workspace_id: Option<&str>,
        days: i64,
    ) -> Result<usize, SessionStoreError> {
        if days <= 0 {
            return Ok(0);
        }

        let conn = self.conn.lock().unwrap();
        let age_modifier = format!("-{} days", days);
        let rows = conn.execute(
            "DELETE FROM archived_sessions
             WHERE deleted_at IS NULL
                AND archived_at < datetime('now', ?2)
                AND ((?1 IS NULL AND workspace_id IS NULL) OR workspace_id = ?1)",
            params![workspace_id, age_modifier],
        )?;
        Ok(rows)
    }

    pub fn run_archive_maintenance(
        &self,
        workspace_id: Option<&str>,
        in_flight: &HashSet<String>,
    ) -> Result<ArchiveMaintenanceResult, SessionStoreError> {
        let policy = self.get_archive_policy(workspace_id)?;
        let archive_outcome = self.archive_sessions_older_than_hours(
            workspace_id,
            policy.auto_archive_hours,
            in_flight,
        )?;
        // Conservative retention: when any archive fails, surface the error and
        // skip the permanent retention delete for this pass.
        if let Some(first_failure) = archive_outcome.failed.first() {
            return Err(SessionStoreError::InvalidOperation(format!(
                "failed to archive {} session(s): {} ({})",
                archive_outcome.failed.len(),
                first_failure.id,
                first_failure.reason
            )));
        }
        let deleted_count =
            self.delete_archived_sessions_older_than_days(workspace_id, policy.retention_days)?;
        Ok(ArchiveMaintenanceResult {
            archived_count: archive_outcome.archived.len(),
            deleted_count,
        })
    }

    pub fn auto_archive_stale_sessions_for_workspaces(
        &self,
        workspace_ids: &[Option<&str>],
        in_flight: &HashSet<String>,
    ) -> Result<usize, SessionStoreError> {
        let mut seen = HashSet::new();
        let mut archived_count = 0;
        for &workspace_id in workspace_ids {
            if !seen.insert(workspace_id) {
                continue;
            }
            // Per-workspace failure isolation: one failing scope (or one
            // persistently unarchivable row in it) must not starve the
            // remaining workspaces. Failures surface in the log; the count
            // only reflects rows actually archived.
            let outcome = self.get_archive_policy(workspace_id).and_then(|policy| {
                self.archive_sessions_older_than_hours(
                    workspace_id,
                    policy.auto_archive_hours,
                    in_flight,
                )
            });
            match outcome {
                Ok(batch) => {
                    archived_count += batch.archived.len();
                    for failure in &batch.failed {
                        tracing::warn!(
                            workspace_id = ?workspace_id,
                            session_id = %failure.id,
                            reason = %failure.reason,
                            "auto-archive could not archive a stale session"
                        );
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        workspace_id = ?workspace_id,
                        %error,
                        "auto-archive failed for workspace; continuing with remaining workspaces"
                    );
                }
            }
        }
        Ok(archived_count)
    }

    pub fn archive_stats(
        &self,
        workspace_id: Option<&str>,
    ) -> Result<ArchiveStats, SessionStoreError> {
        let policy = self.get_archive_policy(workspace_id)?;
        let conn = self.conn.lock().unwrap();
        let live_count = conn.query_row(
            "SELECT COUNT(*)
             FROM sessions
             WHERE status != 'draft'
                AND ((?1 IS NULL AND workspace_id IS NULL) OR workspace_id = ?1)",
            params![workspace_id],
            |row| row.get::<_, i64>(0),
        )?;
        let archived_count = conn.query_row(
            "SELECT COUNT(*)
             FROM archived_sessions
             WHERE deleted_at IS NULL
                AND ((?1 IS NULL AND workspace_id IS NULL) OR workspace_id = ?1)",
            params![workspace_id],
            |row| row.get::<_, i64>(0),
        )?;
        let expired_count = conn.query_row(
            "SELECT COUNT(*)
             FROM archived_sessions
             WHERE deleted_at IS NULL
                AND archived_at < datetime('now', ?2)
                AND ((?1 IS NULL AND workspace_id IS NULL) OR workspace_id = ?1)",
            params![workspace_id, format!("-{} days", policy.retention_days)],
            |row| row.get::<_, i64>(0),
        )?;
        let (archived_bytes, oldest_archived_at) = conn.query_row(
            "SELECT COALESCE(SUM(
                    length(display_transcript)
                    + COALESCE(length(model_history), 0)
                    + length(title)
                    + length(provider)
                    + length(model)
                    + COALESCE(length(variant), 0)
                ), 0),
                    MIN(archived_at)
             FROM archived_sessions
             WHERE deleted_at IS NULL
                AND ((?1 IS NULL AND workspace_id IS NULL) OR workspace_id = ?1)",
            params![workspace_id],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?)),
        )?;

        Ok(ArchiveStats {
            workspace_id: workspace_id.map(str::to_string),
            live_count,
            archived_count,
            expired_count,
            archived_bytes,
            oldest_archived_at,
        })
    }

    pub fn get_archived_session(
        &self,
        id: &str,
    ) -> Result<Option<ArchivedSessionDetail>, SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT id, title, provider, model, variant, status, workspace_id,
                        display_transcript, model_history, acp_session_id, created_at, updated_at,
                        archived_at, deleted_at, acp_backend
                 FROM archived_sessions WHERE id = ?1 AND deleted_at IS NULL",
                params![id],
                |row| {
                    Ok(ArchivedSessionDetail {
                        id: row.get(0)?,
                        title: row.get(1)?,
                        provider: row.get(2)?,
                        model: row.get(3)?,
                        variant: row.get(4)?,
                        status: row.get(5)?,
                        workspace_id: row.get(6)?,
                        display_transcript: row.get(7)?,
                        model_history: row.get(8)?,
                        acp_session_id: row.get(9)?,
                        acp_backend: row.get(14)?,
                        created_at: row.get(10)?,
                        updated_at: row.get(11)?,
                        archived_at: row.get(12)?,
                        deleted_at: row.get(13)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    fn get_archived_session_record(
        &self,
        id: &str,
    ) -> Result<Option<ArchivedSessionRecord>, SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT id, title, provider, model, variant, status, workspace_id,
                        created_at, updated_at, archived_at
                 FROM archived_sessions WHERE id = ?1 AND deleted_at IS NULL",
                params![id],
                |row| {
                    Ok(ArchivedSessionRecord {
                        id: row.get(0)?,
                        title: row.get(1)?,
                        provider: row.get(2)?,
                        model: row.get(3)?,
                        variant: row.get(4)?,
                        status: row.get(5)?,
                        workspace_id: row.get(6)?,
                        created_at: row.get(7)?,
                        updated_at: row.get(8)?,
                        archived_at: row.get(9)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn export_archived_sessions(&self, ids: &[String]) -> Result<String, SessionStoreError> {
        let mut sessions = Vec::new();
        for id in ids {
            let detail = self
                .get_archived_session(id)?
                .ok_or_else(|| SessionStoreError::NotFound(id.to_string()))?;
            sessions.push(ArchivedSessionExportItem {
                id: detail.id,
                title: detail.title,
                provider: detail.provider,
                model: detail.model,
                variant: detail.variant,
                status: detail.status,
                workspace_id: detail.workspace_id,
                display_transcript: detail.display_transcript,
                model_history: detail.model_history,
                acp_session_id: detail.acp_session_id,
                acp_backend: detail.acp_backend,
                created_at: detail.created_at,
                updated_at: detail.updated_at,
                archived_at: detail.archived_at,
                notes: self.list_archived_notes_for_export(id)?,
            });
        }

        let exported_at = {
            let conn = self.conn.lock().unwrap();
            conn.query_row("SELECT datetime('now')", params![], |row| {
                row.get::<_, String>(0)
            })?
        };
        let payload = ArchivedSessionExport {
            version: 1,
            exported_at,
            sessions,
        };
        serde_json::to_string_pretty(&payload)
            .map_err(|e| SessionStoreError::InvalidStatus(e.to_string()))
    }

    pub fn import_archived_sessions(
        &self,
        payload: &str,
        target_workspace_id: Option<&str>,
    ) -> Result<Vec<ArchivedSessionRecord>, SessionStoreError> {
        let export: ArchivedSessionExport = serde_json::from_str(payload)
            .map_err(|e| SessionStoreError::InvalidStatus(e.to_string()))?;
        let target_workspace_id = target_workspace_id.map(str::to_string);
        let mut imported_ids = Vec::new();
        {
            let mut conn = self.conn.lock().unwrap();
            let tx = conn.transaction()?;
            for session in export.sessions {
                let live_exists = tx
                    .query_row(
                        "SELECT 1 FROM sessions WHERE id = ?1",
                        params![session.id],
                        |_| Ok(()),
                    )
                    .optional()?;
                if live_exists.is_some() {
                    return Err(SessionStoreError::InvalidStatus(format!(
                        "session already exists outside archive: {}",
                        session.id
                    )));
                }

                let existing_archived_ws: Option<Option<String>> = tx
                    .query_row(
                        "SELECT workspace_id FROM archived_sessions WHERE id = ?1",
                        params![session.id],
                        |row| row.get::<_, Option<String>>(0),
                    )
                    .optional()?;
                if let Some(existing_ws) = existing_archived_ws {
                    if existing_ws != target_workspace_id {
                        return Err(SessionStoreError::InvalidStatus(format!(
                            "archived session already exists in a different workspace: {}",
                            session.id
                        )));
                    }
                }

                tx.execute(
                    "INSERT INTO archived_sessions (
                        id, title, provider, model, variant, status, workspace_id,
                        display_transcript, model_history, acp_session_id, acp_backend, created_at, updated_at,
                        archived_at, deleted_at
                     )
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, NULL)
                     ON CONFLICT(id) DO UPDATE SET
                        title = excluded.title,
                        provider = excluded.provider,
                        model = excluded.model,
                        variant = excluded.variant,
                        status = excluded.status,
                        workspace_id = excluded.workspace_id,
                        display_transcript = excluded.display_transcript,
                        model_history = excluded.model_history,
                        acp_session_id = excluded.acp_session_id,
                        acp_backend = excluded.acp_backend,
                        created_at = excluded.created_at,
                        updated_at = excluded.updated_at,
                        archived_at = excluded.archived_at,
                        deleted_at = NULL",
                    params![
                        session.id,
                        session.title,
                        session.provider,
                        session.model,
                        session.variant,
                        session.status,
                        target_workspace_id,
                        session.display_transcript,
                        session.model_history,
                        session.acp_session_id,
                        session.acp_backend,
                        session.created_at,
                        session.updated_at,
                        session.archived_at
                    ],
                )?;
                tx.execute(
                    "DELETE FROM archived_session_notes WHERE session_id = ?1",
                    params![session.id],
                )?;
                for note in session.notes {
                    tx.execute(
                        "INSERT INTO archived_session_notes (
                            id, session_id, note_type, content,
                            source_message_id, resolved, created_at
                         )
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        params![
                            note.id,
                            session.id,
                            note.note_type,
                            note.content,
                            note.source_message_id,
                            if note.resolved { 1 } else { 0 },
                            note.created_at
                        ],
                    )?;
                }
                imported_ids.push(session.id);
            }
            tx.commit()?;
        }

        let mut imported = Vec::new();
        for id in imported_ids {
            imported.push(
                self.get_archived_session_record(&id)?
                    .ok_or_else(|| SessionStoreError::NotFound(id.to_string()))?,
            );
        }
        Ok(imported)
    }

    fn list_archived_notes_for_export(
        &self,
        session_id: &str,
    ) -> Result<Vec<ArchivedSessionExportNote>, SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, note_type, content, source_message_id, resolved, created_at
             FROM archived_session_notes
             WHERE session_id = ?1
             ORDER BY created_at ASC",
        )?;
        let notes = stmt
            .query_map(params![session_id], |row| {
                Ok(ArchivedSessionExportNote {
                    id: row.get(0)?,
                    note_type: row.get(1)?,
                    content: row.get(2)?,
                    source_message_id: row.get(3)?,
                    resolved: row.get::<_, i32>(4)? != 0,
                    created_at: row.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(notes)
    }

    pub fn clean_stale_drafts(
        &self,
        in_flight: &HashSet<String>,
    ) -> Result<usize, SessionStoreError> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let ids = query_session_ids_not_in_flight(
            &tx,
            "SELECT id FROM sessions WHERE status = 'draft' AND display_transcript = '[]'
             AND updated_at < datetime('now', '-1 hour')",
            params![],
            in_flight,
        )?;
        let mut deleted = 0;
        for id in &ids {
            deleted += tx.execute("DELETE FROM sessions WHERE id = ?1", params![id])?;
        }
        tx.commit()?;
        if deleted > 0 {
            let mut pending = self.pending_verifications.lock().unwrap();
            for id in ids {
                pending.remove(&id);
            }
        }
        Ok(deleted)
    }

    pub fn workspace_session_count(&self, workspace_id: &str) -> Result<i64, SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sessions WHERE workspace_id = ?1 AND status != 'draft'",
            params![workspace_id],
            |row| row.get(0),
        )?;
        Ok(count)
    }

    pub fn workspace_session_counts(&self) -> Result<HashMap<String, i64>, SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT workspace_id, COUNT(*)
             FROM sessions
             WHERE workspace_id IS NOT NULL AND workspace_id != '' AND status != 'draft'
             GROUP BY workspace_id",
        )?;
        let rows = stmt.query_map(params![], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut counts = HashMap::new();
        for row in rows {
            let (workspace_id, count) = row?;
            counts.insert(workspace_id, count);
        }
        Ok(counts)
    }

    pub fn validate_workspace_binding(
        &self,
        session_id: &str,
        active_workspace_id: Option<&str>,
    ) -> Result<(), SessionStoreError> {
        let session = self.get_session(session_id)?;
        match session {
            Some(s) => validate_workspace_binding_parts(
                session_id,
                s.workspace_id.as_deref(),
                active_workspace_id,
            ),
            None => Err(SessionStoreError::NotFound(session_id.to_string())),
        }
    }

    pub fn validate_archived_workspace_binding(
        &self,
        session_id: &str,
        active_workspace_id: Option<&str>,
    ) -> Result<(), SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        let workspace_id = conn
            .query_row(
                "SELECT workspace_id FROM archived_sessions WHERE id = ?1 AND deleted_at IS NULL",
                params![session_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?;
        match workspace_id {
            Some(workspace_id) => validate_workspace_binding_parts(
                session_id,
                workspace_id.as_deref(),
                active_workspace_id,
            ),
            None => Err(SessionStoreError::NotFound(session_id.to_string())),
        }
    }

    pub fn begin_verification(&self, session_id: &str) -> VerificationTicket {
        let ticket = VerificationTicket {
            session_id: session_id.to_owned(),
            token: Uuid::new_v4(),
        };
        self.pending_verifications
            .lock()
            .unwrap()
            .insert(ticket.session_id.clone(), ticket.token);
        ticket
    }

    pub fn finish_verification(
        &self,
        ticket: VerificationTicket,
        plan: impl FnOnce(&[SessionNote]) -> Vec<VerificationNoteAction>,
    ) -> Result<(), SessionStoreError> {
        let mut conn = self.conn.lock().unwrap();
        let mut pending = self.pending_verifications.lock().unwrap();
        if pending.get(&ticket.session_id) != Some(&ticket.token) {
            return Ok(());
        }
        // Keep registration ordered with commit, including on a failed note write.
        pending.remove(&ticket.session_id);
        let tx = conn.transaction()?;
        let notes = Self::unresolved_notes(&tx, &ticket.session_id)?;
        for action in plan(&notes) {
            match action {
                VerificationNoteAction::Create { note_type, content } => {
                    Self::insert_note(&tx, &ticket.session_id, &note_type, &content, None)?;
                }
                VerificationNoteAction::Resolve { note_id } => {
                    tx.execute(
                        "UPDATE session_notes SET resolved = 1 WHERE session_id = ?1 AND id = ?2",
                        params![ticket.session_id, note_id],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn create_note(
        &self,
        session_id: &str,
        note_type: &str,
        content: &str,
        source_message_id: Option<&str>,
    ) -> Result<SessionNote, SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        Self::insert_note(&conn, session_id, note_type, content, source_message_id)
    }

    fn insert_note(
        conn: &Connection,
        session_id: &str,
        note_type: &str,
        content: &str,
        source_message_id: Option<&str>,
    ) -> Result<SessionNote, SessionStoreError> {
        let id = Uuid::new_v4().to_string();
        conn.execute(
            "INSERT INTO session_notes (id, session_id, note_type, content, source_message_id)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, session_id, note_type, content, source_message_id],
        )?;
        Ok(SessionNote {
            id,
            session_id: session_id.to_string(),
            note_type: note_type.to_string(),
            content: content.to_string(),
            source_message_id: source_message_id.map(|s| s.to_string()),
            resolved: false,
            created_at: String::new(),
        })
    }

    pub fn list_unresolved_notes(
        &self,
        session_id: &str,
    ) -> Result<Vec<SessionNote>, SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        Self::unresolved_notes(&conn, session_id)
    }

    fn unresolved_notes(
        conn: &Connection,
        session_id: &str,
    ) -> Result<Vec<SessionNote>, SessionStoreError> {
        let mut stmt = conn.prepare(
            "SELECT id, session_id, note_type, content, source_message_id, resolved, created_at
             FROM session_notes
             WHERE session_id = ?1 AND resolved = 0
             ORDER BY created_at ASC",
        )?;
        let notes = stmt
            .query_map(params![session_id], |row| {
                Ok(SessionNote {
                    id: row.get(0)?,
                    session_id: row.get(1)?,
                    note_type: row.get(2)?,
                    content: row.get(3)?,
                    source_message_id: row.get(4)?,
                    resolved: row.get::<_, i32>(5)? != 0,
                    created_at: row.get(6)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(notes)
    }

    pub fn resolve_note(&self, note_id: &str) -> Result<(), SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE session_notes SET resolved = 1 WHERE id = ?1",
            params![note_id],
        )?;
        Ok(())
    }

    pub fn note_session_id(&self, note_id: &str) -> Result<Option<String>, SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        let session_id = conn
            .query_row(
                "SELECT session_id FROM session_notes WHERE id = ?1",
                params![note_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(session_id)
    }

    pub fn resolve_notes_for_message(
        &self,
        session_id: &str,
        source_message_id: &str,
    ) -> Result<(), SessionStoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE session_notes SET resolved = 1
             WHERE session_id = ?1 AND source_message_id = ?2",
            params![session_id, source_message_id],
        )?;
        Ok(())
    }
}

fn ensure_session_schema_columns(conn: &Connection) -> Result<(), SessionStoreError> {
    ensure_column(
        conn,
        "sessions",
        "variant",
        "ALTER TABLE sessions ADD COLUMN variant TEXT",
    )?;
    ensure_column(
        conn,
        "archived_sessions",
        "variant",
        "ALTER TABLE archived_sessions ADD COLUMN variant TEXT",
    )?;
    ensure_column(
        conn,
        "sessions",
        "acp_session_id",
        "ALTER TABLE sessions ADD COLUMN acp_session_id TEXT",
    )?;
    ensure_column(
        conn,
        "archived_sessions",
        "acp_session_id",
        "ALTER TABLE archived_sessions ADD COLUMN acp_session_id TEXT",
    )?;
    ensure_column(
        conn,
        "sessions",
        "acp_backend",
        "ALTER TABLE sessions ADD COLUMN acp_backend TEXT",
    )?;
    ensure_column(
        conn,
        "archived_sessions",
        "acp_backend",
        "ALTER TABLE archived_sessions ADD COLUMN acp_backend TEXT",
    )?;
    Ok(())
}

fn ensure_column(
    conn: &Connection,
    table: &str,
    column: &str,
    alter_sql: &str,
) -> Result<(), SessionStoreError> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({})", table))?;
    let columns = stmt.query_map(params![], |row| row.get::<_, String>(1))?;
    for existing in columns {
        if existing? == column {
            return Ok(());
        }
    }
    conn.execute(alter_sql, params![])?;
    Ok(())
}

/// Session ids selected by `sql`, minus those with an in-flight streaming turn.
/// Bulk sweeps skip those so the turn can still persist its Display Transcript
/// and Model History; a later sweep picks them up once the turn completes.
fn query_session_ids_not_in_flight(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    in_flight: &HashSet<String>,
) -> Result<Vec<String>, SessionStoreError> {
    let mut stmt = conn.prepare(sql)?;
    let ids = stmt
        .query_map(params, |row| row.get::<_, String>(0))?
        .filter(|id| id.as_ref().map_or(true, |id| !in_flight.contains(id)))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ids)
}

fn normalize_workspace_id(workspace_id: Option<&str>) -> String {
    workspace_id.unwrap_or("").to_string()
}

fn validate_workspace_binding_parts(
    session_id: &str,
    session_workspace_id: Option<&str>,
    active_workspace_id: Option<&str>,
) -> Result<(), SessionStoreError> {
    match (session_workspace_id, active_workspace_id) {
        (Some(session_ws), Some(active_ws)) if session_ws == active_ws => Ok(()),
        (Some(session_ws), Some(active_ws)) => Err(SessionStoreError::NotFound(format!(
            "Session {} belongs to workspace {}, but active workspace is {}",
            session_id, session_ws, active_ws
        ))),
        (Some(_), None) => Err(SessionStoreError::NotFound(format!(
            "Session {} is workspace-bound but no workspace is active",
            session_id
        ))),
        (None, None) => Ok(()),
        (None, Some(active_ws)) => Err(SessionStoreError::NotFound(format!(
            "Session {} is unscoped, but active workspace is {}",
            session_id, active_ws
        ))),
    }
}

fn app_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .or_else(dirs::data_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("gospel")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fork_persists_independent_history_and_preserves_workspace_and_selection() {
        let store = test_store();
        let source = store
            .create_session_with_selection(
                "Original",
                "openai",
                "test",
                Some("high"),
                Some("ws1"),
                None,
            )
            .unwrap();
        store
            .persist_turn(&source.id, "[1,2,3]", Some("[4,5,6]"))
            .unwrap();
        let fork = store.fork_session(&source.id, "[1]", "[4]").unwrap();
        assert_ne!(fork.id, source.id);
        assert_eq!(fork.title, "Original (fork)");
        assert_eq!(fork.workspace_id.as_deref(), Some("ws1"));
        assert_eq!(fork.variant.as_deref(), Some("high"));
        assert_eq!(fork.display_transcript, "[1]");
        assert_eq!(fork.model_history.as_deref(), Some("[4]"));
        let original = store.get_session(&source.id).unwrap().unwrap();
        assert_eq!(original.display_transcript, "[1,2,3]");
        assert_eq!(original.model_history.as_deref(), Some("[4,5,6]"));
        assert!(store.fork_session("missing", "[]", "[]").is_err());
    }

    #[test]
    fn automatic_session_title_preserves_manual_renames() {
        let store = test_store();
        let session = store
            .create_session("New chat", "openai", "test", Some("ws1"))
            .unwrap();
        assert!(store
            .update_session_title_if_current(&session.id, "New chat", "First message")
            .unwrap());
        assert!(store
            .update_session_title_if_current(&session.id, "First message", "Generated title")
            .unwrap());
        assert_eq!(
            store.get_session(&session.id).unwrap().unwrap().title,
            "Generated title"
        );
        store
            .update_session_title(&session.id, "My own title")
            .unwrap();
        assert!(!store
            .update_session_title_if_current(&session.id, "Generated title", "Late generated title")
            .unwrap());
        assert_eq!(
            store.get_session(&session.id).unwrap().unwrap().title,
            "My own title"
        );
        assert!(store
            .update_session_title_if_current(&session.id, "My own title", "  ")
            .is_err());
        store.delete_session(&session.id).unwrap();
        assert!(!store
            .update_session_title_if_current(&session.id, "My own title", "Late title")
            .unwrap());
    }

    fn test_store() -> SessionStore {
        SessionStore::in_memory_for_test().unwrap()
    }

    fn set_session_updated_at(store: &SessionStore, id: &str, modifier: &str) {
        let conn = store.conn.lock().unwrap();
        conn.execute(
            "UPDATE sessions SET updated_at = datetime('now', ?2) WHERE id = ?1",
            params![id, modifier],
        )
        .unwrap();
    }

    fn set_archived_at(store: &SessionStore, id: &str, modifier: &str) {
        let conn = store.conn.lock().unwrap();
        conn.execute(
            "UPDATE archived_sessions SET archived_at = datetime('now', ?2) WHERE id = ?1",
            params![id, modifier],
        )
        .unwrap();
    }

    #[test]
    fn create_and_get_session() {
        let store = test_store();
        let session = store
            .create_session("Test Session", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        assert_eq!(session.title, "Test Session");
        assert_eq!(session.status, "draft");
        assert_eq!(session.variant, None);
        assert_eq!(session.workspace_id.as_deref(), Some("ws1"));

        let detail = store.get_session(&session.id).unwrap().unwrap();
        assert_eq!(detail.id, session.id);
        assert_eq!(detail.variant, None);
        assert_eq!(detail.workspace_id.as_deref(), Some("ws1"));
        assert_eq!(detail.display_transcript, "[]");
    }

    #[test]
    fn model_variant_round_trips_through_get_list_and_update() {
        let store = test_store();
        let session = store
            .create_session_with_selection(
                "Reasoning",
                "openai",
                "gpt-5.2",
                Some("reasoning-high"),
                Some("ws1"),
                None,
            )
            .unwrap();
        store.update_status(&session.id, "active").unwrap();

        let detail = store.get_session(&session.id).unwrap().unwrap();
        assert_eq!(detail.variant.as_deref(), Some("reasoning-high"));

        let listed = store.list_sessions_for_workspace(Some("ws1")).unwrap();
        assert_eq!(listed[0].variant.as_deref(), Some("reasoning-high"));

        store
            .update_model_selection(&session.id, "openai", "gpt-5.2", Some("reasoning-low"))
            .unwrap();
        let updated = store.get_session(&session.id).unwrap().unwrap();
        assert_eq!(updated.provider, "openai");
        assert_eq!(updated.model, "gpt-5.2");
        assert_eq!(updated.variant.as_deref(), Some("reasoning-low"));
    }

    #[test]
    fn update_session_title_round_trips_through_get_and_list() {
        let store = test_store();
        let session = store
            .create_session("Original", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        store.update_status(&session.id, "active").unwrap();

        // 1. Title changes and round-trips through get/list.
        store
            .update_session_title(&session.id, "  Renamed  ")
            .unwrap();
        let detail = store.get_session(&session.id).unwrap().unwrap();
        assert_eq!(detail.title, "Renamed");
        let listed = store.list_sessions_for_workspace(Some("ws1")).unwrap();
        assert_eq!(listed[0].title, "Renamed");

        // 2. Empty/whitespace input errors.
        let empty_err = store.update_session_title(&session.id, "   ");
        assert!(matches!(empty_err, Err(SessionStoreError::InvalidTitle(_))));

        let blank_err = store.update_session_title(&session.id, "");
        assert!(matches!(blank_err, Err(SessionStoreError::InvalidTitle(_))));

        // 3. The failed update did not mutate the row.
        let after = store.get_session(&session.id).unwrap().unwrap();
        assert_eq!(after.title, "Renamed");
    }

    #[test]
    fn from_connection_preserves_unscoped_sessions() {
        // Unscoped sessions (workspace_id IS NULL) are first-class and must NOT
        // be deleted when the store is reopened.
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SESSION_STORE_SCHEMA).unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, provider, model, status, workspace_id)
             VALUES (?1, ?2, ?3, ?4, 'active', ?5)",
            params![
                "orphan-session",
                "Orphan",
                "openai",
                "gpt-4",
                Option::<&str>::None
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, provider, model, status, workspace_id)
             VALUES (?1, ?2, ?3, ?4, 'active', ?5)",
            params!["workspace-session", "Scoped", "openai", "gpt-4", "ws1"],
        )
        .unwrap();

        let store = SessionStore::from_connection(conn).unwrap();

        assert!(
            store.get_session("orphan-session").unwrap().is_some(),
            "unscoped sessions must survive from_connection"
        );
        assert!(store.get_session("workspace-session").unwrap().is_some());
        assert_eq!(
            store
                .get_session("orphan-session")
                .unwrap()
                .unwrap()
                .workspace_id,
            None
        );
    }

    #[test]
    fn list_filters_drafts() {
        let store = test_store();
        store
            .create_session("Draft", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let s = store
            .create_session("Active", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        store.update_status(&s.id, "active").unwrap();

        let sessions = store.list_sessions_for_workspace(Some("ws1")).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "Active");
    }

    #[test]
    fn list_workspace_excludes_unscoped_sessions() {
        let store = test_store();
        let unscoped = store
            .create_unscoped_session_for_test("Unscoped", "openai", "gpt-4")
            .unwrap();
        let scoped = store
            .create_session("Scoped", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let other = store
            .create_session("Other", "openai", "gpt-4", Some("ws2"))
            .unwrap();

        store.update_status(&unscoped.id, "active").unwrap();
        store.update_status(&scoped.id, "active").unwrap();
        store.update_status(&other.id, "active").unwrap();

        let titles: Vec<_> = store
            .list_sessions_for_workspace(Some("ws1"))
            .unwrap()
            .into_iter()
            .map(|session| session.title)
            .collect();

        assert!(!titles.contains(&"Unscoped".to_string()));
        assert!(titles.contains(&"Scoped".to_string()));
        assert!(!titles.contains(&"Other".to_string()));

        let unscoped_titles: Vec<_> = store
            .list_sessions_for_workspace(None)
            .unwrap()
            .into_iter()
            .map(|session| session.title)
            .collect();
        assert!(unscoped_titles.contains(&"Unscoped".to_string()));
        assert!(!unscoped_titles.contains(&"Scoped".to_string()));
    }

    #[test]
    fn workspace_session_counts_include_only_non_draft_workspace_sessions() {
        let store = test_store();
        let draft = store
            .create_session("Draft", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let active = store
            .create_session("Active", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let error = store
            .create_session("Error", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let other = store
            .create_session("Other", "openai", "gpt-4", Some("ws2"))
            .unwrap();
        let unscoped = store
            .create_unscoped_session_for_test("Unscoped", "openai", "gpt-4")
            .unwrap();
        let empty_ws = store
            .create_session("EmptyWs", "openai", "gpt-4", Some(""))
            .unwrap();

        store.update_status(&active.id, "active").unwrap();
        store.update_status(&error.id, "error").unwrap();
        store.update_status(&other.id, "active").unwrap();
        store.update_status(&unscoped.id, "active").unwrap();
        store.update_status(&empty_ws.id, "active").unwrap();

        let counts = store.workspace_session_counts().unwrap();

        assert_eq!(counts.get("ws1"), Some(&2));
        assert_eq!(counts.get("ws2"), Some(&1));
        assert!(!counts.contains_key("ws3"));
        assert!(!counts.contains_key(""));
        assert_eq!(store.workspace_session_count("ws1").unwrap(), 2);
        assert_eq!(
            store.get_session(&draft.id).unwrap().unwrap().status,
            "draft"
        );
    }

    #[test]
    fn unscoped_sessions_cannot_continue_inside_workspace() {
        let store = test_store();
        let unscoped = store
            .create_unscoped_session_for_test("Unscoped", "openai", "gpt-4")
            .unwrap();

        assert!(store.validate_workspace_binding(&unscoped.id, None).is_ok());
        assert!(store
            .validate_workspace_binding(&unscoped.id, Some("ws1"))
            .is_err());
    }

    #[test]
    fn unscoped_sessions_survive_store_reopen() {
        // Regression: `from_connection` used to run
        // `DELETE FROM sessions WHERE workspace_id IS NULL`, silently dropping
        // unscoped sessions on the next app restart.
        use tempfile::TempDir;
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("sessions.sqlite3");

        let store =
            SessionStore::from_connection(rusqlite::Connection::open(&db_path).unwrap()).unwrap();
        let unscoped = store
            .create_unscoped_session_for_test("Unscoped", "openai", "gpt-4")
            .unwrap();
        let scoped = store
            .create_session("Scoped", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        drop(store);

        let reopened =
            SessionStore::from_connection(rusqlite::Connection::open(&db_path).unwrap()).unwrap();
        assert!(
            reopened.get_session(&unscoped.id).unwrap().is_some(),
            "unscoped session must survive reopening the store"
        );
        assert!(
            reopened.get_session(&scoped.id).unwrap().is_some(),
            "scoped session must survive reopening the store"
        );
        assert_eq!(
            reopened
                .get_session(&unscoped.id)
                .unwrap()
                .unwrap()
                .workspace_id,
            None
        );
    }

    #[test]
    fn delete_session_removes_record() {
        let store = test_store();
        let s = store
            .create_session("To Delete", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        store.delete_session(&s.id).unwrap();
        assert!(store.get_session(&s.id).unwrap().is_none());
    }

    #[test]
    fn verification_claims_are_session_scoped_and_rollback_partial_writes() {
        let store = test_store();
        let new_session = || {
            store
                .create_session("test", "openai", "model", None)
                .unwrap()
                .id
        };
        let a = new_session();
        let b = new_session();
        store.persist_turn(&b, "[]", None).unwrap();
        let old = store.begin_verification(&a);
        store
            .conn
            .lock()
            .unwrap()
            .execute_batch("PRAGMA query_only = ON")
            .unwrap();
        let current = store.begin_verification(&a);
        store
            .conn
            .lock()
            .unwrap()
            .execute_batch("PRAGMA query_only = OFF")
            .unwrap();
        let archived = store.begin_verification(&b);
        store.archive_session(&b).unwrap();
        store.restore_archived_session(&b).unwrap();
        for ticket in [old, archived] {
            store
                .finish_verification(ticket, |_| panic!("stale job ran"))
                .unwrap();
        }
        store
            .conn
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TEMP TRIGGER reject_second BEFORE INSERT ON session_notes
             WHEN NEW.content = 'second' BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
            )
            .unwrap();
        let err = store
            .finish_verification(current, |_| {
                ["first", "second"]
                    .map(|content| VerificationNoteAction::Create {
                        note_type: "verification_concern".into(),
                        content: content.into(),
                    })
                    .into()
            })
            .unwrap_err();
        assert!(err.to_string().contains("injected failure"));
        assert!(store.list_unresolved_notes(&a).unwrap().is_empty());
    }

    #[test]
    fn delete_session_cascades_notes() {
        let store = test_store();
        let s = store
            .create_session("With Note", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let note = store
            .create_note(&s.id, "verification_concern", "Check this", None)
            .unwrap();

        store.delete_session(&s.id).unwrap();

        assert!(store.note_session_id(&note.id).unwrap().is_none());
    }

    #[test]
    fn archive_session_moves_payload_and_removes_live_record() {
        let store = test_store();
        let s = store
            .create_session("Archive Me", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        store
            .persist_turn(
                &s.id,
                "[{\"role\":\"user\",\"content\":\"hi\"}]",
                Some("[{\"role\":\"user\",\"content\":\"hi\"}]"),
            )
            .unwrap();

        let archived = store.archive_session(&s.id).unwrap();

        assert_eq!(archived.id, s.id);
        assert_eq!(archived.workspace_id.as_deref(), Some("ws1"));
        assert!(store.get_session(&s.id).unwrap().is_none());

        let archived_detail = store.get_archived_session(&s.id).unwrap().unwrap();
        assert_eq!(
            archived_detail.display_transcript,
            "[{\"role\":\"user\",\"content\":\"hi\"}]"
        );
        assert_eq!(
            archived_detail.model_history,
            Some("[{\"role\":\"user\",\"content\":\"hi\"}]".to_string())
        );
        assert_eq!(store.workspace_session_count("ws1").unwrap(), 0);
    }

    #[test]
    fn archive_rejects_draft_sessions() {
        let store = test_store();
        let s = store
            .create_session("Draft", "openai", "gpt-4", Some("ws1"))
            .unwrap();

        let err = store.archive_session(&s.id).unwrap_err();

        assert!(matches!(err, SessionStoreError::InvalidStatus(_)));
        assert!(store.get_session(&s.id).unwrap().is_some());
    }

    #[test]
    fn list_archived_sessions_filters_workspace() {
        let store = test_store();
        let first = store
            .create_session("First", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let second = store
            .create_session("Second", "openai", "gpt-4", Some("ws2"))
            .unwrap();
        store.update_status(&first.id, "active").unwrap();
        store.update_status(&second.id, "active").unwrap();
        store.archive_session(&first.id).unwrap();
        store.archive_session(&second.id).unwrap();

        let archived = store
            .list_archived_sessions_for_workspace(Some("ws1"))
            .unwrap();

        assert_eq!(archived.len(), 1);
        assert_eq!(archived[0].title, "First");
    }

    #[test]
    fn restore_archived_session_round_trips_notes() {
        let store = test_store();
        let s = store
            .create_session("With Note", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        store
            .persist_turn(
                &s.id,
                "[{\"role\":\"user\"}]",
                Some("[{\"role\":\"user\"}]"),
            )
            .unwrap();
        let note = store
            .create_note(&s.id, "verification_concern", "Check this", None)
            .unwrap();
        store.archive_session(&s.id).unwrap();

        assert!(store.note_session_id(&note.id).unwrap().is_none());

        let restored = store.restore_archived_session(&s.id).unwrap();

        assert_eq!(restored.id, s.id);
        assert!(store.get_archived_session(&s.id).unwrap().is_none());
        assert!(store.get_session(&s.id).unwrap().is_some());
        assert_eq!(
            store.note_session_id(&note.id).unwrap().as_deref(),
            Some(s.id.as_str())
        );
    }

    #[test]
    fn delete_archived_session_removes_archive_record() {
        let store = test_store();
        let s = store
            .create_session("Archive Me", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        store.update_status(&s.id, "active").unwrap();
        store.archive_session(&s.id).unwrap();

        store.delete_archived_session(&s.id).unwrap();

        assert!(store.get_archived_session(&s.id).unwrap().is_none());
    }

    #[test]
    fn archive_policy_defaults_and_workspace_overrides() {
        let store = test_store();

        let default_policy = store.get_archive_policy(Some("ws1")).unwrap();
        assert_eq!(default_policy.retention_days, 90);
        assert_eq!(default_policy.auto_archive_hours, 168);
        assert!(!default_policy.uses_workspace_override);

        store.set_archive_policy(None, 30, 24).unwrap();
        let global_policy = store.get_archive_policy(Some("ws1")).unwrap();
        assert_eq!(global_policy.retention_days, 30);
        assert_eq!(global_policy.auto_archive_hours, 24);
        assert!(!global_policy.uses_workspace_override);

        store.set_archive_policy(Some("ws1"), 7, 1).unwrap();
        let scoped_policy = store.get_archive_policy(Some("ws1")).unwrap();
        assert_eq!(scoped_policy.retention_days, 7);
        assert_eq!(scoped_policy.auto_archive_hours, 1);
        assert!(scoped_policy.uses_workspace_override);

        let cleared = store.clear_workspace_archive_policy("ws1").unwrap();
        assert_eq!(cleared.retention_days, 30);
        assert!(!cleared.uses_workspace_override);
    }

    #[test]
    fn default_policy_keeps_recent_sessions_and_auto_archives_after_seven_days() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("sessions.sqlite3");
        let store = SessionStore::from_connection(Connection::open(&db_path).unwrap()).unwrap();
        let recent = store
            .create_session("Recent chat", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let stale = store
            .create_session("Stale chat", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let transcript = r#"[{"role":"user","content":"Keep this conversation"}]"#;
        let history = r#"[{"role":"user","content":"Prior context"}]"#;
        store
            .persist_turn(&recent.id, transcript, Some(history))
            .unwrap();
        store
            .persist_turn(&stale.id, transcript, Some(history))
            .unwrap();
        set_session_updated_at(&store, &recent.id, "-6 days");
        set_session_updated_at(&store, &stale.id, "-8 days");
        drop(store);

        let reopened = SessionStore::from_connection(Connection::open(&db_path).unwrap()).unwrap();
        reopened.clean_stale_drafts(&HashSet::new()).unwrap();
        let maintenance = reopened
            .run_archive_maintenance(Some("ws1"), &HashSet::new())
            .unwrap();

        assert_eq!(maintenance.archived_count, 1);
        let listed = reopened.list_sessions_for_workspace(Some("ws1")).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, recent.id);
        let detail = reopened.get_session(&recent.id).unwrap().unwrap();
        assert_eq!(detail.display_transcript, transcript);
        assert_eq!(detail.model_history.as_deref(), Some(history));

        let archived = reopened.get_archived_session(&stale.id).unwrap().unwrap();
        assert_eq!(archived.display_transcript, transcript);
        assert_eq!(archived.model_history.as_deref(), Some(history));
    }

    #[test]
    fn restore_archived_session_refreshes_updated_at_and_survives_maintenance() {
        let store = test_store();
        let stale = store
            .create_session("Old chat", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        store.persist_turn(&stale.id, "[]", None).unwrap();
        set_session_updated_at(&store, &stale.id, "-8 days");

        let archived = store
            .run_archive_maintenance(Some("ws1"), &HashSet::new())
            .unwrap();
        assert_eq!(archived.archived_count, 1);
        assert!(store.get_archived_session(&stale.id).unwrap().is_some());

        let restored = store.restore_archived_session(&stale.id).unwrap();
        assert_eq!(restored.id, stale.id);

        let after_restore = store
            .run_archive_maintenance(Some("ws1"), &HashSet::new())
            .unwrap();
        assert_eq!(after_restore.archived_count, 0);
        assert!(store.get_session(&stale.id).unwrap().is_some());
        assert!(store.get_archived_session(&stale.id).unwrap().is_none());
    }

    #[test]
    fn auto_archive_stale_sessions_for_workspaces_respects_policies_and_in_flight() {
        let store = test_store();
        store.set_archive_policy(Some("ws2"), 90, 0).unwrap();

        let ws1_stale = store
            .create_session("ws1 stale", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let ws1_recent = store
            .create_session("ws1 recent", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let ws1_in_flight = store
            .create_session("ws1 streaming", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let ws2_disabled = store
            .create_session("ws2 disabled", "openai", "gpt-4", Some("ws2"))
            .unwrap();
        let unscoped_stale = store
            .create_unscoped_session_for_test("unscoped stale", "openai", "gpt-4")
            .unwrap();
        let ws3_expired_archive = store
            .create_session("ws3 archived", "openai", "gpt-4", Some("ws3"))
            .unwrap();

        for id in [
            &ws1_stale.id,
            &ws1_recent.id,
            &ws1_in_flight.id,
            &ws2_disabled.id,
            &unscoped_stale.id,
            &ws3_expired_archive.id,
        ] {
            store.persist_turn(id, "[]", None).unwrap();
        }
        set_session_updated_at(&store, &ws1_stale.id, "-8 days");
        set_session_updated_at(&store, &ws1_recent.id, "-6 days");
        set_session_updated_at(&store, &ws1_in_flight.id, "-8 days");
        set_session_updated_at(&store, &ws2_disabled.id, "-10 days");
        set_session_updated_at(&store, &unscoped_stale.id, "-8 days");

        store.archive_session(&ws3_expired_archive.id).unwrap();
        set_archived_at(&store, &ws3_expired_archive.id, "-120 days");

        let in_flight = HashSet::from([ws1_in_flight.id.clone()]);
        let archived_count = store
            .auto_archive_stale_sessions_for_workspaces(
                &[None, Some("ws1"), Some("ws1"), Some("ws2"), Some("ws3")],
                &in_flight,
            )
            .unwrap();

        assert_eq!(archived_count, 2);
        assert!(store.get_archived_session(&ws1_stale.id).unwrap().is_some());
        assert!(store
            .get_archived_session(&unscoped_stale.id)
            .unwrap()
            .is_some());
        assert!(store.get_session(&ws1_recent.id).unwrap().is_some());
        assert!(store.get_session(&ws1_in_flight.id).unwrap().is_some());
        assert!(store.get_session(&ws2_disabled.id).unwrap().is_some());
        // Non-destructive sweep must not delete expired archived rows.
        assert!(store
            .get_archived_session(&ws3_expired_archive.id)
            .unwrap()
            .is_some());
    }

    #[test]
    fn auto_archive_isolates_workspace_failures_and_processes_later_workspaces() {
        let store = test_store();
        // A row that can never archive: an archived row with the same id
        // already exists, so the archive insert violates the primary key on
        // every sweep.
        let poisoned = store
            .create_session("ws1 poisoned", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let ws1_archivable = store
            .create_session("ws1 archivable", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let ws2_stale = store
            .create_session("ws2 stale", "openai", "gpt-4", Some("ws2"))
            .unwrap();
        for id in [&poisoned.id, &ws1_archivable.id, &ws2_stale.id] {
            store.persist_turn(id, "[]", None).unwrap();
        }
        store.archive_session(&poisoned.id).unwrap();
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO sessions (id, title, provider, model, status, workspace_id)
                 VALUES (?1, 'ws1 poisoned', 'openai', 'gpt-4', 'active', 'ws1')",
                params![poisoned.id],
            )
            .unwrap();
        }
        for id in [&poisoned.id, &ws1_archivable.id, &ws2_stale.id] {
            set_session_updated_at(&store, id, "-8 days");
        }

        let archived_count = store
            .auto_archive_stale_sessions_for_workspaces(
                &[Some("ws1"), Some("ws2")],
                &HashSet::new(),
            )
            .unwrap();

        assert_eq!(archived_count, 2);
        // The persistently failing row stays live and keeps its archived copy.
        assert!(store.get_session(&poisoned.id).unwrap().is_some());
        assert!(store.get_archived_session(&poisoned.id).unwrap().is_some());
        // Rows in the same workspace and in later workspaces still archive.
        assert!(store
            .get_archived_session(&ws1_archivable.id)
            .unwrap()
            .is_some());
        assert!(store.get_archived_session(&ws2_stale.id).unwrap().is_some());

        // A repeated sweep hits the same failure but still does not fail the run.
        let next_count = store
            .auto_archive_stale_sessions_for_workspaces(
                &[Some("ws1"), Some("ws2")],
                &HashSet::new(),
            )
            .unwrap();
        assert_eq!(next_count, 0);
        assert!(store.get_session(&poisoned.id).unwrap().is_some());
    }

    #[test]
    fn archive_maintenance_archives_old_live_and_deletes_expired_archives() {
        let store = test_store();
        store.set_archive_policy(Some("ws1"), 7, 1).unwrap();
        let old = store
            .create_session("Old", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let recent = store
            .create_session("Recent", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        store.update_status(&old.id, "active").unwrap();
        store.update_status(&recent.id, "active").unwrap();
        set_session_updated_at(&store, &old.id, "-2 hours");

        let result = store
            .run_archive_maintenance(Some("ws1"), &HashSet::new())
            .unwrap();

        assert_eq!(result.archived_count, 1);
        assert_eq!(result.deleted_count, 0);
        assert!(store.get_archived_session(&old.id).unwrap().is_some());
        assert!(store.get_session(&recent.id).unwrap().is_some());

        set_archived_at(&store, &old.id, "-8 days");
        let stats = store.archive_stats(Some("ws1")).unwrap();
        assert_eq!(stats.archived_count, 1);
        assert_eq!(stats.expired_count, 1);

        let cleanup = store
            .run_archive_maintenance(Some("ws1"), &HashSet::new())
            .unwrap();
        assert_eq!(cleanup.deleted_count, 1);
        assert!(store.get_archived_session(&old.id).unwrap().is_none());
    }

    #[test]
    fn archive_maintenance_skips_excluded_in_flight_ids() {
        let store = test_store();
        store.set_archive_policy(Some("ws1"), 7, 1).unwrap();
        let in_flight_session = store
            .create_session("Streaming", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let idle = store
            .create_session("Idle", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        store
            .update_status(&in_flight_session.id, "active")
            .unwrap();
        store.update_status(&idle.id, "active").unwrap();
        set_session_updated_at(&store, &in_flight_session.id, "-2 hours");
        set_session_updated_at(&store, &idle.id, "-2 hours");

        let in_flight = HashSet::from([in_flight_session.id.clone()]);
        let result = store
            .run_archive_maintenance(Some("ws1"), &in_flight)
            .unwrap();

        assert_eq!(result.archived_count, 1);
        assert!(store.get_session(&in_flight_session.id).unwrap().is_some());
        assert!(store.get_archived_session(&idle.id).unwrap().is_some());

        // Once the turn finishes the session is no longer excluded; the next
        // maintenance pass archives it normally.
        let next_pass = store
            .run_archive_maintenance(Some("ws1"), &HashSet::new())
            .unwrap();
        assert_eq!(next_pass.archived_count, 1);
        assert!(store
            .get_archived_session(&in_flight_session.id)
            .unwrap()
            .is_some());
    }

    #[test]
    fn clean_stale_drafts_skips_excluded_in_flight_ids() {
        let store = test_store();
        let in_flight_draft = store
            .create_session("Streaming Draft", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let stale_draft = store
            .create_session("Stale Draft", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        set_session_updated_at(&store, &in_flight_draft.id, "-2 hours");
        set_session_updated_at(&store, &stale_draft.id, "-2 hours");

        let in_flight = HashSet::from([in_flight_draft.id.clone()]);
        let deleted = store.clean_stale_drafts(&in_flight).unwrap();

        assert_eq!(deleted, 1);
        assert!(store.get_session(&in_flight_draft.id).unwrap().is_some());
        assert!(store.get_session(&stale_draft.id).unwrap().is_none());

        // A later sweep with nothing in flight removes the survivor.
        assert_eq!(store.clean_stale_drafts(&HashSet::new()).unwrap(), 1);
        assert!(store.get_session(&in_flight_draft.id).unwrap().is_none());
    }

    #[test]
    fn archive_sessions_older_than_hours_excludes_ids() {
        let store = test_store();
        let in_flight_session = store
            .create_session("Streaming", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let idle = store
            .create_session("Idle", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        store
            .update_status(&in_flight_session.id, "active")
            .unwrap();
        store.update_status(&idle.id, "active").unwrap();
        set_session_updated_at(&store, &in_flight_session.id, "-2 hours");
        set_session_updated_at(&store, &idle.id, "-2 hours");

        let in_flight = HashSet::from([in_flight_session.id.clone()]);
        let outcome = store
            .archive_sessions_older_than_hours(Some("ws1"), 1, &in_flight)
            .unwrap();

        assert_eq!(outcome.archived.len(), 1);
        assert_eq!(outcome.archived[0].id, idle.id);
        assert!(outcome.failed.is_empty());
        assert!(store.get_session(&in_flight_session.id).unwrap().is_some());
    }

    #[test]
    fn bulk_restore_and_delete_archived_sessions() {
        let store = test_store();
        let first = store
            .create_session("First", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let second = store
            .create_session("Second", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        store.update_status(&first.id, "active").unwrap();
        store.update_status(&second.id, "active").unwrap();
        let archived = store.archive_sessions_by_ids(&[first.id.clone(), second.id.clone()]);
        assert_eq!(archived.archived.len(), 2);
        assert!(archived.failed.is_empty());

        let restored = store.restore_archived_sessions_by_ids(std::slice::from_ref(&first.id));
        assert_eq!(restored.restored.len(), 1);
        assert!(restored.failed.is_empty());
        assert!(store.get_session(&first.id).unwrap().is_some());

        let deleted = store.delete_archived_sessions_by_ids(std::slice::from_ref(&second.id));
        assert_eq!(deleted.deleted_count, 1);
        assert!(deleted.failed.is_empty());
        assert!(store.get_archived_session(&second.id).unwrap().is_none());
    }

    #[test]
    fn bulk_archive_processes_items_after_a_failure() {
        let store = test_store();
        let first = store
            .create_session("First", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let draft = store
            .create_session("Draft", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let last = store
            .create_session("Last", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        store.update_status(&first.id, "active").unwrap();
        store.update_status(&last.id, "active").unwrap();

        let result =
            store.archive_sessions_by_ids(&[first.id.clone(), draft.id.clone(), last.id.clone()]);

        assert_eq!(result.archived.len(), 2);
        assert_eq!(
            result.failed,
            vec![SessionBatchFailure {
                id: draft.id.clone(),
                reason: "session is a draft".to_string(),
            }]
        );
        assert!(store.get_archived_session(&first.id).unwrap().is_some());
        assert!(store.get_session(&draft.id).unwrap().is_some());
        assert!(store.get_archived_session(&last.id).unwrap().is_some());
    }

    #[test]
    fn bulk_restore_processes_items_after_a_failure() {
        let store = test_store();
        let first = store
            .create_session("First", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let last = store
            .create_session("Last", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        store.update_status(&first.id, "active").unwrap();
        store.update_status(&last.id, "active").unwrap();
        store.archive_session(&first.id).unwrap();
        store.archive_session(&last.id).unwrap();

        let result = store.restore_archived_sessions_by_ids(&[
            first.id.clone(),
            "missing".to_string(),
            last.id.clone(),
        ]);

        assert_eq!(result.restored.len(), 2);
        assert_eq!(
            result.failed,
            vec![SessionBatchFailure {
                id: "missing".to_string(),
                reason: "archived session not found".to_string(),
            }]
        );
        assert!(store.get_session(&first.id).unwrap().is_some());
        assert!(store.get_session(&last.id).unwrap().is_some());
    }

    #[test]
    fn bulk_delete_processes_items_after_a_failure() {
        let store = test_store();
        let first = store
            .create_session("First", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        let last = store
            .create_session("Last", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        store.update_status(&first.id, "active").unwrap();
        store.update_status(&last.id, "active").unwrap();
        store.archive_session(&first.id).unwrap();
        store.archive_session(&last.id).unwrap();

        let result = store.delete_archived_sessions_by_ids(&[
            first.id.clone(),
            "missing".to_string(),
            last.id.clone(),
        ]);

        assert_eq!(result.deleted_count, 2);
        assert_eq!(
            result.failed,
            vec![SessionBatchFailure {
                id: "missing".to_string(),
                reason: "archived session not found".to_string(),
            }]
        );
        assert!(store.get_archived_session(&first.id).unwrap().is_none());
        assert!(store.get_archived_session(&last.id).unwrap().is_none());
    }

    #[test]
    fn export_import_archived_sessions_round_trips_notes() {
        let store = test_store();
        let s = store
            .create_session_with_selection(
                "Portable",
                "openai",
                "gpt-5.2",
                Some("reasoning-high"),
                Some("ws1"),
                None,
            )
            .unwrap();
        store
            .persist_turn(
                &s.id,
                "[{\"role\":\"user\"}]",
                Some("[{\"role\":\"user\"}]"),
            )
            .unwrap();
        let note = store
            .create_note(&s.id, "verification_concern", "Check this", None)
            .unwrap();
        store.archive_session(&s.id).unwrap();

        let export = store
            .export_archived_sessions(std::slice::from_ref(&s.id))
            .unwrap();
        store.delete_archived_session(&s.id).unwrap();
        let imported = store
            .import_archived_sessions(&export, Some("ws2"))
            .unwrap();

        assert_eq!(imported.len(), 1);
        assert_eq!(imported[0].workspace_id.as_deref(), Some("ws2"));
        assert_eq!(imported[0].variant.as_deref(), Some("reasoning-high"));
        assert!(
            export.contains("model_history"),
            "export must carry model_history so continuation survives import"
        );
        let restored = store.restore_archived_session(&s.id).unwrap();
        assert_eq!(restored.workspace_id.as_deref(), Some("ws2"));
        assert_eq!(restored.variant.as_deref(), Some("reasoning-high"));
        assert_eq!(
            store.note_session_id(&note.id).unwrap().as_deref(),
            Some(s.id.as_str())
        );
    }

    #[test]
    fn import_archived_sessions_ignores_payload_workspace_id_when_unscoped() {
        let store = test_store();
        let s = store
            .create_session("Scoped", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        store
            .persist_turn(&s.id, "[{\"role\":\"user\"}]", None)
            .unwrap();
        store.archive_session(&s.id).unwrap();

        let export = store
            .export_archived_sessions(std::slice::from_ref(&s.id))
            .unwrap();
        store.delete_archived_session(&s.id).unwrap();

        let imported = store.import_archived_sessions(&export, None).unwrap();
        assert_eq!(imported.len(), 1);
        assert_eq!(imported[0].workspace_id, None);
        assert!(store
            .list_archived_sessions_for_workspace(Some("ws1"))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn import_archived_sessions_rejects_cross_workspace_id_collision_without_deleting_notes() {
        let store = test_store();
        let s = store
            .create_session("Protected", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        store
            .persist_turn(&s.id, "[{\"role\":\"user\"}]", None)
            .unwrap();
        let note = store
            .create_note(&s.id, "verification_concern", "Keep intact", None)
            .unwrap();
        store.archive_session(&s.id).unwrap();

        let export = store
            .export_archived_sessions(std::slice::from_ref(&s.id))
            .unwrap();

        let err = store
            .import_archived_sessions(&export, Some("ws2"))
            .unwrap_err();
        assert!(matches!(err, SessionStoreError::InvalidStatus(_)));

        let existing = store.get_archived_session_record(&s.id).unwrap().unwrap();
        assert_eq!(existing.workspace_id.as_deref(), Some("ws1"));
        let notes = store.list_archived_notes_for_export(&s.id).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].id, note.id);
        assert_eq!(notes[0].content, "Keep intact");
    }

    #[test]
    fn import_archived_sessions_allows_same_workspace_reimport() {
        let store = test_store();
        let s = store
            .create_session("Idempotent", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        store
            .persist_turn(&s.id, "[{\"role\":\"user\"}]", None)
            .unwrap();
        let note = store
            .create_note(&s.id, "verification_concern", "Preserved", None)
            .unwrap();
        store.archive_session(&s.id).unwrap();

        let export = store
            .export_archived_sessions(std::slice::from_ref(&s.id))
            .unwrap();

        let reimported = store
            .import_archived_sessions(&export, Some("ws1"))
            .unwrap();
        assert_eq!(reimported.len(), 1);
        assert_eq!(reimported[0].id, s.id);
        assert_eq!(reimported[0].workspace_id.as_deref(), Some("ws1"));
        let notes = store.list_archived_notes_for_export(&s.id).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].id, note.id);
    }

    #[test]
    fn persist_turn_stores_transcript_and_history() {
        let store = test_store();
        let s = store
            .create_session("Turn Test", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        store
            .persist_turn(
                &s.id,
                "[{\"role\":\"user\"}]",
                Some("[{\"role\":\"user\"}]"),
            )
            .unwrap();

        let detail = store.get_session(&s.id).unwrap().unwrap();
        assert_eq!(detail.display_transcript, "[{\"role\":\"user\"}]");
        assert_eq!(
            detail.model_history,
            Some("[{\"role\":\"user\"}]".to_string())
        );
        assert_eq!(detail.status, "active");
    }

    #[test]
    fn session_agent_round_trips_and_clears() {
        let store = test_store();
        let s = store
            .create_session("Agent", "openai", "gpt-4", Some("ws1"))
            .unwrap();

        assert_eq!(store.get_session_agent(&s.id).unwrap(), None);
        store.set_session_agent(&s.id, Some("bug-bounty")).unwrap();
        assert_eq!(
            store.get_session_agent(&s.id).unwrap(),
            Some("bug-bounty".to_string())
        );
        store.set_session_agent(&s.id, Some("review")).unwrap();
        assert_eq!(
            store.get_session_agent(&s.id).unwrap(),
            Some("review".to_string())
        );
        store.set_session_agent(&s.id, None).unwrap();
        assert_eq!(store.get_session_agent(&s.id).unwrap(), None);
    }

    #[test]
    fn agent_id_surfaces_in_record_detail_and_list() {
        let store = test_store();
        let s = store
            .create_session_with_selection(
                "Agent",
                "openai",
                "gpt-4",
                None,
                Some("ws1"),
                Some("bug-bounty"),
            )
            .unwrap();
        assert_eq!(s.agent_id.as_deref(), Some("bug-bounty"));
        store.update_status(&s.id, "active").unwrap();

        let detail = store.get_session(&s.id).unwrap().unwrap();
        assert_eq!(detail.agent_id.as_deref(), Some("bug-bounty"));

        let listed = store.list_sessions_for_workspace(Some("ws1")).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].agent_id.as_deref(), Some("bug-bounty"));
    }

    #[test]
    fn agent_id_copies_on_fork_and_survives_archive_restore() {
        let store = test_store();
        let s = store
            .create_session("Agent", "openai", "gpt-4", Some("ws1"))
            .unwrap();
        store.set_session_agent(&s.id, Some("bug-bounty")).unwrap();
        store
            .persist_turn(&s.id, "[{\"role\":\"user\"}]", Some("[1]"))
            .unwrap();

        let fork = store
            .fork_session(&s.id, "[{\"role\":\"user\"}]", "[1]")
            .unwrap();
        assert_eq!(fork.agent_id.as_deref(), Some("bug-bounty"));

        store.archive_session(&s.id).unwrap();
        assert!(store.get_session(&s.id).unwrap().is_none());

        let restored = store.restore_archived_session(&s.id).unwrap();
        assert_eq!(restored.agent_id.as_deref(), Some("bug-bounty"));
        assert_eq!(
            store.get_session_agent(&s.id).unwrap(),
            Some("bug-bounty".to_string())
        );
    }

    #[test]
    fn model_history_round_trips_into_rig_messages() {
        use rig::completion::message::Message;

        let store = test_store();
        let s = store
            .create_session("Round Trip", "openai", "gpt-4", Some("ws1"))
            .unwrap();

        let original: Vec<Message> = vec![Message::user("hi"), Message::assistant("hello back")];
        let history_json = serde_json::to_string(&original).unwrap();
        store
            .persist_turn(&s.id, "[]", Some(&history_json))
            .unwrap();

        let detail = store.get_session(&s.id).unwrap().unwrap();
        let restored: Vec<Message> = serde_json::from_str(
            detail
                .model_history
                .as_deref()
                .expect("model_history stored"),
        )
        .expect("model_history must deserialize into Vec<Message>");

        assert_eq!(restored, original);
    }

    #[test]
    fn acp_session_id_persists_through_turns_archive_restore_export_and_import() {
        let store = test_store();
        let s = store
            .create_session("Droid", "factory_droid", "claude-opus-5-5", Some("ws1"))
            .unwrap();
        store
            .persist_turn_with_acp(
                &s.id,
                r#"[{"role":"user","content":"hi"},{"role":"assistant","content":"yo","blocks":[]}]"#,
                None,
                Some("acp-sess-123"),
            )
            .unwrap();

        let detail = store.get_session(&s.id).unwrap().unwrap();
        assert_eq!(detail.acp_session_id.as_deref(), Some("acp-sess-123"));
        assert!(detail.model_history.is_none());

        store.archive_session(&s.id).unwrap();
        let archived = store.get_archived_session(&s.id).unwrap().unwrap();
        assert_eq!(archived.acp_session_id.as_deref(), Some("acp-sess-123"));

        let exported = store
            .export_archived_sessions(std::slice::from_ref(&s.id))
            .unwrap();
        store.delete_archived_session(&s.id).unwrap();
        store
            .import_archived_sessions(&exported, Some("ws1"))
            .unwrap();
        store.restore_archived_session(&s.id).unwrap();

        let restored_detail = store.get_session(&s.id).unwrap().unwrap();
        assert_eq!(
            restored_detail.acp_session_id.as_deref(),
            Some("acp-sess-123")
        );
    }

    #[test]
    fn update_model_selection_rejects_cross_backend_switch_after_turns_exist() {
        let store = test_store();
        let s = store
            .create_session("Switch Guard", "factory_droid", "auto", None)
            .unwrap();

        // Draft sessions without turns can still switch backends freely.
        store
            .update_model_selection(&s.id, "openai", "gpt-5.2", None)
            .unwrap();
        store
            .update_model_selection(&s.id, "factory_droid", "claude-opus-5-5", None)
            .unwrap();

        store
            .persist_turn_with_acp(
                &s.id,
                r#"[{"role":"user","content":"hi"},{"role":"assistant","content":"ok","blocks":[]}]"#,
                None,
                Some("acp-1"),
            )
            .unwrap();

        let err = store
            .update_model_selection(&s.id, "openai", "gpt-5.2", None)
            .unwrap_err();
        assert!(err.to_string().contains("ACP"));

        // External ACP session ids are backend-specific, so Factory -> Devin is
        // also rejected after turns exist.
        let err = store
            .update_model_selection(&s.id, "devin", "swe-2-1-medium", None)
            .unwrap_err();
        assert!(err.to_string().contains("ACP"));

        // Switching models within Factory Droid ACP remains allowed.
        store
            .update_model_selection(
                &s.id,
                "factory_droid",
                "claude-sonnet-5",
                Some("reasoning-high"),
            )
            .unwrap();
    }

    #[test]
    fn fork_session_only_sets_acp_backend_when_acp_session_id_is_present() {
        let store = test_store();

        let openai = store
            .create_session("OpenAI chat", "openai", "gpt-5.2", Some("ws1"))
            .unwrap();
        store
            .persist_turn(
                &openai.id,
                r#"[{"role":"user","content":"hi"}]"#,
                Some("[1]"),
            )
            .unwrap();
        let openai_fork = store
            .fork_session(&openai.id, r#"[{"role":"user","content":"hi"}]"#, "[1]")
            .unwrap();
        assert_eq!(openai_fork.acp_session_id, None);
        assert_eq!(openai_fork.acp_backend, None);

        let devin = store
            .create_session("Devin chat", "devin", "adaptive", Some("ws1"))
            .unwrap();
        store
            .persist_turn_with_acp(
                &devin.id,
                r#"[{"role":"user","content":"hi"}]"#,
                None,
                Some("devin-1"),
            )
            .unwrap();
        let devin_fork_without_id = store
            .fork_session_with_acp(&devin.id, r#"[{"role":"user","content":"hi"}]"#, None, None)
            .unwrap();
        assert_eq!(devin_fork_without_id.acp_session_id, None);
        assert_eq!(devin_fork_without_id.acp_backend, None);

        let devin_fork_with_id = store
            .fork_session_with_acp(
                &devin.id,
                r#"[{"role":"user","content":"hi"}]"#,
                None,
                Some("devin-fork-1"),
            )
            .unwrap();
        assert_eq!(
            devin_fork_with_id.acp_session_id.as_deref(),
            Some("devin-fork-1")
        );
        assert_eq!(devin_fork_with_id.acp_backend.as_deref(), Some("devin"));
        assert_eq!(
            devin_fork_with_id.acp_session_id_for_backend("devin"),
            Some("devin-fork-1")
        );
        assert_eq!(
            devin_fork_with_id.acp_session_id_for_backend("factory_droid"),
            None
        );
    }

    #[test]
    fn acp_session_id_for_backend_falls_back_to_provider_for_legacy_rows() {
        let store = test_store();
        let droid = store
            .create_session("Legacy Droid", "factory_droid", "auto", Some("ws1"))
            .unwrap();
        let mut detail = store.get_session(&droid.id).unwrap().unwrap();
        detail.acp_session_id = Some("legacy-1".to_string());
        detail.acp_backend = None;
        assert_eq!(
            detail.acp_session_id_for_backend("factory_droid"),
            Some("legacy-1")
        );
        assert_eq!(detail.acp_session_id_for_backend("devin"), None);
    }

    #[test]
    fn ensure_session_schema_columns_migrates_legacy_tables_without_acp_column() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (
                id TEXT PRIMARY KEY NOT NULL,
                title TEXT NOT NULL,
                provider TEXT NOT NULL,
                model TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'draft',
                workspace_id TEXT,
                display_transcript TEXT NOT NULL DEFAULT '[]',
                model_history TEXT,
                created_at TEXT NOT NULL DEFAULT (datetime('now')),
                updated_at TEXT NOT NULL DEFAULT (datetime('now'))
            );
            CREATE TABLE archived_sessions (
                id TEXT PRIMARY KEY NOT NULL,
                title TEXT NOT NULL,
                provider TEXT NOT NULL,
                model TEXT NOT NULL,
                status TEXT NOT NULL,
                workspace_id TEXT,
                display_transcript TEXT NOT NULL DEFAULT '[]',
                model_history TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                archived_at TEXT NOT NULL DEFAULT (datetime('now')),
                deleted_at TEXT
            );",
        )
        .unwrap();

        ensure_session_schema_columns(&conn).unwrap();

        let has_col = |table: &str| {
            let mut stmt = conn
                .prepare(&format!("PRAGMA table_info({table})"))
                .unwrap();
            let exists = stmt
                .query_map(params![], |row| row.get::<_, String>(1))
                .unwrap()
                .filter_map(Result::ok)
                .any(|name| name == "acp_session_id");
            exists
        };
        assert!(has_col("sessions"));
        assert!(has_col("archived_sessions"));
    }
}
