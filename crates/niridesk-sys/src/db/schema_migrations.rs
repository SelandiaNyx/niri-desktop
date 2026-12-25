//! `StateStore` opening (WAL & in-memory), schema DDL migrations, external clipboard blob
//! directory I/O, inline-blob migration backup/vacuum, metadata KV, and WAL checkpointing.
//!
//! Safety invariant: `clipboard_blobs/` files are written atomically with `0o600` permissions
//! and strict filename validation against path traversal.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};

use super::hash_and_media::sha256_hex;
use super::{
    EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES, ImmediateTxGuard, MAX_CLIPBOARD_ENTRIES, StateStore,
    StoreError,
};

pub(super) fn clipboard_blob_dir_for_db(db_path: &Path) -> PathBuf {
    let parent = db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = db_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("shell.db");
    if file_name == "shell.db" {
        parent.join("clipboard_blobs")
    } else {
        parent.join(format!("{file_name}.blobs"))
    }
}

fn is_valid_blob_filename(name: &str) -> bool {
    let Some(hex) = name.strip_suffix(".blob") else {
        return false;
    };
    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(super) fn blob_filename_for_payload(content_hash: &str, payload: &[u8]) -> String {
    if content_hash.len() == 64
        && content_hash
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        format!("{content_hash}.blob")
    } else {
        format!("{}.blob", sha256_hex(payload))
    }
}

pub(super) fn should_externalize_clipboard(mime_type: &str, payload: &[u8]) -> bool {
    !payload.is_empty()
        && (payload.len() > EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES
            || mime_type.starts_with("image/"))
}


impl StateStore {
    pub(super) fn begin_immediate(&self) -> Result<ImmediateTxGuard<'_>, StoreError> {
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        Ok(ImmediateTxGuard {
            conn: &self.conn,
            committed: false,
        })
    }

    /// Open or create a WAL-mode SQLite database at `path` (creating parent directories if needed).
    pub fn open_wal(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        let store = Self {
            conn,
            max_clipboard_entries: MAX_CLIPBOARD_ENTRIES,
            db_path: Some(path.to_path_buf()),
            blob_dir: Some(clipboard_blob_dir_for_db(path)),
        };
        store.configure_and_migrate()?;
        Ok(store)
    }

    /// Open an isolated in-memory SQLite store for unit and monkey tests.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        let store = Self {
            conn,
            max_clipboard_entries: MAX_CLIPBOARD_ENTRIES,
            db_path: None,
            blob_dir: None,
        };
        store.configure_and_migrate()?;
        Ok(store)
    }

    /// Return the external clipboard BLOB directory for file-backed WAL stores (`None` in-memory).
    pub fn clipboard_blob_dir(&self) -> Option<&Path> {
        self.blob_dir.as_deref()
    }

    /// Override the ring-prune capacity (default `500`), primarily for deterministic ring tests.
    pub fn set_max_clipboard_entries(&mut self, max_entries: usize) {
        self.max_clipboard_entries = max_entries.max(1);
    }

    pub(super) fn write_external_blob(&self, file_name: &str, payload: &[u8]) -> Result<(), StoreError> {
        let Some(dir) = self.blob_dir.as_deref() else {
            return Ok(());
        };
        if !is_valid_blob_filename(file_name) {
            return Err(StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid clipboard blob filename",
            )));
        }
        crate::fs_safe::ensure_owned_private_dir(dir)?;
        let target = dir.join(file_name);
        if let Ok(meta) = std::fs::symlink_metadata(&target)
            && !meta.file_type().is_symlink()
            && meta.is_file()
            && meta.len() == payload.len() as u64
        {
            return Ok(());
        }
        crate::fs_safe::atomic_write_bytes_strict(&target, payload, 0o600, true)?;
        Ok(())
    }

    pub(super) fn read_external_blob(&self, file_name: &str) -> Result<Option<Vec<u8>>, StoreError> {
        let Some(dir) = self.blob_dir.as_deref() else {
            return Ok(None);
        };
        if !is_valid_blob_filename(file_name) {
            return Ok(None);
        }
        let target = dir.join(file_name);
        match crate::fs_safe::read_bytes_bounded_strict(&target, 32 * 1024 * 1024, true) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidInput
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(StoreError::Io(e)),
        }
    }

    pub(super) fn remove_unreferenced_blobs(&self, candidates: &[String]) {
        let Some(dir) = self.blob_dir.as_deref() else {
            return;
        };
        for file_name in candidates {
            if !is_valid_blob_filename(file_name) {
                continue;
            }
            let still_used: bool = self
                .conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM clipboard_entries WHERE blob_file = ?1)",
                    params![file_name],
                    |r| r.get::<_, i64>(0),
                )
                .map(|v| v != 0)
                .unwrap_or(true);
            if still_used {
                continue;
            }
            let target = dir.join(file_name);
            if let Ok(meta) = std::fs::symlink_metadata(&target)
                && !meta.file_type().is_symlink()
                && meta.is_file()
            {
                let _ = std::fs::remove_file(&target);
            }
        }
    }

    fn gc_orphan_blobs(&self) {
        let Some(dir) = self.blob_dir.as_deref() else {
            return;
        };
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut live: std::collections::HashSet<String> = std::collections::HashSet::new();
        if let Ok(mut stmt) = self
            .conn
            .prepare("SELECT blob_file FROM clipboard_entries WHERE blob_file IS NOT NULL")
            && let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0))
        {
            for name in rows.flatten() {
                live.insert(name);
            }
        } else {
            return;
        }
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !is_valid_blob_filename(name) || live.contains(name) {
                continue;
            }
            if let Ok(meta) = std::fs::symlink_metadata(&path)
                && !meta.file_type().is_symlink()
                && meta.is_file()
            {
                let _ = std::fs::remove_file(&path);
            }
        }
    }

    fn backup_db_before_blob_migration(&self) -> Result<(), StoreError> {
        let Some(db_path) = self.db_path.as_deref() else {
            return Ok(());
        };
        let bak_path = PathBuf::from(format!("{}.pre-phase0.bak", db_path.display()));
        if std::fs::symlink_metadata(&bak_path).is_ok() {
            return Ok(());
        }
        // Flush any pending WAL frames into the main DB file before snapshotting.
        let _ = self.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        if let Ok(bytes) = crate::fs_safe::read_bytes_bounded_strict(db_path, 64 * 1024 * 1024, true) {
            crate::fs_safe::atomic_write_bytes_strict(&bak_path, &bytes, 0o600, true)?;
        }
        Ok(())
    }

    fn migrate_inline_clipboard_blobs(&self) -> Result<(), StoreError> {
        if self.blob_dir.is_none() {
            return Ok(());
        }
        let threshold = EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES as i64;
        let pending_ids: Vec<i64> = {
            let mut stmt = self.conn.prepare(
                "SELECT id FROM clipboard_entries
                 WHERE blob_file IS NULL
                   AND LENGTH(payload) > 0
                   AND (LENGTH(payload) > ?1 OR mime_type LIKE 'image/%')",
            )?;
            let rows = stmt.query_map(params![threshold], |r| r.get::<_, i64>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        if pending_ids.is_empty() {
            return Ok(());
        }

        self.backup_db_before_blob_migration()?;

        let mut migrated = 0usize;
        for id in pending_ids {
            let row_data: Option<(String, Vec<u8>)> = self
                .conn
                .query_row(
                    "SELECT content_hash, payload FROM clipboard_entries
                     WHERE id = ?1 AND blob_file IS NULL",
                    params![id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((content_hash, payload)) = row_data else {
                continue;
            };
            if payload.is_empty() {
                continue;
            }
            let file_name = blob_filename_for_payload(&content_hash, &payload);
            self.write_external_blob(&file_name, &payload)?;
            let tx = self.begin_immediate()?;
            // Preserve `payload BLOB NOT NULL` by storing an empty BLOB `X''` alongside `payload_len`
            // and `blob_file` rather than `NULL`.
            self.conn.execute(
                "UPDATE clipboard_entries
                 SET payload = X'', payload_len = ?1, blob_file = ?2
                 WHERE id = ?3 AND blob_file IS NULL",
                params![payload.len() as i64, &file_name, id],
            )?;
            tx.commit()?;
            migrated += 1;
        }

        if migrated > 0 {
            let _ = self
                .conn
                .execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);");
        }
        Ok(())
    }

    fn configure_and_migrate(&self) -> Result<(), StoreError> {
        self.conn.busy_timeout(Duration::from_millis(2_500))?;
        self.conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA cache_size = -1024;
             PRAGMA wal_autocheckpoint = 1000;
             PRAGMA temp_store = MEMORY;

             CREATE TABLE IF NOT EXISTS kv_meta (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );

             CREATE TABLE IF NOT EXISTS clipboard_entries (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 mime_type TEXT NOT NULL,
                 content_hash TEXT NOT NULL UNIQUE,
                 payload BLOB NOT NULL,
                 payload_len INTEGER,
                 blob_file TEXT,
                 text_preview TEXT,
                 width INTEGER,
                 height INTEGER,
                 pinned INTEGER NOT NULL DEFAULT 0,
                 updated_at_ms INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_clipboard_recent
                 ON clipboard_entries(pinned DESC, updated_at_ms DESC);
             CREATE INDEX IF NOT EXISTS idx_clipboard_recent_v2
                 ON clipboard_entries(pinned DESC, updated_at_ms DESC, id DESC);

             CREATE TABLE IF NOT EXISTS notifications (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 external_id INTEGER,
                 app_name TEXT NOT NULL,
                 app_icon TEXT NOT NULL DEFAULT '',
                 summary TEXT NOT NULL,
                 body TEXT NOT NULL,
                 category TEXT NOT NULL DEFAULT '',
                 urgency INTEGER NOT NULL DEFAULT 1,
                 actions_json TEXT NOT NULL DEFAULT '[]',
                 timestamp_ms INTEGER NOT NULL,
                 is_read INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS idx_notifications_time
                 ON notifications(timestamp_ms DESC, id DESC);
             CREATE INDEX IF NOT EXISTS idx_notifications_unread
                 ON notifications(is_read, timestamp_ms DESC);
             CREATE INDEX IF NOT EXISTS idx_notifications_unread_v2
                 ON notifications(is_read, timestamp_ms DESC, id DESC);

             CREATE TABLE IF NOT EXISTS notification_history (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 app_name TEXT NOT NULL,
                 summary TEXT NOT NULL,
                 body TEXT NOT NULL,
                 urgency INTEGER NOT NULL,
                 created_at_ms INTEGER NOT NULL
             );

             CREATE TABLE IF NOT EXISTS app_frecency (
                 desktop_id TEXT PRIMARY KEY,
                 launch_count INTEGER NOT NULL DEFAULT 0,
                 last_launched_ms INTEGER NOT NULL DEFAULT 0
             );

             CREATE TABLE IF NOT EXISTS ai_conversations (
                 id TEXT PRIMARY KEY,
                 profile_id TEXT NOT NULL,
                 title TEXT NOT NULL,
                 model TEXT NOT NULL DEFAULT '',
                 system_prompt TEXT NOT NULL DEFAULT '',
                 created_at_ms INTEGER NOT NULL,
                 updated_at_ms INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_ai_conversations_updated
                 ON ai_conversations(updated_at_ms DESC);

             CREATE TABLE IF NOT EXISTS ai_messages (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 conversation_id TEXT NOT NULL REFERENCES ai_conversations(id) ON DELETE CASCADE,
                 role TEXT NOT NULL,
                 content TEXT NOT NULL,
                 created_at_ms INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_ai_messages_conv
                 ON ai_messages(conversation_id, id ASC);

             CREATE TABLE IF NOT EXISTS color_swatches (
                 hex TEXT PRIMARY KEY,
                 r INTEGER NOT NULL,
                 g INTEGER NOT NULL,
                 b INTEGER NOT NULL,
                 a INTEGER NOT NULL DEFAULT 255,
                 picked_at_ms INTEGER NOT NULL,
                 seq INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS idx_color_swatches_recent
                 ON color_swatches(picked_at_ms DESC, seq DESC);

             CREATE TABLE IF NOT EXISTS notification_rules (
                 id TEXT PRIMARY KEY,
                 position INTEGER NOT NULL,
                 rule_json TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_notification_rules_pos
                 ON notification_rules(position ASC);

             CREATE TABLE IF NOT EXISTS calendar_reminders (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 date_ymd TEXT NOT NULL,
                 time_hhmm TEXT,
                 title TEXT NOT NULL,
                 done INTEGER NOT NULL DEFAULT 0,
                 notified INTEGER NOT NULL DEFAULT 0,
                 created_at_ms INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_calendar_reminders_date
                 ON calendar_reminders(date_ymd ASC, done ASC, time_hhmm ASC, id ASC);",
        )?;

        // Idempotent schema upgrade if `clipboard_entries` existed from an earlier schema without dimension/blob columns.
        self.ensure_column("clipboard_entries", "payload_len", "INTEGER")?;
        self.ensure_column("clipboard_entries", "blob_file", "TEXT")?;
        self.ensure_column("clipboard_entries", "text_preview", "TEXT")?;
        self.ensure_column("clipboard_entries", "width", "INTEGER")?;
        self.ensure_column("clipboard_entries", "height", "INTEGER")?;
        self.ensure_column("color_swatches", "seq", "INTEGER NOT NULL DEFAULT 0")?;

        self.migrate_inline_clipboard_blobs()?;
        self.gc_orphan_blobs();

        Ok(())
    }

    fn ensure_column(&self, table: &str, col: &str, sql_type: &str) -> Result<(), StoreError> {
        let pragma = format!("PRAGMA table_info({table})");
        let mut stmt = self.conn.prepare(&pragma)?;
        let mut exists = false;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(1)?;
            if name == col {
                exists = true;
                break;
            }
        }
        drop(rows);
        drop(stmt);

        if !exists {
            let alter = format!("ALTER TABLE {table} ADD COLUMN {col} {sql_type}");
            self.conn.execute(&alter, [])?;
        }
        Ok(())
    }

    /// Return the linked system SQLite version string (e.g. `"3.54.1"`).
    pub fn sqlite_version(&self) -> Result<String, StoreError> {
        Ok(self
            .conn
            .query_row("SELECT sqlite_version()", [], |row| row.get(0))?)
    }

    /// Read a persistent metadata key from `kv_meta`.
    pub fn get_meta(&self, key: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM kv_meta WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Write a persistent metadata key into `kv_meta`.
    pub fn set_meta(&self, key: &str, value: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO kv_meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Run a best-effort non-blocking passive WAL checkpoint and planner statistics update.
    pub fn checkpoint_wal_passive(&self) -> Result<(), StoreError> {
        self.conn
            .execute_batch("PRAGMA wal_checkpoint(PASSIVE); PRAGMA optimize;")?;
        Ok(())
    }


}
