use async_trait::async_trait;
use chrono::Utc;
use domain::{
    AuditStreamKind, DebugCallbackPort, DomainError, DomainResult, NewAuditRecord,
    NoopDebugCallback, SessionAuditInfo, SessionAuditPage, SessionAuditPort, SessionAuditQuery,
    SessionAuditRecord, SessionAuditStep,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const DEFAULT_SESSIONS_DIR: &str = "data/sessions";

struct ActiveSessionHandle {
    info: SessionAuditInfo,
    path: PathBuf,
    conn: Connection,
    next_seq: u64,
}

/// Per-session immutable append-only SQLite raw audit log adapter (Milestone 20, journal#394, journal#397).
///
/// Every `SessionLoad` or `SessionNewGame` opens a brand-new SQLite file:
/// `<sessions_dir>/<YYYYMMDD_HHMMSS>_<seq:04>_<sanitized_save_name>.sqlite`.
/// When the next session opens (or on `Drop`), the previous SQLite file is checkpointed,
/// marked `sealed = 1` with `closed_at_ms`, and closed permanently. All historical reads
/// open closed `.sqlite` files strictly with `SQLITE_OPEN_READ_ONLY`.
pub struct SqliteSessionAuditLog {
    sessions_dir: PathBuf,
    active: Mutex<Option<ActiveSessionHandle>>,
    debug_cb: Arc<dyn DebugCallbackPort>,
}

impl SqliteSessionAuditLog {
    pub fn new<P: AsRef<Path>>(sessions_dir: P) -> DomainResult<Self> {
        let dir = sessions_dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir)
            .map_err(|e| DomainError::GraphError(format!("create sessions dir: {e}")))?;
        Ok(Self {
            sessions_dir: dir,
            active: Mutex::new(None),
            debug_cb: Arc::new(NoopDebugCallback),
        })
    }

    pub fn from_env() -> DomainResult<Self> {
        let dir = std::env::var("SKYRIM_AI_SESSIONS_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_SESSIONS_DIR.to_string());
        Self::new(dir)
    }

    pub fn with_debug_callback(mut self, debug_cb: Arc<dyn DebugCallbackPort>) -> Self {
        self.debug_cb = debug_cb;
        self
    }

    pub fn sessions_dir(&self) -> &Path {
        &self.sessions_dir
    }

    fn sanitize_save_name(raw: &str) -> String {
        let mut out = String::with_capacity(raw.len().min(48));
        let mut last_underscore = false;
        for ch in raw.chars() {
            if ch.is_ascii_alphanumeric() || ch == '-' {
                out.push(ch);
                last_underscore = false;
            } else if !last_underscore && !out.is_empty() {
                out.push('_');
                last_underscore = true;
            }
            if out.len() >= 48 {
                break;
            }
        }
        let trimmed = out.trim_matches('_').to_string();
        if trimmed.is_empty() {
            "session".to_string()
        } else {
            trimmed
        }
    }

    fn next_session_seq(dir: &Path) -> u32 {
        let mut max_seq = 0u32;
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if !name_str.ends_with(".sqlite") {
                    continue;
                }
                // Format: YYYYMMDD_HHMMSS_NNNN_savename.sqlite
                let stem = name_str.trim_end_matches(".sqlite");
                let parts: Vec<&str> = stem.split('_').collect();
                if let Some(seq_str) = parts.get(2)
                    && let Ok(seq) = seq_str.parse::<u32>()
                {
                    max_seq = max_seq.max(seq);
                }
            }
        }
        max_seq.saturating_add(1)
    }

    fn init_session_schema(conn: &Connection) -> DomainResult<()> {
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;

            CREATE TABLE IF NOT EXISTS session_meta (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                session_id TEXT NOT NULL,
                save_name TEXT NOT NULL,
                player_name TEXT,
                initial_commit_id TEXT,
                started_at_ms INTEGER NOT NULL,
                closed_at_ms INTEGER,
                sealed INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS audit_events (
                seq INTEGER PRIMARY KEY,
                wall_ts_ms INTEGER NOT NULL,
                game_time_hours REAL NOT NULL,
                commit_id TEXT,
                correlation_id TEXT,
                stream_kind TEXT NOT NULL,
                source TEXT NOT NULL,
                summary TEXT NOT NULL,
                raw_json TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_audit_stream_kind ON audit_events(stream_kind, seq);
            CREATE INDEX IF NOT EXISTS idx_audit_commit_id ON audit_events(commit_id, seq);
            CREATE INDEX IF NOT EXISTS idx_audit_correlation ON audit_events(correlation_id, seq);
            "#,
        )
        .map_err(|e| DomainError::GraphError(format!("init session audit schema: {e}")))
    }

    fn seal_handle(mut handle: ActiveSessionHandle) -> DomainResult<SessionAuditInfo> {
        let closed_at_ms = Utc::now().timestamp_millis();
        handle
            .conn
            .execute(
                "UPDATE session_meta SET closed_at_ms = ?1, sealed = 1 WHERE id = 1",
                params![closed_at_ms],
            )
            .map_err(|e| DomainError::GraphError(format!("seal session_meta: {e}")))?;
        // Flush WAL into the main .sqlite file and switch to DELETE mode so the sealed file
        // is completely self-contained and strictly read-only without -wal/-shm sidecars.
        let _ = handle
            .conn
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;");
        drop(handle.conn);

        handle.info.closed_at_ms = Some(closed_at_ms);
        handle.info.sealed = true;
        handle.info.is_active = false;
        handle.info.file_size_bytes = std::fs::metadata(&handle.path)
            .map(|m| m.len())
            .unwrap_or(handle.info.file_size_bytes);
        Ok(handle.info)
    }

    fn open_handle_locked(
        sessions_dir: &Path,
        save_name: &str,
        player_name: Option<&str>,
        initial_commit_id: Option<&str>,
    ) -> DomainResult<ActiveSessionHandle> {
        std::fs::create_dir_all(sessions_dir)
            .map_err(|e| DomainError::GraphError(format!("create sessions dir: {e}")))?;
        let now = Utc::now();
        let ts = now.format("%Y%m%d_%H%M%S").to_string();
        let seq = Self::next_session_seq(sessions_dir);
        let safe_save = Self::sanitize_save_name(save_name);
        let session_id = format!("{ts}_{seq:04}_{safe_save}");
        let file_name = format!("{session_id}.sqlite");
        let path = sessions_dir.join(&file_name);

        let conn = Connection::open(&path)
            .map_err(|e| DomainError::GraphError(format!("open session sqlite: {e}")))?;
        Self::init_session_schema(&conn)?;

        let started_at_ms = now.timestamp_millis();
        conn.execute(
            "INSERT INTO session_meta (id, session_id, save_name, player_name, initial_commit_id, started_at_ms, closed_at_ms, sealed)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, NULL, 0)",
            params![
                session_id,
                save_name,
                player_name,
                initial_commit_id,
                started_at_ms
            ],
        )
        .map_err(|e| DomainError::GraphError(format!("insert session_meta: {e}")))?;

        let file_size_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let info = SessionAuditInfo {
            session_id,
            file_name,
            file_path: path.to_string_lossy().to_string(),
            save_name: save_name.to_string(),
            player_name: player_name.map(str::to_string),
            initial_commit_id: initial_commit_id.map(str::to_string),
            started_at_ms,
            closed_at_ms: None,
            sealed: false,
            is_active: true,
            record_count: 0,
            file_size_bytes,
        };

        Ok(ActiveSessionHandle {
            info,
            path,
            conn,
            next_seq: 0,
        })
    }

    fn validate_session_id(session_id: &str) -> DomainResult<()> {
        if session_id.is_empty()
            || session_id.contains('/')
            || session_id.contains('\\')
            || session_id.contains("..")
        {
            return Err(DomainError::ActionRejected(format!(
                "invalid session_id '{session_id}'"
            )));
        }
        Ok(())
    }

    fn open_readonly(path: &Path) -> DomainResult<Connection> {
        Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| DomainError::GraphError(format!("open read-only session sqlite: {e}")))
    }

    fn read_info_from_conn(
        conn: &Connection,
        path: &Path,
        is_active: bool,
    ) -> DomainResult<SessionAuditInfo> {
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let file_path = path.to_string_lossy().to_string();
        let file_size_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);

        let (session_id, save_name, player_name, initial_commit_id, started_at_ms, closed_at_ms, sealed_int): (
            String,
            String,
            Option<String>,
            Option<String>,
            i64,
            Option<i64>,
            i64,
        ) = conn
            .query_row(
                "SELECT session_id, save_name, player_name, initial_commit_id, started_at_ms, closed_at_ms, sealed
                 FROM session_meta WHERE id = 1",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ))
                },
            )
            .map_err(|e| DomainError::GraphError(format!("read session_meta: {e}")))?;

        let record_count: u64 = conn
            .query_row("SELECT COUNT(*) FROM audit_events", [], |row| {
                row.get::<_, i64>(0).map(|v| v.max(0) as u64)
            })
            .unwrap_or(0);

        Ok(SessionAuditInfo {
            session_id,
            file_name,
            file_path,
            save_name,
            player_name,
            initial_commit_id,
            started_at_ms,
            closed_at_ms,
            sealed: sealed_int != 0,
            is_active,
            record_count,
            file_size_bytes,
        })
    }

    fn row_to_record(
        session_id: &str,
        row: &rusqlite::Row<'_>,
    ) -> rusqlite::Result<SessionAuditRecord> {
        let kind_str: String = row.get(5)?;
        let stream_kind =
            AuditStreamKind::from_str_opt(&kind_str).unwrap_or(AuditStreamKind::SystemNotice);
        Ok(SessionAuditRecord {
            seq: row.get::<_, i64>(0)?.max(0) as u64,
            session_id: session_id.to_string(),
            wall_ts_ms: row.get(1)?,
            game_time_hours: row.get(2)?,
            commit_id: row.get(3)?,
            correlation_id: row.get(4)?,
            stream_kind,
            source: row.get(6)?,
            summary: row.get(7)?,
            raw_json: row.get(8)?,
        })
    }

    fn query_records_from_conn(
        conn: &Connection,
        session: SessionAuditInfo,
        query: SessionAuditQuery,
    ) -> DomainResult<SessionAuditPage> {
        let limit = if query.limit == 0 {
            100
        } else {
            query.limit.min(500)
        };
        let mut clauses: Vec<String> = Vec::new();
        let mut bind_values: Vec<rusqlite::types::Value> = Vec::new();

        if let Some(kind) = query.stream_kind {
            clauses.push(format!("stream_kind = ?{}", bind_values.len() + 1));
            bind_values.push(rusqlite::types::Value::Text(kind.as_str().to_string()));
        }
        if let Some(ref cid) = query.commit_id
            && !cid.trim().is_empty()
        {
            clauses.push(format!("commit_id = ?{}", bind_values.len() + 1));
            bind_values.push(rusqlite::types::Value::Text(cid.trim().to_string()));
        }
        if let Some(ref q) = query.search
            && !q.trim().is_empty()
        {
            let pat = format!("%{}%", q.trim());
            let idx = bind_values.len() + 1;
            clauses.push(format!(
                "(summary LIKE ?{idx} OR raw_json LIKE ?{idx} OR source LIKE ?{idx})"
            ));
            bind_values.push(rusqlite::types::Value::Text(pat));
        }

        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };

        let count_sql = format!("SELECT COUNT(*) FROM audit_events {where_sql}");
        let total: u64 = conn
            .query_row(
                &count_sql,
                rusqlite::params_from_iter(bind_values.iter()),
                |row| row.get::<_, i64>(0).map(|v| v.max(0) as u64),
            )
            .map_err(|e| DomainError::GraphError(format!("count audit_events: {e}")))?;

        let limit_idx = bind_values.len() + 1;
        let offset_idx = bind_values.len() + 2;
        let data_sql = format!(
            "SELECT seq, wall_ts_ms, game_time_hours, commit_id, correlation_id, stream_kind, source, summary, raw_json
             FROM audit_events {where_sql}
             ORDER BY seq ASC
             LIMIT ?{limit_idx} OFFSET ?{offset_idx}"
        );
        let mut data_params = bind_values;
        data_params.push(rusqlite::types::Value::Integer(limit as i64));
        data_params.push(rusqlite::types::Value::Integer(query.offset as i64));

        let mut stmt = conn
            .prepare(&data_sql)
            .map_err(|e| DomainError::GraphError(format!("prepare audit query: {e}")))?;
        let sid = session.session_id.clone();
        let rows = stmt
            .query_map(rusqlite::params_from_iter(data_params.iter()), |row| {
                Self::row_to_record(&sid, row)
            })
            .map_err(|e| DomainError::GraphError(format!("run audit query: {e}")))?;

        let mut records = Vec::new();
        for r in rows {
            records.push(r.map_err(|e| DomainError::GraphError(format!("decode audit row: {e}")))?);
        }

        Ok(SessionAuditPage {
            session,
            total,
            offset: query.offset,
            limit,
            records,
        })
    }

    fn query_step_from_conn(
        conn: &Connection,
        session: SessionAuditInfo,
        seq: u64,
    ) -> DomainResult<Option<SessionAuditStep>> {
        let sid = session.session_id.clone();
        let record = conn
            .query_row(
                "SELECT seq, wall_ts_ms, game_time_hours, commit_id, correlation_id, stream_kind, source, summary, raw_json
                 FROM audit_events WHERE seq = ?1",
                params![seq as i64],
                |row| Self::row_to_record(&sid, row),
            )
            .optional()
            .map_err(|e| DomainError::GraphError(format!("query audit step: {e}")))?;

        let Some(record) = record else {
            return Ok(None);
        };

        let mut correlated = Vec::new();
        if let Some(ref corr_id) = record.correlation_id {
            let mut stmt = conn
                .prepare(
                    "SELECT seq, wall_ts_ms, game_time_hours, commit_id, correlation_id, stream_kind, source, summary, raw_json
                     FROM audit_events WHERE correlation_id = ?1 AND seq != ?2 ORDER BY seq ASC",
                )
                .map_err(|e| DomainError::GraphError(format!("prepare correlated query: {e}")))?;
            let rows = stmt
                .query_map(params![corr_id, seq as i64], |row| {
                    Self::row_to_record(&sid, row)
                })
                .map_err(|e| DomainError::GraphError(format!("run correlated query: {e}")))?;
            for r in rows {
                correlated
                    .push(r.map_err(|e| DomainError::GraphError(format!("decode corr row: {e}")))?);
            }
        }

        let total_records = session.record_count;
        Ok(Some(SessionAuditStep {
            session,
            record,
            correlated,
            total_records,
        }))
    }
}

impl Drop for SqliteSessionAuditLog {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.active.lock()
            && let Some(handle) = guard.take()
        {
            let _ = Self::seal_handle(handle);
        }
    }
}

#[async_trait]
impl SessionAuditPort for SqliteSessionAuditLog {
    async fn open_new_session(
        &self,
        save_name: &str,
        player_name: Option<&str>,
        initial_commit_id: Option<&str>,
    ) -> DomainResult<SessionAuditInfo> {
        let (sealed_prev, new_info) = {
            let mut guard = self
                .active
                .lock()
                .map_err(|e| DomainError::GraphError(format!("lock active audit session: {e}")))?;
            let prev = if let Some(old_handle) = guard.take() {
                Some(Self::seal_handle(old_handle)?)
            } else {
                None
            };
            let handle = Self::open_handle_locked(
                &self.sessions_dir,
                save_name,
                player_name,
                initial_commit_id,
            )?;
            let info = handle.info.clone();
            *guard = Some(handle);
            (prev, info)
        };

        if let Some(prev) = sealed_prev {
            self.debug_cb
                .emit(
                    "audit:session_sealed",
                    serde_json::json!({
                        "session_id": prev.session_id,
                        "file_name": prev.file_name,
                        "save_name": prev.save_name,
                        "record_count": prev.record_count,
                        "closed_at_ms": prev.closed_at_ms,
                        "sealed": prev.sealed,
                    }),
                )
                .await;
        }

        self.debug_cb
            .emit(
                "audit:session_opened",
                serde_json::json!({
                    "session_id": new_info.session_id,
                    "file_name": new_info.file_name,
                    "save_name": new_info.save_name,
                    "player_name": new_info.player_name,
                    "initial_commit_id": new_info.initial_commit_id,
                    "started_at_ms": new_info.started_at_ms,
                }),
            )
            .await;

        Ok(new_info)
    }

    async fn append(&self, record: NewAuditRecord) -> DomainResult<u64> {
        self.append_sync(record)
    }

    fn append_sync(&self, record: NewAuditRecord) -> DomainResult<u64> {
        let mut guard = self
            .active
            .lock()
            .map_err(|e| DomainError::GraphError(format!("lock active audit session: {e}")))?;
        if guard.is_none() {
            let handle = Self::open_handle_locked(&self.sessions_dir, "startup", None, None)?;
            *guard = Some(handle);
        }
        let handle = guard.as_mut().expect("active handle ensured");
        handle.next_seq += 1;
        let seq = handle.next_seq;
        let wall_ts_ms = Utc::now().timestamp_millis();
        handle
            .conn
            .execute(
                "INSERT INTO audit_events (seq, wall_ts_ms, game_time_hours, commit_id, correlation_id, stream_kind, source, summary, raw_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    seq as i64,
                    wall_ts_ms,
                    record.game_time_hours,
                    record.commit_id,
                    record.correlation_id,
                    record.stream_kind.as_str(),
                    record.source,
                    record.summary,
                    record.raw_json,
                ],
            )
            .map_err(|e| DomainError::GraphError(format!("insert audit_event: {e}")))?;
        handle.info.record_count = seq;
        Ok(seq)
    }

    async fn seal_active_session(&self) -> DomainResult<Option<SessionAuditInfo>> {
        let sealed = {
            let mut guard = self
                .active
                .lock()
                .map_err(|e| DomainError::GraphError(format!("lock active audit session: {e}")))?;
            if let Some(handle) = guard.take() {
                Some(Self::seal_handle(handle)?)
            } else {
                None
            }
        };

        if let Some(ref prev) = sealed {
            self.debug_cb
                .emit(
                    "audit:session_sealed",
                    serde_json::json!({
                        "session_id": prev.session_id,
                        "file_name": prev.file_name,
                        "save_name": prev.save_name,
                        "record_count": prev.record_count,
                        "closed_at_ms": prev.closed_at_ms,
                        "sealed": prev.sealed,
                    }),
                )
                .await;
        }
        Ok(sealed)
    }

    async fn active_session(&self) -> DomainResult<Option<SessionAuditInfo>> {
        let guard = self
            .active
            .lock()
            .map_err(|e| DomainError::GraphError(format!("lock active audit session: {e}")))?;
        Ok(guard.as_ref().map(|h| {
            let mut info = h.info.clone();
            info.file_size_bytes = std::fs::metadata(&h.path).map(|m| m.len()).unwrap_or(0);
            info
        }))
    }

    async fn list_sessions(&self) -> DomainResult<Vec<SessionAuditInfo>> {
        let active_info = self.active_session().await?;
        let active_id = active_info.as_ref().map(|a| a.session_id.clone());

        let mut sessions = Vec::new();
        if let Some(info) = active_info {
            sessions.push(info);
        }

        if let Ok(entries) = std::fs::read_dir(&self.sessions_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("sqlite") {
                    continue;
                }
                let stem = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                if active_id.as_deref() == Some(stem.as_str()) {
                    continue;
                }
                if let Ok(conn) = Self::open_readonly(&path)
                    && let Ok(info) = Self::read_info_from_conn(&conn, &path, false)
                {
                    sessions.push(info);
                }
            }
        }

        sessions.sort_by(|a, b| {
            b.started_at_ms
                .cmp(&a.started_at_ms)
                .then_with(|| b.file_name.cmp(&a.file_name))
        });
        Ok(sessions)
    }

    async fn read_session_records(
        &self,
        session_id: &str,
        query: SessionAuditQuery,
    ) -> DomainResult<SessionAuditPage> {
        Self::validate_session_id(session_id)?;
        {
            let guard = self
                .active
                .lock()
                .map_err(|e| DomainError::GraphError(format!("lock active audit session: {e}")))?;
            if let Some(ref handle) = *guard
                && handle.info.session_id == session_id
            {
                let mut info = handle.info.clone();
                info.file_size_bytes = std::fs::metadata(&handle.path)
                    .map(|m| m.len())
                    .unwrap_or(0);
                return Self::query_records_from_conn(&handle.conn, info, query);
            }
        }

        let path = self.sessions_dir.join(format!("{session_id}.sqlite"));
        if !path.exists() {
            return Err(DomainError::EntityNotFound(format!(
                "audit session '{session_id}' not found"
            )));
        }
        let conn = Self::open_readonly(&path)?;
        let info = Self::read_info_from_conn(&conn, &path, false)?;
        Self::query_records_from_conn(&conn, info, query)
    }

    async fn read_session_step(
        &self,
        session_id: &str,
        seq: u64,
    ) -> DomainResult<Option<SessionAuditStep>> {
        Self::validate_session_id(session_id)?;
        {
            let guard = self
                .active
                .lock()
                .map_err(|e| DomainError::GraphError(format!("lock active audit session: {e}")))?;
            if let Some(ref handle) = *guard
                && handle.info.session_id == session_id
            {
                let mut info = handle.info.clone();
                info.file_size_bytes = std::fs::metadata(&handle.path)
                    .map(|m| m.len())
                    .unwrap_or(0);
                return Self::query_step_from_conn(&handle.conn, info, seq);
            }
        }

        let path = self.sessions_dir.join(format!("{session_id}.sqlite"));
        if !path.exists() {
            return Err(DomainError::EntityNotFound(format!(
                "audit session '{session_id}' not found"
            )));
        }
        let conn = Self::open_readonly(&path)?;
        let info = Self::read_info_from_conn(&conn, &path, false)?;
        Self::query_step_from_conn(&conn, info, seq)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use uuid::Uuid;

    struct CaptureDebugCb {
        events: Mutex<Vec<(String, serde_json::Value)>>,
    }

    #[async_trait]
    impl DebugCallbackPort for CaptureDebugCb {
        async fn emit(&self, label: &str, payload: serde_json::Value) {
            if let Ok(mut list) = self.events.lock() {
                list.push((label.to_string(), payload.clone()));
            }
            // Also forward to session MULTITOOL_CALLBACK_URL if set during Debug Pipeline verification.
            if let Ok(url) = std::env::var("MULTITOOL_CALLBACK_URL")
                && !url.trim().is_empty()
            {
                let body = serde_json::json!({
                    "uuid": Uuid::new_v4().to_string(),
                    "type": "notification",
                    "label": label,
                    "text": payload.to_string(),
                });
                let _ = std::process::Command::new("powershell")
                    .args([
                        "-NoProfile",
                        "-Command",
                        &format!(
                            "try {{ Invoke-RestMethod -Method Post -Uri '{}' -ContentType 'application/json' -Body '{}' | Out-Null }} catch {{}}",
                            url.replace('\'', "''"),
                            body.to_string().replace('\'', "''")
                        ),
                    ])
                    .output();
            }
        }
    }

    #[tokio::test]
    async fn m20_1_per_session_immutable_sqlite_rotation_readonly_and_callbacks() {
        let tmp_dir = std::env::temp_dir().join(format!("skyrim_m20_1_{}", Uuid::new_v4().simple()));
        let cb = Arc::new(CaptureDebugCb {
            events: Mutex::new(Vec::new()),
        });

        let session1_id: String;
        let session1_path: PathBuf;
        let session2_path: PathBuf;

        {
            let audit = SqliteSessionAuditLog::new(&tmp_dir)
                .unwrap()
                .with_debug_callback(cb.clone());

            // 1. Open Session #1 for Save12_Whiterun
            let s1 = audit
                .open_new_session("Save12_Whiterun", Some("James"), Some("commit_root"))
                .await
                .unwrap();
            assert!(s1.file_name.contains("_0001_Save12_Whiterun.sqlite"));
            assert!(s1.is_active);
            assert!(!s1.sealed);
            session1_id = s1.session_id.clone();
            session1_path = PathBuf::from(&s1.file_path);
            assert!(session1_path.exists());

            // Append raw records across multiple stream kinds with monotonic seq
            let seq1 = audit
                .append(NewAuditRecord {
                    game_time_hours: 12.5,
                    commit_id: Some("commit_root".into()),
                    correlation_id: None,
                    stream_kind: AuditStreamKind::GameEvent,
                    source: "skse".into(),
                    summary: "Player entered Whiterun".into(),
                    raw_json: r#"{"type":"location_entered","location_id":"whiterun"}"#.into(),
                })
                .await
                .unwrap();
            let seq2 = audit
                .append(NewAuditRecord {
                    game_time_hours: 12.6,
                    commit_id: Some("commit_2".into()),
                    correlation_id: Some("llm_turn_42".into()),
                    stream_kind: AuditStreamKind::LlmRequest,
                    source: "llm:0x0001A66A".into(),
                    summary: "Prompt to Amren".into(),
                    raw_json: r#"{"prompt":"Hello Amren, where is your family sword?"}"#.into(),
                })
                .await
                .unwrap();
            let seq3 = audit
                .append(NewAuditRecord {
                    game_time_hours: 12.6,
                    commit_id: Some("commit_2".into()),
                    correlation_id: Some("llm_turn_42".into()),
                    stream_kind: AuditStreamKind::LlmResponse,
                    source: "llm:0x0001A66A".into(),
                    summary: "Reply from Amren".into(),
                    raw_json: r#"{"reply":"Bandits took it to Redoran's Retreat!"}"#.into(),
                })
                .await
                .unwrap();
            assert_eq!((seq1, seq2, seq3), (1, 2, 3));

            // 2. Reload the EXACT SAME save_name -> must seal file #1 and open distinct file #2 (_0002_)
            let s2 = audit
                .open_new_session("Save12_Whiterun", Some("James"), Some("commit_root"))
                .await
                .unwrap();
            assert!(s2.file_name.contains("_0002_Save12_Whiterun.sqlite"));
            assert_ne!(s1.session_id, s2.session_id);
            session2_path = PathBuf::from(&s2.file_path);
            assert!(session2_path.exists());

            // Append 1 record into session #2
            let s2_seq = audit
                .append(NewAuditRecord {
                    game_time_hours: 13.0,
                    commit_id: Some("commit_root".into()),
                    correlation_id: None,
                    stream_kind: AuditStreamKind::KgCommit,
                    source: "kg".into(),
                    summary: "Reloaded Whiterun commit".into(),
                    raw_json: r#"{"commit_id":"commit_root","deltas":0}"#.into(),
                })
                .await
                .unwrap();
            assert_eq!(s2_seq, 1);

            // 3. List sessions -> 2 sessions, s1 sealed & closed_at_ms present, s2 active
            let sessions = audit.list_sessions().await.unwrap();
            assert_eq!(sessions.len(), 2);
            let s1_listed = sessions.iter().find(|s| s.session_id == session1_id).unwrap();
            assert!(s1_listed.sealed);
            assert!(!s1_listed.is_active);
            assert!(s1_listed.closed_at_ms.is_some());
            assert_eq!(s1_listed.record_count, 3);

            // 4. Read closed session #1 via SQLITE_OPEN_READ_ONLY with filters
            let by_kind = audit
                .read_session_records(
                    &session1_id,
                    SessionAuditQuery {
                        stream_kind: Some(AuditStreamKind::LlmRequest),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert_eq!(by_kind.total, 1);
            assert_eq!(by_kind.records[0].seq, 2);

            let by_commit = audit
                .read_session_records(
                    &session1_id,
                    SessionAuditQuery {
                        commit_id: Some("commit_2".into()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert_eq!(by_commit.total, 2);

            let by_search = audit
                .read_session_records(
                    &session1_id,
                    SessionAuditQuery {
                        search: Some("Redoran".into()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert_eq!(by_search.total, 1);
            assert_eq!(by_search.records[0].seq, 3);

            // 5. Read step #2 and verify correlated pair (#3 LlmResponse)
            let step = audit
                .read_session_step(&session1_id, 2)
                .await
                .unwrap()
                .expect("step 2 exists");
            assert_eq!(step.record.stream_kind, AuditStreamKind::LlmRequest);
            assert_eq!(step.correlated.len(), 1);
            assert_eq!(step.correlated[0].seq, 3);
            assert_eq!(step.correlated[0].stream_kind, AuditStreamKind::LlmResponse);

            // Verify read-only open rejects writes on closed file #1
            let ro = SqliteSessionAuditLog::open_readonly(&session1_path).unwrap();
            assert!(
                ro.execute(
                    "INSERT INTO audit_events (seq, wall_ts_ms, game_time_hours, stream_kind, source, summary, raw_json) VALUES (99, 0, 0.0, 'system_notice', 'test', 'bad', '{}')",
                    [],
                )
                .is_err()
            );
        }
        // 6. After Drop, session #2 must also be cleanly sealed on disk
        let ro2 = SqliteSessionAuditLog::open_readonly(&session2_path).unwrap();
        let info2 = SqliteSessionAuditLog::read_info_from_conn(&ro2, &session2_path, false).unwrap();
        assert!(info2.sealed);
        assert!(info2.closed_at_ms.is_some());
        assert_eq!(info2.record_count, 1);

        // 7. Verify planned callbacks fired in exact sequence
        let labels: Vec<String> = cb
            .events
            .lock()
            .unwrap()
            .iter()
            .map(|(l, _)| l.clone())
            .collect();
        assert_eq!(
            labels,
            vec![
                "audit:session_opened",
                "audit:session_sealed",
                "audit:session_opened"
            ]
        );

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
