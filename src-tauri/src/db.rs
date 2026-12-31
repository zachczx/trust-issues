use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub target_root: String,
    pub concurrency: usize,
    pub theme: String,
    pub tiny_photo_bytes: u64,
    pub tiny_video_bytes: u64,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            target_root: String::new(),
            concurrency: 2,
            theme: "system".to_string(),
            tiny_photo_bytes: 1024,
            tiny_video_bytes: 10_240,
        }
    }
}

/// Where the window was when it was last closed, in screen pixels. It has its own
/// settings row, since the page saves the whole of `AppSettings`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowPlace {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
}

impl WindowPlace {
    /// Whether its title bar can still be reached on one of the screens, each given
    /// as x, y, width and height.
    pub fn is_reachable(&self, screens: &[(i32, i32, u32, u32)]) -> bool {
        let y = self.y + 16;
        [self.x + 120, self.x + self.width as i32 - 160]
            .iter()
            .any(|&x| {
                screens.iter().any(|&(sx, sy, w, h)| {
                    x >= sx && x < sx + w as i32 && y >= sy && y < sy + h as i32
                })
            })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRecord {
    pub id: String,
    pub target_root: String,
    pub tier: String,
    pub folders: Vec<String>,
    pub status: String,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub total_files: u64,
    pub checked_files: u64,
    pub ok_count: u64,
    pub warn_count: u64,
    pub error_count: u64,
    /// Files and folders the run could not fully check.
    pub unverified_count: u64,
    pub bytes_scanned: u64,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FindingRecord {
    pub id: i64,
    pub run_id: String,
    pub rel_path: String,
    pub folder: String,
    pub ext: String,
    pub media_kind: String,
    pub size_bytes: u64,
    pub mtime_unix: i64,
    pub status: String,
    pub code: String,
    pub message: String,
    pub details_json: String,
    pub checked_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewFinding {
    pub rel_path: String,
    pub folder: String,
    pub ext: String,
    pub media_kind: String,
    pub size_bytes: u64,
    pub mtime_unix: i64,
    pub status: String,
    pub code: String,
    pub message: String,
    pub details_json: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderProgress {
    pub folder: String,
    pub checked: u64,
    pub ok_count: u64,
    pub warn_count: u64,
    pub error_count: u64,
    pub unverified_count: u64,
    pub bytes_scanned: u64,
}

/// What a run has recorded so far.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunTotals {
    pub checked: u64,
    pub ok: u64,
    pub warn: u64,
    pub error: u64,
    pub unverified: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunLogEntry {
    pub id: i64,
    pub run_id: String,
    pub ts: String,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FindingsQuery {
    pub status: Option<String>,
    pub folder: Option<String>,
    pub ext: Option<String>,
    pub code: Option<String>,
    pub q: Option<String>,
    pub limit: Option<u64>,
    pub offset: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FindingsPage {
    pub items: Vec<FindingRecord>,
    pub total: u64,
}

pub struct Database {
    conn: Mutex<Connection>,
    pub path: PathBuf,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create db dir {}", parent.display()))?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("failed to open sqlite db {}", path.display()))?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA busy_timeout = 5000;

            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS runs (
                id TEXT PRIMARY KEY,
                target_root TEXT NOT NULL,
                tier TEXT NOT NULL,
                folders_json TEXT NOT NULL,
                status TEXT NOT NULL,
                started_at TEXT NOT NULL,
                ended_at TEXT,
                total_files INTEGER NOT NULL DEFAULT 0,
                checked_files INTEGER NOT NULL DEFAULT 0,
                ok_count INTEGER NOT NULL DEFAULT 0,
                warn_count INTEGER NOT NULL DEFAULT 0,
                error_count INTEGER NOT NULL DEFAULT 0,
                unverified_count INTEGER NOT NULL DEFAULT 0,
                bytes_scanned INTEGER NOT NULL DEFAULT 0,
                notes TEXT
            );

            CREATE TABLE IF NOT EXISTS findings (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                run_id TEXT NOT NULL,
                rel_path TEXT NOT NULL,
                folder TEXT NOT NULL,
                ext TEXT NOT NULL,
                media_kind TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                mtime_unix INTEGER NOT NULL,
                status TEXT NOT NULL,
                code TEXT NOT NULL,
                message TEXT NOT NULL,
                details_json TEXT NOT NULL,
                checked_at TEXT NOT NULL,
                UNIQUE(run_id, rel_path)
            );

            CREATE INDEX IF NOT EXISTS idx_findings_run_status ON findings(run_id, status);
            CREATE INDEX IF NOT EXISTS idx_findings_run_folder ON findings(run_id, folder);
            CREATE INDEX IF NOT EXISTS idx_findings_run_code ON findings(run_id, code);

            CREATE TABLE IF NOT EXISTS run_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                run_id TEXT NOT NULL,
                ts TEXT NOT NULL,
                level TEXT NOT NULL,
                message TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_run_logs_run ON run_logs(run_id, id);
            ",
        )?;

        // Databases from before runs counted what they could not check.
        let counted: bool = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('runs') WHERE name = 'unverified_count'",
            [],
            |row| Ok(row.get::<_, i64>(0)? > 0),
        )?;
        if !counted {
            conn.execute(
                "ALTER TABLE runs ADD COLUMN unverified_count INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }

        // Mark any stale "running" runs from an interrupted process as "stopped" so they can be resumed.
        conn.execute(
            "UPDATE runs SET status = 'stopped', ended_at = COALESCE(ended_at, ?1) WHERE status = 'running'",
            params![Utc::now().to_rfc3339()],
        )?;

        Ok(Self {
            conn: Mutex::new(conn),
            path: path.to_path_buf(),
        })
    }

    pub fn get_settings(&self) -> Result<AppSettings> {
        let conn = self.conn.lock().unwrap();
        let val: Option<String> = conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'app_settings'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(json) = val {
            if let Ok(parsed) = serde_json::from_str::<AppSettings>(&json) {
                return Ok(parsed);
            }
        }
        Ok(AppSettings::default())
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let json = serde_json::to_string(settings)?;
        conn.execute(
            "INSERT INTO settings(key, value) VALUES ('app_settings', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![json],
        )?;
        Ok(())
    }

    pub fn get_window_place(&self) -> Option<WindowPlace> {
        let conn = self.conn.lock().unwrap();
        let json: String = conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'window'",
                [],
                |row| row.get(0),
            )
            .optional()
            .ok()??;
        serde_json::from_str(&json).ok()
    }

    pub fn save_window_place(&self, place: &WindowPlace) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO settings(key, value) VALUES ('window', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![serde_json::to_string(place)?],
        )?;
        Ok(())
    }

    pub fn create_run(
        &self,
        id: &str,
        target_root: &str,
        tier: &str,
        folders: &[String],
        total_files: u64,
    ) -> Result<RunRecord> {
        let now = Utc::now().to_rfc3339();
        let folders_json = serde_json::to_string(folders)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO runs (id, target_root, tier, folders_json, status, started_at, total_files)
             VALUES (?1, ?2, ?3, ?4, 'running', ?5, ?6)",
            params![id, target_root, tier, folders_json, now, total_files as i64],
        )?;
        Ok(RunRecord {
            id: id.to_string(),
            target_root: target_root.to_string(),
            tier: tier.to_string(),
            folders: folders.to_vec(),
            status: "running".to_string(),
            started_at: now,
            ended_at: None,
            total_files,
            checked_files: 0,
            ok_count: 0,
            warn_count: 0,
            error_count: 0,
            unverified_count: 0,
            bytes_scanned: 0,
            notes: None,
        })
    }

    pub fn mark_run_running(&self, run_id: &str, total_files: u64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE runs SET status = 'running', ended_at = NULL, total_files = ?2 WHERE id = ?1",
            params![run_id, total_files as i64],
        )?;
        Ok(())
    }

    pub fn update_run_progress(&self, run_id: &str, totals: &RunTotals) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE runs
             SET checked_files = ?2, ok_count = ?3, warn_count = ?4, error_count = ?5,
                 unverified_count = ?6, bytes_scanned = ?7
             WHERE id = ?1",
            params![
                run_id,
                totals.checked as i64,
                totals.ok as i64,
                totals.warn as i64,
                totals.error as i64,
                totals.unverified as i64,
                totals.bytes as i64,
            ],
        )?;
        Ok(())
    }

    /// Counts the results that were really saved, which can be fewer than a run
    /// had checked when it was killed.
    pub fn saved_totals(&self, run_id: &str) -> Result<RunTotals> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT COUNT(*),
                    COALESCE(SUM(status = 'ok'), 0),
                    COALESCE(SUM(status = 'warn'), 0),
                    COALESCE(SUM(status = 'error'), 0),
                    COALESCE(SUM(status = 'unverified'), 0),
                    COALESCE(SUM(size_bytes), 0)
             FROM findings WHERE run_id = ?1",
            params![run_id],
            |row| {
                Ok(RunTotals {
                    checked: row.get::<_, i64>(0)? as u64,
                    ok: row.get::<_, i64>(1)? as u64,
                    warn: row.get::<_, i64>(2)? as u64,
                    error: row.get::<_, i64>(3)? as u64,
                    unverified: row.get::<_, i64>(4)? as u64,
                    bytes: row.get::<_, i64>(5)? as u64,
                })
            },
        )
        .map_err(Into::into)
    }

    /// Forgets what a run could not check, so that resuming it tries again.
    pub fn forget_unverified(&self, run_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM findings WHERE run_id = ?1 AND status = 'unverified'",
            params![run_id],
        )?;
        Ok(())
    }

    pub fn finish_run(&self, run_id: &str, status: &str, notes: Option<&str>) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE runs SET status = ?2, ended_at = ?3, notes = ?4 WHERE id = ?1",
            params![run_id, status, now, notes],
        )?;
        Ok(())
    }

    pub fn insert_findings_batch(&self, run_id: &str, items: &[NewFinding]) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let now = Utc::now().to_rfc3339();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO findings
                 (run_id, rel_path, folder, ext, media_kind, size_bytes, mtime_unix, status, code, message, details_json, checked_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(run_id, rel_path) DO UPDATE SET
                   status = excluded.status,
                   code = excluded.code,
                   message = excluded.message,
                   details_json = excluded.details_json,
                   checked_at = excluded.checked_at",
            )?;
            for item in items {
                stmt.execute(params![
                    run_id,
                    item.rel_path,
                    item.folder,
                    item.ext,
                    item.media_kind,
                    item.size_bytes as i64,
                    item.mtime_unix,
                    item.status,
                    item.code,
                    item.message,
                    item.details_json,
                    now,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn checked_paths_for_run(&self, run_id: &str) -> Result<std::collections::HashSet<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT rel_path FROM findings WHERE run_id = ?1")?;
        let rows = stmt.query_map(params![run_id], |row| row.get::<_, String>(0))?;
        let mut out = std::collections::HashSet::new();
        for r in rows {
            out.insert(r?);
        }
        Ok(out)
    }

    pub fn append_log(&self, run_id: &str, level: &str, message: &str) -> Result<RunLogEntry> {
        let ts = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO run_logs (run_id, ts, level, message) VALUES (?1, ?2, ?3, ?4)",
            params![run_id, ts, level, message],
        )?;
        let id = conn.last_insert_rowid();
        Ok(RunLogEntry {
            id,
            run_id: run_id.to_string(),
            ts,
            level: level.to_string(),
            message: message.to_string(),
        })
    }

    pub fn list_runs(&self, limit: usize) -> Result<Vec<RunRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, target_root, tier, folders_json, status, started_at, ended_at,
                    total_files, checked_files, ok_count, warn_count, error_count,
                    unverified_count, bytes_scanned, notes
             FROM runs ORDER BY started_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], Self::map_run_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_run(&self, run_id: &str) -> Result<Option<RunRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, target_root, tier, folders_json, status, started_at, ended_at,
                    total_files, checked_files, ok_count, warn_count, error_count,
                    unverified_count, bytes_scanned, notes
             FROM runs WHERE id = ?1",
            params![run_id],
            Self::map_run_row,
        )
        .optional()
        .map_err(Into::into)
    }

    fn map_run_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RunRecord> {
        let folders_json: String = row.get(3)?;
        let folders: Vec<String> = serde_json::from_str(&folders_json).unwrap_or_default();
        Ok(RunRecord {
            id: row.get(0)?,
            target_root: row.get(1)?,
            tier: row.get(2)?,
            folders,
            status: row.get(4)?,
            started_at: row.get(5)?,
            ended_at: row.get(6)?,
            total_files: row.get::<_, i64>(7)? as u64,
            checked_files: row.get::<_, i64>(8)? as u64,
            ok_count: row.get::<_, i64>(9)? as u64,
            warn_count: row.get::<_, i64>(10)? as u64,
            error_count: row.get::<_, i64>(11)? as u64,
            unverified_count: row.get::<_, i64>(12)? as u64,
            bytes_scanned: row.get::<_, i64>(13)? as u64,
            notes: row.get(14)?,
        })
    }

    pub fn get_folder_progress(&self, run_id: &str) -> Result<Vec<FolderProgress>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT folder,
                    COUNT(*) as checked,
                    SUM(CASE WHEN status = 'ok' THEN 1 ELSE 0 END) as ok_count,
                    SUM(CASE WHEN status = 'warn' THEN 1 ELSE 0 END) as warn_count,
                    SUM(CASE WHEN status = 'error' THEN 1 ELSE 0 END) as error_count,
                    SUM(CASE WHEN status = 'unverified' THEN 1 ELSE 0 END) as unverified_count,
                    SUM(size_bytes) as bytes_scanned
             FROM findings
             WHERE run_id = ?1
             GROUP BY folder
             ORDER BY folder ASC",
        )?;
        let rows = stmt.query_map(params![run_id], |row| {
            Ok(FolderProgress {
                folder: row.get(0)?,
                checked: row.get::<_, i64>(1)? as u64,
                ok_count: row.get::<_, i64>(2)? as u64,
                warn_count: row.get::<_, i64>(3)? as u64,
                error_count: row.get::<_, i64>(4)? as u64,
                unverified_count: row.get::<_, i64>(5)? as u64,
                bytes_scanned: row.get::<_, i64>(6)? as u64,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_run_logs(&self, run_id: &str, limit: usize) -> Result<Vec<RunLogEntry>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, run_id, ts, level, message
             FROM run_logs WHERE run_id = ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![run_id, limit as i64], |row| {
            Ok(RunLogEntry {
                id: row.get(0)?,
                run_id: row.get(1)?,
                ts: row.get(2)?,
                level: row.get(3)?,
                message: row.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        out.reverse();
        Ok(out)
    }

    pub fn query_findings(&self, run_id: &str, q: &FindingsQuery) -> Result<FindingsPage> {
        let conn = self.conn.lock().unwrap();
        let mut where_clauses = vec!["run_id = ?1".to_string()];
        let mut bind_values: Vec<String> = vec![run_id.to_string()];

        if let Some(status) = q.status.as_deref().filter(|s| !s.is_empty() && *s != "all") {
            if status == "issues" {
                where_clauses.push("status != 'ok'".to_string());
            } else {
                bind_values.push(status.to_string());
                where_clauses.push(format!("status = ?{}", bind_values.len()));
            }
        }
        if let Some(folder) = q.folder.as_deref().filter(|s| !s.is_empty() && *s != "all") {
            bind_values.push(folder.to_string());
            where_clauses.push(format!("folder = ?{}", bind_values.len()));
        }
        if let Some(ext) = q.ext.as_deref().filter(|s| !s.is_empty() && *s != "all") {
            bind_values.push(ext.to_lowercase());
            where_clauses.push(format!("ext = ?{}", bind_values.len()));
        }
        if let Some(code) = q.code.as_deref().filter(|s| !s.is_empty() && *s != "all") {
            bind_values.push(code.to_string());
            where_clauses.push(format!("code = ?{}", bind_values.len()));
        }
        if let Some(search) = q.q.as_deref().filter(|s| !s.trim().is_empty()) {
            bind_values.push(format!("%{}%", search.trim()));
            let idx = bind_values.len();
            where_clauses.push(format!(
                "(rel_path LIKE ?{idx} OR message LIKE ?{idx} OR code LIKE ?{idx})"
            ));
        }

        let where_sql = where_clauses.join(" AND ");
        let count_sql = format!("SELECT COUNT(*) FROM findings WHERE {where_sql}");
        let total: u64 = conn.query_row(
            &count_sql,
            rusqlite::params_from_iter(bind_values.iter()),
            |row| Ok(row.get::<_, i64>(0)? as u64),
        )?;

        let limit = q.limit.unwrap_or(200).min(2000) as i64;
        let offset = q.offset.unwrap_or(0) as i64;
        let select_sql = format!(
            "SELECT id, run_id, rel_path, folder, ext, media_kind, size_bytes, mtime_unix,
                    status, code, message, details_json, checked_at
             FROM findings
             WHERE {where_sql}
             ORDER BY CASE status WHEN 'error' THEN 0 WHEN 'unverified' THEN 1 WHEN 'warn' THEN 2 ELSE 3 END, rel_path ASC
             LIMIT {limit} OFFSET {offset}"
        );
        let mut stmt = conn.prepare(&select_sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(bind_values.iter()), |row| {
            Ok(FindingRecord {
                id: row.get(0)?,
                run_id: row.get(1)?,
                rel_path: row.get(2)?,
                folder: row.get(3)?,
                ext: row.get(4)?,
                media_kind: row.get(5)?,
                size_bytes: row.get::<_, i64>(6)? as u64,
                mtime_unix: row.get(7)?,
                status: row.get(8)?,
                code: row.get(9)?,
                message: row.get(10)?,
                details_json: row.get(11)?,
                checked_at: row.get(12)?,
            })
        })?;
        let mut items = Vec::new();
        for r in rows {
            items.push(r?);
        }
        Ok(FindingsPage { items, total })
    }

    pub fn export_findings_csv(&self, run_id: &str, only_issues: bool) -> Result<String> {
        let conn = self.conn.lock().unwrap();
        let sql = if only_issues {
            "SELECT status, code, folder, ext, media_kind, size_bytes, rel_path, message, checked_at
             FROM findings WHERE run_id = ?1 AND status != 'ok'
             ORDER BY CASE status WHEN 'error' THEN 0 WHEN 'unverified' THEN 1 ELSE 2 END, rel_path ASC"
        } else {
            "SELECT status, code, folder, ext, media_kind, size_bytes, rel_path, message, checked_at
             FROM findings WHERE run_id = ?1
             ORDER BY CASE status WHEN 'error' THEN 0 WHEN 'unverified' THEN 1 WHEN 'warn' THEN 2 ELSE 3 END, rel_path ASC"
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(params![run_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
            ))
        })?;
        let mut out = String::from(
            "status,code,folder,ext,media_kind,size_bytes,rel_path,message,checked_at\n",
        );
        for r in rows {
            let (status, code, folder, ext, kind, size, rel, msg, ts) = r?;
            out.push_str(&format!(
                "{},{},{},{},{},{},{},{},{}\n",
                csv_escape(&status),
                csv_escape(&code),
                csv_escape(&folder),
                csv_escape(&ext),
                csv_escape(&kind),
                size,
                csv_escape(&rel),
                csv_escape(&msg),
                csv_escape(&ts),
            ));
        }
        Ok(out)
    }
}

fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_files::TempDir;

    #[test]
    fn opens_a_database_from_before_unverified_counts() {
        let dir = TempDir::new();
        let path = dir.path().join("audit.db");
        {
            let db = Database::open(&path).unwrap();
            db.create_run("old", "X:\\Photos", "tier1", &[], 3).unwrap();
            let conn = db.conn.lock().unwrap();
            conn.execute("ALTER TABLE runs DROP COLUMN unverified_count", [])
                .unwrap();
        }

        let db = Database::open(&path).unwrap();

        let run = db.get_run("old").unwrap().unwrap();
        assert_eq!((run.total_files, run.unverified_count), (3, 0));
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;

    #[test]
    fn a_window_on_a_screen_that_is_gone_is_not_put_back() {
        let place = WindowPlace {
            x: -1800,
            y: 40,
            width: 1360,
            height: 840,
            maximized: false,
        };
        let main = (0, 0, 1920, 1080);
        assert!(place.is_reachable(&[main, (-1920, 0, 1920, 1080)]));
        assert!(!place.is_reachable(&[main]));
        // Half off the left edge, its right end can still be dragged.
        assert!(WindowPlace { x: -600, ..place }.is_reachable(&[main]));
        // Its title bar is above the screen.
        assert!(
            !WindowPlace {
                x: 100,
                y: -200,
                ..place
            }
            .is_reachable(&[main])
        );
    }
}
