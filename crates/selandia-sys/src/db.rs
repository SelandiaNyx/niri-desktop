use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, params};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// Persistent SQLite 3.54 WAL store backing clipboard history (`selandia-shell` Omni-Ray)
/// and notification archive.
pub struct StateStore {
    conn: Connection,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardRow {
    pub id: i64,
    pub mime_type: String,
    pub content_hash: String,
    pub payload: Vec<u8>,
    pub pinned: bool,
    pub updated_at_ms: i64,
}

impl StateStore {
    /// Open or create a WAL-mode SQLite database at `path`.
    pub fn open_wal(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let conn = Connection::open(path)?;
        let store = Self { conn };
        store.configure_and_migrate()?;
        Ok(store)
    }

    /// Open an isolated in-memory SQLite store for unit and monkey tests.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        let store = Self { conn };
        store.configure_and_migrate()?;
        Ok(store)
    }

    fn configure_and_migrate(&self) -> Result<(), StoreError> {
        self.conn.busy_timeout(Duration::from_millis(2_500))?;
        self.conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;

             CREATE TABLE IF NOT EXISTS clipboard_entries (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 mime_type TEXT NOT NULL,
                 content_hash TEXT NOT NULL UNIQUE,
                 payload BLOB NOT NULL,
                 pinned INTEGER NOT NULL DEFAULT 0,
                 updated_at_ms INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_clipboard_recent
                 ON clipboard_entries(pinned DESC, updated_at_ms DESC);

             CREATE TABLE IF NOT EXISTS notification_history (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 app_name TEXT NOT NULL,
                 summary TEXT NOT NULL,
                 body TEXT NOT NULL,
                 urgency INTEGER NOT NULL,
                 created_at_ms INTEGER NOT NULL
             );",
        )?;
        Ok(())
    }

    /// Return the linked system SQLite version string (e.g. `"3.54.1"`).
    pub fn sqlite_version(&self) -> Result<String, StoreError> {
        Ok(self
            .conn
            .query_row("SELECT sqlite_version()", [], |row| row.get(0))?)
    }

    /// Upsert a clipboard entry by `content_hash`, bumping `updated_at_ms` on duplicates.
    pub fn upsert_clipboard(
        &self,
        mime_type: &str,
        content_hash: &str,
        payload: &[u8],
        now_ms: i64,
    ) -> Result<i64, StoreError> {
        self.conn.execute(
            "INSERT INTO clipboard_entries (mime_type, content_hash, payload, pinned, updated_at_ms)
             VALUES (?1, ?2, ?3, 0, ?4)
             ON CONFLICT(content_hash) DO UPDATE SET
                 mime_type = excluded.mime_type,
                 payload = excluded.payload,
                 updated_at_ms = excluded.updated_at_ms",
            params![mime_type, content_hash, payload, now_ms],
        )?;
        let id = self.conn.query_row(
            "SELECT id FROM clipboard_entries WHERE content_hash = ?1",
            params![content_hash],
            |r| r.get(0),
        )?;
        Ok(id)
    }

    /// Fetch most recent clipboard items (pinned first, then newest).
    pub fn recent_clipboard(&self, limit: usize) -> Result<Vec<ClipboardRow>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, mime_type, content_hash, payload, pinned, updated_at_ms
             FROM clipboard_entries
             ORDER BY pinned DESC, updated_at_ms DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            Ok(ClipboardRow {
                id: row.get(0)?,
                mime_type: row.get(1)?,
                content_hash: row.get(2)?,
                payload: row.get(3)?,
                pinned: row.get::<_, i64>(4)? != 0,
                updated_at_ms: row.get(5)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_wal_and_binary_blob_persistence_work_cleanly() {
        let path = std::env::temp_dir().join(format!(
            "selandia-sqlite-test-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = StateStore::open_wal(&path).expect("open WAL db");
        let version = store.sqlite_version().expect("sqlite_version");
        assert!(version.starts_with("3."), "unexpected sqlite version {version}");

        store
            .upsert_clipboard("text/plain;charset=utf-8", "hash-utf8", "夜序 Nyx".as_bytes(), 100)
            .unwrap();
        let png_header = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0xff];
        store
            .upsert_clipboard("image/png", "hash-png", &png_header, 200)
            .unwrap();

        let recent = store.recent_clipboard(10).unwrap();
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].mime_type, "image/png");
        assert_eq!(recent[0].payload, png_header);
        assert_eq!(recent[1].payload, "夜序 Nyx".as_bytes());

        drop(store);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }
}
