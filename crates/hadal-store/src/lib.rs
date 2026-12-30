//! SQLite persistence: sessions, messages, memory (FTS5), device tokens, KV.
//!
//! All database work runs on `spawn_blocking`; the async runtime never holds a
//! SQLite mutex across an await point.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

use hadal_core::error::{HadalError, Result};
use hadal_core::memory::{MemoryAccess, MemoryHit};
use hadal_core::model::{ChatMessage, Role, ToolCall, Usage};
use hadal_core::store::{ConversationStore, Schedule, SearchHit, Session, ToolAudit, Turn};

pub struct SqliteStore {
    conn: Arc<Mutex<Connection>>,
    fts: bool,
}

/// Errors inside a blocking database closure. Both SQLite and JSON errors
/// convert automatically so `?` stays readable; the boundary maps to HadalError.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Db(#[from] rusqlite::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

type DbResult<T> = std::result::Result<T, StoreError>;

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct StoreStats {
    pub sessions: u64,
    pub messages: u64,
    pub memories: u64,
    pub devices: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)
            .map_err(|e| HadalError::Store(format!("open {}: {e}", path.display())))?;
        conn.pragma_update(None, "journal_mode", "WAL").ok();
        conn.pragma_update(None, "synchronous", "NORMAL").ok();
        conn.pragma_update(None, "foreign_keys", "ON").ok();
        conn.busy_timeout(std::time::Duration::from_secs(5)).ok();
        let mut store = Self {
            conn: Arc::new(Mutex::new(conn)),
            fts: true,
        };
        store.migrate()?;
        Ok(store)
    }

    pub fn open_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()
            .map_err(|e| HadalError::Store(format!("open memory db: {e}")))?;
        let mut store = Self {
            conn: Arc::new(Mutex::new(conn)),
            fts: true,
        };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&mut self) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| HadalError::Store("db lock".into()))?;
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                provider TEXT NOT NULL,
                model TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                summary TEXT,
                total_input_tokens INTEGER NOT NULL DEFAULT 0,
                total_output_tokens INTEGER NOT NULL DEFAULT 0,
                system_extra TEXT NOT NULL DEFAULT '',
                allowed_tools TEXT NOT NULL DEFAULT '[]',
                effort TEXT NOT NULL DEFAULT 'auto',
                directory TEXT NOT NULL DEFAULT ''
            );
            CREATE TABLE IF NOT EXISTS messages (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                id TEXT NOT NULL UNIQUE,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                tool_calls TEXT NOT NULL DEFAULT '[]',
                tool_call_id TEXT,
                name TEXT,
                attachments TEXT NOT NULL DEFAULT '[]',
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_messages_session ON messages(session_id, seq);
            CREATE TABLE IF NOT EXISTS memories (
                id TEXT PRIMARY KEY,
                content TEXT NOT NULL,
                tags TEXT NOT NULL DEFAULT '[]',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS devices (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                token_hash TEXT NOT NULL UNIQUE,
                created_at TEXT NOT NULL,
                last_seen_at TEXT
            );
            CREATE TABLE IF NOT EXISTS kv (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS turns (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                text TEXT NOT NULL,
                status TEXT NOT NULL,
                idempotency_key TEXT,
                created_at TEXT NOT NULL,
                started_at TEXT,
                finished_at TEXT,
                error TEXT
            );
            CREATE UNIQUE INDEX IF NOT EXISTS idx_turns_idem
                ON turns(session_id, idempotency_key)
                WHERE idempotency_key IS NOT NULL;
            CREATE TABLE IF NOT EXISTS plugins (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                command TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                created_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS tool_audit (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                turn_id TEXT NOT NULL,
                call_id TEXT NOT NULL,
                tool TEXT NOT NULL,
                decision TEXT NOT NULL,
                ok INTEGER NOT NULL,
                duration_ms INTEGER NOT NULL,
                arguments TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_tool_audit_session
                ON tool_audit(session_id, created_at);
            CREATE TABLE IF NOT EXISTS schedules (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                prompt TEXT NOT NULL,
                every_secs INTEGER NOT NULL,
                bot_id TEXT,
                session_id TEXT,
                enabled INTEGER NOT NULL DEFAULT 1,
                next_run_at TEXT NOT NULL,
                last_run_at TEXT,
                last_status TEXT,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_schedules_due
                ON schedules(enabled, next_run_at);
            "#,
        )
        .map_err(|e| HadalError::Store(format!("migrate: {e}")))?;

        // Existing databases predate bot sessions; add the column in place.
        let has_system_extra = {
            let mut stmt = conn
                .prepare("PRAGMA table_info(sessions)")
                .map_err(|e| HadalError::Store(format!("sessions schema: {e}")))?;
            let cols = stmt
                .query_map([], |r| r.get::<_, String>(1))
                .map_err(|e| HadalError::Store(format!("sessions schema: {e}")))?;
            cols.filter_map(|c| c.ok()).any(|c| c == "system_extra")
        };
        if !has_system_extra {
            conn.execute(
                "ALTER TABLE sessions ADD COLUMN system_extra TEXT NOT NULL DEFAULT ''",
                [],
            )
            .map_err(|e| HadalError::Store(format!("add sessions.system_extra: {e}")))?;
        }
        let has_allowed_tools = {
            let mut stmt = conn
                .prepare("PRAGMA table_info(sessions)")
                .map_err(|e| HadalError::Store(format!("sessions schema: {e}")))?;
            let cols = stmt
                .query_map([], |r| r.get::<_, String>(1))
                .map_err(|e| HadalError::Store(format!("sessions schema: {e}")))?;
            cols.filter_map(|c| c.ok()).any(|c| c == "allowed_tools")
        };
        if !has_allowed_tools {
            conn.execute(
                "ALTER TABLE sessions ADD COLUMN allowed_tools TEXT NOT NULL DEFAULT '[]'",
                [],
            )
            .map_err(|e| HadalError::Store(format!("add sessions.allowed_tools: {e}")))?;
        }
        let has_effort = {
            let mut stmt = conn
                .prepare("PRAGMA table_info(sessions)")
                .map_err(|e| HadalError::Store(format!("sessions schema: {e}")))?;
            let cols = stmt
                .query_map([], |r| r.get::<_, String>(1))
                .map_err(|e| HadalError::Store(format!("sessions schema: {e}")))?;
            cols.filter_map(|c| c.ok()).any(|c| c == "effort")
        };
        if !has_effort {
            conn.execute(
                "ALTER TABLE sessions ADD COLUMN effort TEXT NOT NULL DEFAULT 'auto'",
                [],
            )
            .map_err(|e| HadalError::Store(format!("add sessions.effort: {e}")))?;
        }
        let has_directory = {
            let mut stmt = conn
                .prepare("PRAGMA table_info(sessions)")
                .map_err(|e| HadalError::Store(format!("sessions schema: {e}")))?;
            let cols = stmt
                .query_map([], |r| r.get::<_, String>(1))
                .map_err(|e| HadalError::Store(format!("sessions schema: {e}")))?;
            cols.filter_map(|c| c.ok()).any(|c| c == "directory")
        };
        if !has_directory {
            conn.execute(
                "ALTER TABLE sessions ADD COLUMN directory TEXT NOT NULL DEFAULT ''",
                [],
            )
            .map_err(|e| HadalError::Store(format!("add sessions.directory: {e}")))?;
        }
        let has_attachments = {
            let mut stmt = conn
                .prepare("PRAGMA table_info(messages)")
                .map_err(|e| HadalError::Store(format!("messages schema: {e}")))?;
            let cols = stmt
                .query_map([], |r| r.get::<_, String>(1))
                .map_err(|e| HadalError::Store(format!("messages schema: {e}")))?;
            cols.filter_map(|c| c.ok()).any(|c| c == "attachments")
        };
        if !has_attachments {
            conn.execute(
                "ALTER TABLE messages ADD COLUMN attachments TEXT NOT NULL DEFAULT '[]'",
                [],
            )
            .map_err(|e| HadalError::Store(format!("add messages.attachments: {e}")))?;
        }
        let has_reasoning = conn
            .prepare("SELECT reasoning FROM messages LIMIT 0")
            .is_ok();
        if !has_reasoning {
            conn.execute("ALTER TABLE messages ADD COLUMN reasoning TEXT", [])
                .map_err(|e| HadalError::Store(format!("add messages.reasoning: {e}")))?;
        }

        let fts = conn
            .execute_batch(
                r#"
                CREATE VIRTUAL TABLE IF NOT EXISTS memories_fts USING fts5(
                    id UNINDEXED, content, tags, tokenize='porter unicode61'
                );
                CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
                    id UNINDEXED, session_id UNINDEXED, content, tokenize='porter unicode61'
                );
                "#,
            )
            .is_ok();
        self.fts = fts;
        if fts {
            // Backfill rows written before FTS existed (no-op on fresh DBs).
            conn.execute(
                "INSERT INTO memories_fts(id, content, tags)
                 SELECT id, content, tags FROM memories
                 WHERE id NOT IN (SELECT id FROM memories_fts)",
                [],
            )
            .ok();
        }
        tracing::debug!(fts = self.fts, "sqlite store migrated");
        Ok(())
    }

    pub fn fts_enabled(&self) -> bool {
        self.fts
    }

    async fn with_conn<T, F>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&mut Connection) -> DbResult<T> + Send + 'static,
        T: Send + 'static,
    {
        let conn = self.conn.clone();
        let out = tokio::task::spawn_blocking(move || {
            let mut guard = conn
                .lock()
                .map_err(|_| HadalError::Store("db lock poisoned".into()))?;
            f(&mut guard).map_err(|e| HadalError::Store(e.to_string()))
        })
        .await
        .map_err(|e| HadalError::Store(format!("join: {e}")))?;
        out
    }

    pub async fn get_kv(&self, key: &str) -> Result<Option<String>> {
        let key = key.to_string();
        self.with_conn(move |c| {
            Ok(
                c.query_row("SELECT value FROM kv WHERE key=?1", params![key], |r| {
                    r.get(0)
                })
                .optional()?,
            )
        })
        .await
    }

    pub async fn set_kv(&self, key: &str, value: &str) -> Result<()> {
        let key = key.to_string();
        let value = value.to_string();
        self.with_conn(move |c| {
            c.execute(
                "INSERT INTO kv(key,value) VALUES(?1,?2)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![key, value],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn stats(&self) -> Result<StoreStats> {
        self.with_conn(|c| {
            let row = c.query_row(
                "SELECT
                    (SELECT COUNT(*) FROM sessions),
                    (SELECT COUNT(*) FROM messages),
                    (SELECT COUNT(*) FROM memories),
                    (SELECT COUNT(*) FROM devices),
                    (SELECT COALESCE(SUM(total_input_tokens),0) FROM sessions),
                    (SELECT COALESCE(SUM(total_output_tokens),0) FROM sessions)",
                [],
                |r| {
                    Ok(StoreStats {
                        sessions: r.get::<_, i64>(0)? as u64,
                        messages: r.get::<_, i64>(1)? as u64,
                        memories: r.get::<_, i64>(2)? as u64,
                        devices: r.get::<_, i64>(3)? as u64,
                        input_tokens: r.get::<_, i64>(4)? as u64,
                        output_tokens: r.get::<_, i64>(5)? as u64,
                    })
                },
            )?;
            Ok(row)
        })
        .await
    }

    pub async fn enqueue_turn(
        &self,
        session: Uuid,
        text: &str,
        idempotency_key: Option<&str>,
    ) -> Result<Turn> {
        let id = Uuid::new_v4();
        let session_s = session.to_string();
        let text = text.to_string();
        let key = idempotency_key.map(str::to_string);
        let key_for_query = key.clone();
        let now = Utc::now();
        self.with_conn(move |c| {
            c.execute(
                "INSERT OR IGNORE INTO turns(id,session_id,text,status,idempotency_key,created_at)
                 VALUES(?1,?2,?3,'queued',?4,?5)",
                params![
                    id.to_string(),
                    session_s,
                    text,
                    key,
                    now.to_rfc3339()
                ],
            )?;
            let turn = if let Some(key) = key_for_query {
                c.query_row(
                    "SELECT id,session_id,text,status,idempotency_key,created_at,started_at,finished_at,error
                     FROM turns WHERE session_id=?1 AND idempotency_key=?2",
                    params![session_s, key],
                    row_to_turn,
                )?
            } else {
                c.query_row(
                    "SELECT id,session_id,text,status,idempotency_key,created_at,started_at,finished_at,error
                     FROM turns WHERE id=?1",
                    params![id.to_string()],
                    row_to_turn,
                )?
            };
            Ok(turn)
        })
        .await
    }

    pub async fn claim_turn(&self, id: Uuid) -> Result<bool> {
        self.with_conn(move |c| {
            let changed = c.execute(
                "UPDATE turns SET status='running', started_at=?2
                 WHERE id=?1 AND status='queued'",
                params![id.to_string(), Utc::now().to_rfc3339()],
            )?;
            Ok(changed == 1)
        })
        .await
    }

    pub async fn finish_turn(&self, id: Uuid, status: &str, error: Option<&str>) -> Result<()> {
        let status = status.to_string();
        let error = error.map(str::to_string);
        self.with_conn(move |c| {
            c.execute(
                "UPDATE turns SET status=?2, finished_at=?3, error=?4 WHERE id=?1",
                params![id.to_string(), status, Utc::now().to_rfc3339(), error],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn get_turn(&self, id: Uuid) -> Result<Option<Turn>> {
        self.with_conn(move |c| {
            let turn = c
                .query_row(
                    "SELECT id,session_id,text,status,idempotency_key,created_at,started_at,finished_at,error
                     FROM turns WHERE id=?1",
                    params![id.to_string()],
                    row_to_turn,
                )
                .optional()?;
            Ok(turn)
        })
        .await
    }

    /// Mark turns left open by a previous process as interrupted. They are not
    /// replayed automatically; the ledger makes the loss visible and retryable.
    pub async fn interrupt_open_turns(&self) -> Result<u64> {
        self.with_conn(move |c| {
            let changed = c.execute(
                "UPDATE turns SET status='interrupted', finished_at=?1,
                    error='Hadal restarted before this turn finished'
                 WHERE status IN ('queued','running')",
                params![Utc::now().to_rfc3339()],
            )?;
            Ok(changed as u64)
        })
        .await
    }

    pub async fn add_device(&self, name: &str, token_hash: &str) -> Result<String> {
        let id = Uuid::new_v4().to_string();
        let id_out = id.clone();
        let name = name.to_string();
        let hash = token_hash.to_string();
        let now = Utc::now().to_rfc3339();
        self.with_conn(move |c| {
            c.execute(
                "INSERT INTO devices(id,name,token_hash,created_at) VALUES(?1,?2,?3,?4)",
                params![id, name, hash, now],
            )?;
            Ok(())
        })
        .await?;
        Ok(id_out)
    }

    pub async fn device_name_for_token(&self, token_hash: &str) -> Result<Option<String>> {
        let hash = token_hash.to_string();
        self.with_conn(move |c| {
            let name: Option<String> = c
                .query_row(
                    "SELECT name FROM devices WHERE token_hash=?1",
                    params![hash],
                    |r| r.get(0),
                )
                .optional()?;
            if name.is_some() {
                c.execute(
                    "UPDATE devices SET last_seen_at=?2 WHERE token_hash=?1",
                    params![hash, Utc::now().to_rfc3339()],
                )
                .ok();
            }
            Ok(name)
        })
        .await
    }

    pub async fn list_devices(&self) -> Result<Vec<serde_json::Value>> {
        self.with_conn(|c| {
            let mut stmt = c.prepare(
                "SELECT id,name,created_at,last_seen_at FROM devices ORDER BY created_at DESC",
            )?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(serde_json::json!({
                        "id": r.get::<_, String>(0)?,
                        "name": r.get::<_, String>(1)?,
                        "created_at": r.get::<_, String>(2)?,
                        "last_seen_at": r.get::<_, Option<String>>(3)?,
                    }))
                })?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        })
        .await
    }

    pub async fn remove_device(&self, id: &str) -> Result<()> {
        let id = id.to_string();
        self.with_conn(move |c| {
            c.execute("DELETE FROM devices WHERE id=?1", params![id])?;
            Ok(())
        })
        .await
    }
}

fn parse_role(s: &str) -> Role {
    match s {
        "system" => Role::System,
        "assistant" => Role::Assistant,
        "tool" => Role::Tool,
        _ => Role::User,
    }
}

fn ts(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

fn schedule_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Schedule> {
    let id: String = r.get(0)?;
    let every: i64 = r.get(3)?;
    let session: Option<String> = r.get(5)?;
    let enabled: i64 = r.get(6)?;
    let next_str: String = r.get(7)?;
    let last_str: Option<String> = r.get(8)?;
    let created_str: String = r.get(10)?;
    Ok(Schedule {
        id: Uuid::parse_str(&id).unwrap_or_default(),
        name: r.get(1)?,
        prompt: r.get(2)?,
        every_secs: every,
        bot_id: r.get(4)?,
        session_id: session.and_then(|s| Uuid::parse_str(&s).ok()),
        enabled: enabled != 0,
        next_run_at: ts(&next_str),
        last_run_at: last_str.map(|s| ts(&s)),
        last_status: r.get(9)?,
        created_at: ts(&created_str),
    })
}

fn search_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SearchHit> {
    let session: String = r.get(0)?;
    let message: String = r.get(2)?;
    let created: String = r.get(5)?;
    Ok(SearchHit {
        session_id: Uuid::parse_str(&session).unwrap_or_default(),
        session_title: r.get(1)?,
        message_id: Uuid::parse_str(&message).unwrap_or_default(),
        role: r.get(3)?,
        snippet: r.get(4)?,
        created_at: ts(&created),
    })
}

fn audit_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ToolAudit> {
    let session: String = r.get(1)?;
    let turn: String = r.get(2)?;
    let created: String = r.get(9)?;
    Ok(ToolAudit {
        id: r.get(0)?,
        session_id: Uuid::parse_str(&session).unwrap_or_default(),
        turn_id: Uuid::parse_str(&turn).unwrap_or_default(),
        call_id: r.get(3)?,
        tool: r.get(4)?,
        decision: r.get(5)?,
        ok: r.get::<_, i64>(6)? != 0,
        duration_ms: r.get::<_, i64>(7)? as u64,
        arguments: r.get(8)?,
        created_at: ts(&created),
    })
}

#[async_trait]
impl ConversationStore for SqliteStore {
    async fn create_session(&self, title: &str, provider: &str, model: &str) -> Result<Session> {
        let id = Uuid::new_v4();
        let now = Utc::now();
        let title = if title.trim().is_empty() {
            "New chat".to_string()
        } else {
            title.to_string()
        };
        let s = Session {
            id,
            title: title.clone(),
            provider: provider.to_string(),
            model: model.to_string(),
            created_at: now,
            updated_at: now,
            summary: None,
            total_input_tokens: 0,
            total_output_tokens: 0,
            system_extra: String::new(),
            allowed_tools: Vec::new(),
            effort: hadal_core::model::Effort::Auto,
            directory: String::new(),
        };
        let s2 = s.clone();
        self.with_conn(move |c| {
            c.execute(
                "INSERT INTO sessions(id,title,provider,model,created_at,updated_at)
                 VALUES(?1,?2,?3,?4,?5,?6)",
                params![
                    s2.id.to_string(),
                    s2.title,
                    s2.provider,
                    s2.model,
                    s2.created_at.to_rfc3339(),
                    s2.updated_at.to_rfc3339()
                ],
            )?;
            Ok(())
        })
        .await?;
        Ok(s)
    }

    async fn get_session(&self, id: Uuid) -> Result<Option<Session>> {
        self.with_conn(move |c| {
            let s = c
                .query_row(
                    "SELECT id,title,provider,model,created_at,updated_at,summary,
                            total_input_tokens,total_output_tokens,system_extra,allowed_tools,effort,directory
                     FROM sessions WHERE id=?1",
                    params![id.to_string()],
                    row_to_session,
                )
                .optional()?;
            Ok(s)
        })
        .await
    }

    async fn list_sessions(&self, limit: usize) -> Result<Vec<Session>> {
        self.with_conn(move |c| {
            let mut stmt = c.prepare(
                "SELECT id,title,provider,model,created_at,updated_at,summary,
                        total_input_tokens,total_output_tokens,system_extra,allowed_tools,effort,directory
                 FROM sessions ORDER BY updated_at DESC LIMIT ?1",
            )?;
            let rows = stmt
                .query_map(params![limit as i64], row_to_session)?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        })
        .await
    }

    async fn recent_prompts(&self, limit: usize) -> Result<Vec<String>> {
        self.with_conn(move |c| {
            let mut stmt = c.prepare(
                "SELECT content FROM messages WHERE role='user' AND content<>''
                 ORDER BY seq DESC LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![limit as i64], |r| r.get(0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
        })
        .await
    }

    async fn list_messages(&self, session: Uuid) -> Result<Vec<ChatMessage>> {
        self.with_conn(move |c| {
            let mut stmt = c.prepare(
                "SELECT id,role,content,tool_calls,tool_call_id,name,created_at,attachments,reasoning
                 FROM messages WHERE session_id=?1 ORDER BY seq ASC",
            )?;
            let rows = stmt
                .query_map(params![session.to_string()], |r| {
                    let id: String = r.get(0)?;
                    let role: String = r.get(1)?;
                    let content: String = r.get(2)?;
                    let calls: String = r.get(3)?;
                    let tool_call_id: Option<String> = r.get(4)?;
                    let name: Option<String> = r.get(5)?;
                    let created: String = r.get(6)?;
                    let attachments: String = r.get(7).unwrap_or_else(|_| "[]".into());
                    Ok(ChatMessage {
                        id: Uuid::parse_str(&id).unwrap_or_else(|_| Uuid::new_v4()),
                        role: parse_role(&role),
                        content,
                        tool_calls: serde_json::from_str::<Vec<ToolCall>>(&calls)
                            .unwrap_or_default(),
                        tool_call_id,
                        name,
                        attachments: serde_json::from_str(&attachments).unwrap_or_default(),
                        reasoning: r.get(8)?,
                        replay: None,
                        created_at: ts(&created),
                    })
                })?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        })
        .await
    }

    async fn search_messages(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        let q = query.trim().to_string();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let fts = self.fts;
        self.with_conn(move |c| {
            if fts {
                let match_q = sanitize_fts(&q);
                if !match_q.is_empty() {
                    let mut stmt = c.prepare(
                        "SELECT m.session_id,s.title,m.id,m.role,
                                snippet(messages_fts,2,'[',']','…',12),m.created_at
                         FROM messages_fts f
                         JOIN messages m ON m.id=f.id
                         JOIN sessions s ON s.id=m.session_id
                         WHERE messages_fts MATCH ?1 ORDER BY rank LIMIT ?2",
                    )?;
                    let rows: Vec<SearchHit> = stmt
                        .query_map(params![match_q, limit as i64], search_row)?
                        .filter_map(|r| r.ok())
                        .collect();
                    if !rows.is_empty() {
                        return Ok(rows);
                    }
                }
            }
            let like = format!("%{q}%");
            let mut stmt = c.prepare(
                "SELECT m.session_id,s.title,m.id,m.role,substr(m.content,1,220),m.created_at
                 FROM messages m JOIN sessions s ON s.id=m.session_id
                 WHERE m.content LIKE ?1 ORDER BY m.created_at DESC LIMIT ?2",
            )?;
            let rows = stmt
                .query_map(params![like, limit as i64], search_row)?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        })
        .await
    }

    async fn create_schedule(
        &self,
        name: &str,
        prompt: &str,
        every_secs: i64,
        bot_id: Option<&str>,
        session_id: Option<Uuid>,
    ) -> Result<Schedule> {
        let now = Utc::now();
        let schedule = Schedule {
            id: Uuid::new_v4(),
            name: name.to_string(),
            prompt: prompt.to_string(),
            every_secs: every_secs.max(60),
            bot_id: bot_id.map(str::to_string),
            session_id,
            enabled: true,
            next_run_at: now + chrono::Duration::seconds(every_secs.max(60)),
            last_run_at: None,
            last_status: None,
            created_at: now,
        };
        let row = schedule.clone();
        self.with_conn(move |c| {
            c.execute(
                "INSERT INTO schedules
                 (id,name,prompt,every_secs,bot_id,session_id,enabled,next_run_at,last_run_at,last_status,created_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                params![
                    row.id.to_string(),
                    row.name,
                    row.prompt,
                    row.every_secs,
                    row.bot_id,
                    row.session_id.map(|s| s.to_string()),
                    row.enabled as i64,
                    row.next_run_at.to_rfc3339(),
                    row.last_run_at.map(|t| t.to_rfc3339()),
                    row.last_status,
                    row.created_at.to_rfc3339(),
                ],
            )?;
            Ok(())
        })
        .await?;
        Ok(schedule)
    }

    async fn list_schedules(&self) -> Result<Vec<Schedule>> {
        self.with_conn(|c| {
            let mut stmt = c.prepare(
                "SELECT id,name,prompt,every_secs,bot_id,session_id,enabled,next_run_at,last_run_at,last_status,created_at
                 FROM schedules ORDER BY created_at DESC",
            )?;
            let rows = stmt
                .query_map([], schedule_row)?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        })
        .await
    }

    async fn delete_schedule(&self, id: Uuid) -> Result<bool> {
        self.with_conn(move |c| {
            Ok(c.execute("DELETE FROM schedules WHERE id=?1", params![id.to_string()])? > 0)
        })
        .await
    }

    async fn set_schedule_enabled(&self, id: Uuid, enabled: bool) -> Result<bool> {
        self.with_conn(move |c| {
            Ok(c.execute(
                "UPDATE schedules SET enabled=?2 WHERE id=?1",
                params![id.to_string(), enabled as i64],
            )? > 0)
        })
        .await
    }

    async fn claim_due_schedule(&self, now: DateTime<Utc>) -> Result<Option<Schedule>> {
        let now_s = now.to_rfc3339();
        self.with_conn(move |c| {
            let id: Option<String> = c
                .query_row(
                    "SELECT id FROM schedules
                     WHERE enabled=1 AND next_run_at<=?1
                     ORDER BY next_run_at ASC LIMIT 1",
                    params![now_s],
                    |r| r.get(0),
                )
                .ok();
            let Some(id) = id else { return Ok(None) };
            let mut schedule = c.query_row(
                "SELECT id,name,prompt,every_secs,bot_id,session_id,enabled,next_run_at,last_run_at,last_status,created_at
                 FROM schedules WHERE id=?1",
                params![id],
                schedule_row,
            )?;
            let next = now + chrono::Duration::seconds(schedule.every_secs);
            c.execute(
                "UPDATE schedules SET last_run_at=?2, next_run_at=?3, last_status='running' WHERE id=?1",
                params![id, now.to_rfc3339(), next.to_rfc3339()],
            )?;
            schedule.last_run_at = Some(now);
            schedule.next_run_at = next;
            schedule.last_status = Some("running".into());
            Ok(Some(schedule))
        })
        .await
    }

    async fn finish_schedule(&self, id: Uuid, status: &str) -> Result<()> {
        let status = status.to_string();
        self.with_conn(move |c| {
            c.execute(
                "UPDATE schedules SET last_status=?2 WHERE id=?1",
                params![id.to_string(), status],
            )?;
            Ok(())
        })
        .await
    }

    async fn rewind_last_turn(&self, session: Uuid) -> Result<Option<String>> {
        let sid = session.to_string();
        self.with_conn(move |c| {
            let last: Option<(i64, String, String)> = c
                .query_row(
                    "SELECT rowid,id,content FROM messages
                     WHERE session_id=?1 AND role='user'
                     ORDER BY rowid DESC LIMIT 1",
                    params![sid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .ok();
            let Some((rowid, _id, content)) = last else {
                return Ok(None);
            };
            let ids: Vec<String> = {
                let mut stmt =
                    c.prepare("SELECT id FROM messages WHERE session_id=?1 AND rowid>=?2")?;
                stmt.query_map(params![sid, rowid], |r| r.get(0))?
                    .filter_map(|r| r.ok())
                    .collect()
            };
            let tx = c.transaction()?;
            for id in &ids {
                tx.execute("DELETE FROM messages_fts WHERE id=?1", params![id])
                    .ok();
            }
            tx.execute(
                "DELETE FROM messages WHERE session_id=?1 AND rowid>=?2",
                params![sid, rowid],
            )?;
            tx.execute(
                "UPDATE sessions SET updated_at=?2 WHERE id=?1",
                params![sid, Utc::now().to_rfc3339()],
            )?;
            tx.commit()?;
            Ok(Some(content))
        })
        .await
    }

    async fn update_route(&self, session: Uuid, provider: &str, model: &str) -> Result<bool> {
        let sid = session.to_string();
        let provider = provider.to_string();
        let model = model.to_string();
        self.with_conn(move |c| {
            let changed = c.execute(
                "UPDATE sessions SET provider=?2, model=?3, updated_at=?4 WHERE id=?1",
                params![sid, provider, model, Utc::now().to_rfc3339()],
            )?;
            Ok(changed > 0)
        })
        .await
    }

    async fn fork_session(
        &self,
        source: Uuid,
        up_to: Option<Uuid>,
        title: &str,
    ) -> Result<(Session, usize)> {
        let source_id = source.to_string();
        let title = title.trim().chars().take(120).collect::<String>();
        let title = if title.is_empty() {
            "New chat".to_string()
        } else {
            title
        };
        let up_to = up_to.map(|id| id.to_string());
        let new_id = Uuid::new_v4();
        let now = Utc::now();
        let copied = self
            .with_conn(move |c| {
                let (provider, model, system_extra, allowed_json): (String, String, String, String) =
                    c.query_row(
                        "SELECT provider,model,system_extra,allowed_tools FROM sessions WHERE id=?1",
                        params![source_id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .optional()?
                    .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
                let cutoff: i64 = match up_to {
                    Some(ref message) => c
                        .query_row(
                            "SELECT seq FROM messages WHERE id=?1 AND session_id=?2",
                            params![message, source_id],
                            |r| r.get(0),
                        )
                        .optional()?
                        .ok_or(rusqlite::Error::QueryReturnedNoRows)?,
                    None => c.query_row(
                        "SELECT COALESCE(MAX(seq),0) FROM messages WHERE session_id=?1",
                        params![source_id],
                        |r| r.get(0),
                    )?,
                };
                let rows: Vec<ChatMessage> = {
                    let mut stmt = c.prepare(
                        "SELECT id,role,content,tool_calls,tool_call_id,name,created_at,attachments,reasoning
                         FROM messages WHERE session_id=?1 AND seq<=?2 ORDER BY seq ASC",
                    )?;
                    let mapped = stmt.query_map(params![source_id, cutoff], |r| {
                        Ok(ChatMessage {
                            id: Uuid::parse_str(&r.get::<_, String>(0)?)
                                .unwrap_or_else(|_| Uuid::new_v4()),
                            role: parse_role(&r.get::<_, String>(1)?),
                            content: r.get(2)?,
                            tool_calls: serde_json::from_str::<Vec<ToolCall>>(
                                &r.get::<_, String>(3)?,
                            )
                            .unwrap_or_default(),
                            tool_call_id: r.get(4)?,
                            name: r.get(5)?,
                            attachments: serde_json::from_str::<Vec<hadal_core::model::Attachment>>(
                                &r.get::<_, String>(7).unwrap_or_else(|_| "[]".into()),
                            )
                            .unwrap_or_default(),
                            reasoning: r.get(8)?,
                            replay: None,
                            created_at: ts(&r.get::<_, String>(6)?),
                        })
                    })?;
                    mapped.filter_map(|r| r.ok()).collect()
                };
                let tx = c.transaction()?;
                tx.execute(
                    "INSERT INTO sessions(id,title,provider,model,created_at,updated_at,system_extra,allowed_tools)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                    params![
                        new_id.to_string(),
                        title,
                        provider,
                        model,
                        now.to_rfc3339(),
                        now.to_rfc3339(),
                        system_extra,
                        allowed_json
                    ],
                )?;
                let mut calls: HashMap<String, String> = HashMap::new();
                let count = rows.len();
                for mut message in rows {
                    message.id = Uuid::new_v4();
                    for call in &mut message.tool_calls {
                        let fresh = Uuid::new_v4().to_string();
                        calls.insert(call.id.clone(), fresh.clone());
                        call.id = fresh;
                    }
                    if let Some(old) = message.tool_call_id.take() {
                        message.tool_call_id = Some(calls.get(&old).cloned().unwrap_or(old));
                    }
                    tx.execute(
                        "INSERT INTO messages(id,session_id,role,content,tool_calls,tool_call_id,name,created_at,attachments,reasoning)
                         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                        params![
                            message.id.to_string(),
                            new_id.to_string(),
                            message.role.as_str(),
                            message.content,
                            serde_json::to_string(&message.tool_calls)?,
                            message.tool_call_id,
                            message.name,
                            message.created_at.to_rfc3339(),
                            serde_json::to_string(&message.attachments)?,
                            message.reasoning
                        ],
                    )?;
                    tx.execute(
                        "INSERT INTO messages_fts(id,session_id,content) VALUES(?1,?2,?3)",
                        params![message.id.to_string(), new_id.to_string(), message.content],
                    )
                    .ok();
                }
                tx.commit()?;
                Ok(count)
            })
            .await?;
        let session = self
            .get_session(new_id)
            .await?
            .ok_or_else(|| hadal_core::error::HadalError::Store("fork lost its session".into()))?;
        Ok((session, copied))
    }

    async fn append_message(&self, session: Uuid, msg: &ChatMessage) -> Result<()> {
        let m = msg.clone();
        let sid = session.to_string();
        self.with_conn(move |c| {
            let tx = c.transaction()?;
            tx.execute(
                "INSERT INTO messages(id,session_id,role,content,tool_calls,tool_call_id,name,created_at,attachments,reasoning)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    m.id.to_string(),
                    sid,
                    m.role.as_str(),
                    m.content,
                    serde_json::to_string(&m.tool_calls)?,
                    m.tool_call_id,
                    m.name,
                    m.created_at.to_rfc3339(),
                    serde_json::to_string(&m.attachments)?,
                        m.reasoning
                ],
            )?;
            tx.execute(
                "INSERT INTO messages_fts(id,session_id,content) VALUES(?1,?2,?3)",
                params![m.id.to_string(), sid, m.content],
            )
            .ok();
            tx.execute(
                "UPDATE sessions SET updated_at=?2 WHERE id=?1",
                params![sid, Utc::now().to_rfc3339()],
            )?;
            tx.commit()?;
            Ok(())
        })
        .await
    }

    async fn update_title(&self, session: Uuid, title: &str) -> Result<()> {
        let title = title.to_string();
        self.with_conn(move |c| {
            c.execute(
                "UPDATE sessions SET title=?2, updated_at=?3 WHERE id=?1",
                params![session.to_string(), title, Utc::now().to_rfc3339()],
            )?;
            Ok(())
        })
        .await
    }

    async fn set_session_system(&self, session: Uuid, system_extra: &str) -> Result<()> {
        let system_extra = system_extra.to_string();
        self.with_conn(move |c| {
            c.execute(
                "UPDATE sessions SET system_extra=?2, updated_at=?3 WHERE id=?1",
                params![session.to_string(), system_extra, Utc::now().to_rfc3339()],
            )?;
            Ok(())
        })
        .await
    }

    async fn set_session_effort(
        &self,
        session: Uuid,
        effort: hadal_core::model::Effort,
    ) -> Result<()> {
        let effort = effort.key().to_string();
        self.with_conn(move |c| {
            c.execute(
                "UPDATE sessions SET effort=?2, updated_at=?3 WHERE id=?1",
                params![session.to_string(), effort, Utc::now().to_rfc3339()],
            )?;
            Ok(())
        })
        .await
    }

    async fn set_session_directory(&self, session: Uuid, directory: &str) -> Result<()> {
        let directory = directory.to_string();
        self.with_conn(move |c| {
            c.execute(
                "UPDATE sessions SET directory=?2, updated_at=?3 WHERE id=?1",
                params![session.to_string(), directory, Utc::now().to_rfc3339()],
            )?;
            Ok(())
        })
        .await
    }

    async fn set_summary(&self, session: Uuid, summary: &str) -> Result<()> {
        let summary = summary.to_string();
        self.with_conn(move |c| {
            c.execute(
                "UPDATE sessions SET summary=?2 WHERE id=?1",
                params![session.to_string(), summary],
            )?;
            Ok(())
        })
        .await
    }

    async fn set_allowed_tools(&self, session: Uuid, tools: &[String]) -> Result<()> {
        let raw = serde_json::to_string(tools)?;
        self.with_conn(move |c| {
            c.execute(
                "UPDATE sessions SET allowed_tools=?2 WHERE id=?1",
                params![session.to_string(), raw],
            )?;
            Ok(())
        })
        .await
    }

    async fn add_usage(&self, session: Uuid, usage: &Usage) -> Result<()> {
        let u = usage.clone();
        self.with_conn(move |c| {
            c.execute(
                "UPDATE sessions SET total_input_tokens=total_input_tokens+?2,
                        total_output_tokens=total_output_tokens+?3 WHERE id=?1",
                params![
                    session.to_string(),
                    u.input_tokens as i64,
                    u.output_tokens as i64
                ],
            )?;
            Ok(())
        })
        .await
    }

    async fn record_tool_audit(&self, entry: &ToolAudit) -> Result<()> {
        let e = entry.clone();
        self.with_conn(move |c| {
            c.execute(
                "INSERT INTO tool_audit(id,session_id,turn_id,call_id,tool,decision,ok,duration_ms,arguments,created_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    e.id,
                    e.session_id.to_string(),
                    e.turn_id.to_string(),
                    e.call_id,
                    e.tool,
                    e.decision,
                    e.ok as i64,
                    e.duration_ms as i64,
                    e.arguments,
                    e.created_at.to_rfc3339()
                ],
            )?;
            Ok(())
        })
        .await
    }

    async fn list_tool_audit(&self, session: Option<Uuid>, limit: usize) -> Result<Vec<ToolAudit>> {
        self.with_conn(move |c| {
            let mut rows = Vec::new();
            if let Some(sid) = session {
                let mut stmt = c.prepare(
                    "SELECT id,session_id,turn_id,call_id,tool,decision,ok,duration_ms,arguments,created_at
                     FROM tool_audit WHERE session_id=?1 ORDER BY created_at DESC LIMIT ?2",
                )?;
                let mapped = stmt.query_map(params![sid.to_string(), limit as i64], audit_row)?;
                rows.extend(mapped.filter_map(|r| r.ok()));
            } else {
                let mut stmt = c.prepare(
                    "SELECT id,session_id,turn_id,call_id,tool,decision,ok,duration_ms,arguments,created_at
                     FROM tool_audit ORDER BY created_at DESC LIMIT ?1",
                )?;
                let mapped = stmt.query_map(params![limit as i64], audit_row)?;
                rows.extend(mapped.filter_map(|r| r.ok()));
            }
            Ok(rows)
        })
        .await
    }

    async fn delete_session(&self, session: Uuid) -> Result<()> {
        self.with_conn(move |c| {
            let tx = c.transaction()?;
            tx.execute(
                "DELETE FROM messages_fts WHERE session_id=?1",
                params![session.to_string()],
            )
            .ok();
            tx.execute(
                "DELETE FROM messages WHERE session_id=?1",
                params![session.to_string()],
            )?;
            tx.execute(
                "DELETE FROM tool_audit WHERE session_id=?1",
                params![session.to_string()],
            )?;
            tx.execute(
                "DELETE FROM turns WHERE session_id=?1",
                params![session.to_string()],
            )?;
            tx.execute(
                "DELETE FROM sessions WHERE id=?1",
                params![session.to_string()],
            )?;
            tx.commit()?;
            Ok(())
        })
        .await
    }

    async fn compact(&self, session: Uuid, summary: &str, keep: &[ChatMessage]) -> Result<()> {
        let keep = keep.to_vec();
        let summary = summary.to_string();
        self.with_conn(move |c| {
            let tx = c.transaction()?;
            tx.execute(
                "DELETE FROM messages_fts WHERE session_id=?1",
                params![session.to_string()],
            )
            .ok();
            tx.execute("DELETE FROM messages WHERE session_id=?1", params![session.to_string()])?;
            let mut system: Option<ChatMessage> = None;
            let mut rest = Vec::new();
            for m in keep {
                if m.role == Role::System && system.is_none() {
                    system = Some(m);
                } else {
                    rest.push(m);
                }
            }
            let summary_message = ChatMessage::system(format!(
                "Summary of the earlier conversation (compacted to keep the prompt cache efficient):\n{summary}"
            ));
            for m in system.iter().chain(std::iter::once(&summary_message)).chain(rest.iter()) {
                tx.execute(
                    "INSERT INTO messages(id,session_id,role,content,tool_calls,tool_call_id,name,created_at,attachments,reasoning)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                    params![
                        m.id.to_string(),
                        session.to_string(),
                        m.role.as_str(),
                        m.content,
                        serde_json::to_string(&m.tool_calls)?,
                        m.tool_call_id,
                        m.name,
                        m.created_at.to_rfc3339(),
                        serde_json::to_string(&m.attachments)?,
                        m.reasoning
                    ],
                )?;
                tx.execute(
                    "INSERT INTO messages_fts(id,session_id,content) VALUES(?1,?2,?3)",
                    params![m.id.to_string(), session.to_string(), m.content],
                )
                .ok();
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }
}

fn row_to_session(r: &rusqlite::Row<'_>) -> rusqlite::Result<Session> {
    Ok(Session {
        id: Uuid::parse_str(&r.get::<_, String>(0)?).unwrap_or_else(|_| Uuid::new_v4()),
        title: r.get(1)?,
        provider: r.get(2)?,
        model: r.get(3)?,
        created_at: ts(&r.get::<_, String>(4)?),
        updated_at: ts(&r.get::<_, String>(5)?),
        summary: r.get(6)?,
        total_input_tokens: r.get::<_, i64>(7)? as u64,
        total_output_tokens: r.get::<_, i64>(8)? as u64,
        system_extra: r.get(9).unwrap_or_default(),
        allowed_tools: r
            .get::<_, String>(10)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default(),
        effort: r
            .get::<_, String>(11)
            .ok()
            .and_then(|s| hadal_core::model::Effort::parse(&s))
            .unwrap_or(hadal_core::model::Effort::Auto),
        directory: r.get::<_, String>(12).unwrap_or_default(),
    })
}

fn row_to_turn(r: &rusqlite::Row<'_>) -> rusqlite::Result<Turn> {
    Ok(Turn {
        id: Uuid::parse_str(&r.get::<_, String>(0)?).unwrap_or_else(|_| Uuid::new_v4()),
        session_id: Uuid::parse_str(&r.get::<_, String>(1)?).unwrap_or_else(|_| Uuid::new_v4()),
        text: r.get(2)?,
        status: r.get(3)?,
        idempotency_key: r.get(4)?,
        created_at: ts(&r.get::<_, String>(5)?),
        started_at: r.get::<_, Option<String>>(6)?.map(|s| ts(&s)),
        finished_at: r.get::<_, Option<String>>(7)?.map(|s| ts(&s)),
        error: r.get(8)?,
    })
}

#[async_trait]
impl MemoryAccess for SqliteStore {
    async fn search(&self, query: &str, limit: usize) -> Result<Vec<MemoryHit>> {
        let query = query.trim().to_string();
        let fts = self.fts;
        self.with_conn(move |c| {
            if query.is_empty() {
                return recent_sync(c, limit);
            }
            if fts {
                let match_q = sanitize_fts(&query);
                if !match_q.is_empty() {
                    let mut stmt = c.prepare(
                        "SELECT m.id,m.content,m.tags,m.created_at,bm25(memories_fts)
                         FROM memories_fts f JOIN memories m ON m.id=f.id
                         WHERE memories_fts MATCH ?1 ORDER BY bm25(memories_fts) LIMIT ?2",
                    )?;
                    let rows: Vec<MemoryHit> = stmt
                        .query_map(params![match_q, limit as i64], |r| {
                            Ok(MemoryHit {
                                id: r.get(0)?,
                                content: r.get(1)?,
                                tags: serde_json::from_str(&r.get::<_, String>(2)?)
                                    .unwrap_or_default(),
                                created_at: r.get(3)?,
                                score: -r.get::<_, f64>(4).unwrap_or(0.0),
                            })
                        })?
                        .filter_map(|r| r.ok())
                        .collect();
                    if !rows.is_empty() {
                        return Ok(rows);
                    }
                }
            }
            let like = format!("%{}%", query);
            let mut stmt = c.prepare(
                "SELECT id,content,tags,created_at FROM memories
                 WHERE content LIKE ?1 OR tags LIKE ?1 ORDER BY updated_at DESC LIMIT ?2",
            )?;
            let rows = stmt
                .query_map(params![like, limit as i64], |r| {
                    Ok(MemoryHit {
                        id: r.get(0)?,
                        content: r.get(1)?,
                        tags: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default(),
                        created_at: r.get(3)?,
                        score: 0.0,
                    })
                })?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        })
        .await
    }

    async fn write(&self, content: &str, tags: &[String]) -> Result<MemoryHit> {
        let hit = MemoryHit {
            id: Uuid::new_v4().to_string(),
            content: content.to_string(),
            tags: tags.to_vec(),
            created_at: Utc::now().to_rfc3339(),
            score: 0.0,
        };
        let h = hit.clone();
        self.with_conn(move |c| {
            let existing: Option<(String, String, String)> = c
                .query_row(
                    "SELECT id,tags,created_at FROM memories WHERE content=?1 LIMIT 1",
                    params![h.content],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            if let Some((id, tags_json, created_at)) = existing {
                c.execute(
                    "UPDATE memories SET updated_at=?2 WHERE id=?1",
                    params![id, h.created_at],
                )?;
                return Ok(MemoryHit {
                    id,
                    content: h.content,
                    tags: serde_json::from_str(&tags_json).unwrap_or_default(),
                    created_at,
                    score: 0.0,
                });
            }
            let tx = c.transaction()?;
            tx.execute(
                "INSERT INTO memories(id,content,tags,created_at,updated_at)
                 VALUES(?1,?2,?3,?4,?4)",
                params![
                    h.id,
                    h.content,
                    serde_json::to_string(&h.tags)?,
                    h.created_at
                ],
            )?;
            tx.execute(
                "INSERT INTO memories_fts(id,content,tags) VALUES(?1,?2,?3)",
                params![h.id, h.content, serde_json::to_string(&h.tags)?],
            )
            .ok();
            tx.commit()?;
            Ok(hit)
        })
        .await
    }

    async fn recent(&self, limit: usize) -> Result<Vec<MemoryHit>> {
        self.with_conn(move |c| recent_sync(c, limit)).await
    }
}

impl SqliteStore {
    /// Write a consistent snapshot with `VACUUM INTO`. The destination must not
    /// exist; the resulting file is set to 0600 on Unix.
    pub async fn backup(&self, path: &Path) -> Result<()> {
        if path.exists() {
            return Err(HadalError::Store(format!(
                "backup destination already exists: {}",
                path.display()
            )));
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let target = path.to_path_buf();
        self.with_conn(move |c| {
            c.execute("VACUUM INTO ?1", params![target.to_string_lossy()])?;
            Ok(())
        })
        .await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(())
    }

    /// Update a memory's content and optionally its tags, keeping FTS in sync.
    pub async fn update_memory(
        &self,
        id: &str,
        content: &str,
        tags: Option<Vec<String>>,
    ) -> Result<bool> {
        let id = id.to_string();
        let content = content.to_string();
        self.with_conn(move |c| {
            let existing: Option<(String, String)> = c
                .query_row(
                    "SELECT content,tags FROM memories WHERE id=?1",
                    params![id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok();
            let Some((_old_content, old_tags)) = existing else {
                return Ok(false);
            };
            let tags_json = match tags {
                Some(tags) => serde_json::to_string(&tags)?,
                None => old_tags.clone(),
            };
            let tx = c.unchecked_transaction()?;
            tx.execute(
                "UPDATE memories SET content=?2, tags=?3 WHERE id=?1",
                params![id, content, tags_json],
            )?;
            tx.execute("DELETE FROM memories_fts WHERE id=?1", params![id])
                .ok();
            tx.execute(
                "INSERT INTO memories_fts(id,content,tags) VALUES(?1,?2,?3)",
                params![id, content, tags_json],
            )
            .ok();
            tx.commit()?;
            Ok(true)
        })
        .await
    }

    /// Delete a memory and its FTS row. Returns false when the id is unknown.
    pub async fn delete_memory(&self, id: &str) -> Result<bool> {
        let id = id.to_string();
        self.with_conn(move |c| {
            let tx = c.transaction()?;
            let removed = tx.execute("DELETE FROM memories WHERE id = ?1", params![id])?;
            tx.execute("DELETE FROM memories_fts WHERE id = ?1", params![id])
                .ok();
            tx.commit()?;
            Ok(removed > 0)
        })
        .await
    }
}

fn recent_sync(c: &Connection, limit: usize) -> DbResult<Vec<MemoryHit>> {
    let mut stmt = c.prepare(
        "SELECT id,content,tags,created_at FROM memories ORDER BY updated_at DESC LIMIT ?1",
    )?;
    let rows = stmt
        .query_map(params![limit as i64], |r| {
            Ok(MemoryHit {
                id: r.get(0)?,
                content: r.get(1)?,
                tags: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default(),
                created_at: r.get(3)?,
                score: 0.0,
            })
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(rows)
}

fn sanitize_fts(q: &str) -> String {
    let terms: Vec<String> = q
        .split_whitespace()
        .map(|t| {
            t.chars()
                .filter(|c| c.is_alphanumeric() || *c == '_')
                .collect::<String>()
        })
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{t}\"*"))
        .collect();
    terms.join(" OR ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn session_roundtrip() {
        let store = SqliteStore::open_memory().unwrap();
        let s = store
            .create_session("Test", "openai", "gpt-4o-mini")
            .await
            .unwrap();
        store
            .append_message(s.id, &ChatMessage::user("hello world"))
            .await
            .unwrap();
        let msgs = store.list_messages(s.id).await.unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].content, "hello world");
        let all = store.list_sessions(10).await.unwrap();
        assert_eq!(all.len(), 1);
    }

    #[tokio::test]
    async fn memory_search() {
        let store = SqliteStore::open_memory().unwrap();
        store
            .write("The user prefers Rust for systems work", &["pref".into()])
            .await
            .unwrap();
        let hits = store.search("Rust systems", 5).await.unwrap();
        assert!(!hits.is_empty(), "fts={}", store.fts_enabled());
    }

    #[tokio::test]
    async fn duplicate_memory_writes_return_the_existing_entry() {
        let store = SqliteStore::open_memory().unwrap();
        let first = store.write("Prefers Rust", &["pref".into()]).await.unwrap();
        let second = store
            .write("Prefers Rust", &["duplicate".into()])
            .await
            .unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(second.tags, vec!["pref".to_string()]);
        assert_eq!(store.recent(10).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn backup_is_a_consistent_snapshot() {
        let store = SqliteStore::open_memory().unwrap();
        store.create_session("Backed up", "p", "m").await.unwrap();
        let dir = std::env::temp_dir().join(format!("hadal-backup-{}", Uuid::new_v4()));
        let path = dir.join("snapshot.db");
        store.backup(&path).await.unwrap();
        assert!(path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let restored = SqliteStore::open(&path).unwrap();
        let sessions = restored.list_sessions(10).await.unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "Backed up");
        assert!(store.backup(&path).await.is_err(), "must not overwrite");
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn compact_replaces_history() {
        let store = SqliteStore::open_memory().unwrap();
        let s = store.create_session("T", "p", "m").await.unwrap();
        for i in 0..4 {
            store
                .append_message(s.id, &ChatMessage::user(format!("m{i}")))
                .await
                .unwrap();
        }
        let msgs = store.list_messages(s.id).await.unwrap();
        let keep = vec![msgs[3].clone()];
        store.compact(s.id, "summary", &keep).await.unwrap();
        let after = store.list_messages(s.id).await.unwrap();
        assert_eq!(after.len(), 2, "summary + kept message");
        assert_eq!(after[0].role, Role::System);
        assert!(
            after[0]
                .content
                .contains("Summary of the earlier conversation")
        );
        assert!(after[0].content.contains("summary"));
        assert_eq!(after[1].content, "m3");
    }

    #[tokio::test]
    async fn fork_remaps_tool_call_ids() {
        let store = SqliteStore::open_memory().unwrap();
        let s = store.create_session("Tools", "p", "m").await.unwrap();
        let mut assistant = ChatMessage::assistant("");
        assistant.tool_calls = vec![ToolCall {
            id: "call_original".into(),
            name: "read_file".into(),
            arguments: r#"{"path":"README.md"}"#.into(),
        }];
        store.append_message(s.id, &assistant).await.unwrap();
        store
            .append_message(
                s.id,
                &ChatMessage::tool("call_original", "read_file", "contents"),
            )
            .await
            .unwrap();
        let (fork, count) = store.fork_session(s.id, None, "branch").await.unwrap();
        assert_eq!(count, 2);
        let messages = store.list_messages(fork.id).await.unwrap();
        let fresh = messages[0].tool_calls[0].id.clone();
        assert_ne!(fresh, "call_original");
        assert_eq!(messages[1].tool_call_id.as_deref(), Some(fresh.as_str()));
    }

    #[tokio::test]
    async fn deleting_a_session_removes_its_audit_rows() {
        let store = SqliteStore::open_memory().unwrap();
        let s = store.create_session("T", "p", "m").await.unwrap();
        store
            .record_tool_audit(&ToolAudit {
                id: "audit-1".into(),
                session_id: s.id,
                turn_id: Uuid::new_v4(),
                call_id: "call-1".into(),
                tool: "read_file".into(),
                decision: "allowed".into(),
                ok: true,
                duration_ms: 3,
                arguments: "{}".into(),
                created_at: Utc::now(),
            })
            .await
            .unwrap();
        assert_eq!(
            store.list_tool_audit(Some(s.id), 10).await.unwrap().len(),
            1
        );
        store.delete_session(s.id).await.unwrap();
        assert!(
            store
                .list_tool_audit(Some(s.id), 10)
                .await
                .unwrap()
                .is_empty()
        );
    }
}
