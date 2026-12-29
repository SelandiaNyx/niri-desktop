//! `StateStore` opening (WAL & in-memory), schema DDL migrations, metadata KV, and WAL
//! checkpointing.
//!
//! Safety invariants:
//! - File-backed stores enforce `0o700` parent directory, `0o600` DB/WAL/SHM modes, and
//!   symlink rejection via `wal_security`.
//! - Schema column upgrades use static allowlisted DDL literals (zero SQL `format!`).
//! - External clipboard BLOB I/O and inline-blob migration live in `blob_storage.rs`.

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};

pub(super) use super::blob_storage::{
    blob_filename_for_payload, clipboard_blob_dir_for_db, should_externalize_clipboard,
};
use super::wal_security::{
    open_sqlite_wal_connection, prepare_wal_db_path, tighten_wal_file_modes,
};
use super::{
    ImmediateTxGuard, MAX_CLIPBOARD_ENTRIES, StateStore, StoreError, has_control_or_bidi,
    invalid_input,
};

const MAX_META_KEY_BYTES: usize = 256;
const MAX_META_VALUE_BYTES: usize = 64 * 1024;

struct ColumnMigration {
    pragma_sql: &'static str,
    col_name: &'static str,
    alter_sql: &'static str,
}

const COLUMN_MIGRATIONS: [ColumnMigration; 6] = [
    ColumnMigration {
        pragma_sql: "PRAGMA table_info(clipboard_entries)",
        col_name: "payload_len",
        alter_sql: "ALTER TABLE clipboard_entries ADD COLUMN payload_len INTEGER",
    },
    ColumnMigration {
        pragma_sql: "PRAGMA table_info(clipboard_entries)",
        col_name: "blob_file",
        alter_sql: "ALTER TABLE clipboard_entries ADD COLUMN blob_file TEXT",
    },
    ColumnMigration {
        pragma_sql: "PRAGMA table_info(clipboard_entries)",
        col_name: "text_preview",
        alter_sql: "ALTER TABLE clipboard_entries ADD COLUMN text_preview TEXT",
    },
    ColumnMigration {
        pragma_sql: "PRAGMA table_info(clipboard_entries)",
        col_name: "width",
        alter_sql: "ALTER TABLE clipboard_entries ADD COLUMN width INTEGER",
    },
    ColumnMigration {
        pragma_sql: "PRAGMA table_info(clipboard_entries)",
        col_name: "height",
        alter_sql: "ALTER TABLE clipboard_entries ADD COLUMN height INTEGER",
    },
    ColumnMigration {
        pragma_sql: "PRAGMA table_info(color_swatches)",
        col_name: "seq",
        alter_sql: "ALTER TABLE color_swatches ADD COLUMN seq INTEGER NOT NULL DEFAULT 0",
    },
];

impl StateStore {
    pub(super) fn begin_immediate(&self) -> Result<ImmediateTxGuard<'_>, StoreError> {
        self.verify_database()?;
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        Ok(ImmediateTxGuard {
            conn: &self.conn,
            committed: false,
        })
    }

    /// Open or create a WAL-mode SQLite database at `path` with `0o700` parent dir, `0o600`
    /// DB/WAL/SHM permissions, and symlink rejection.
    pub fn open_wal(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let path = path.as_ref();
        let db_identity = Some(prepare_wal_db_path(path)?);
        let conn = open_sqlite_wal_connection(path)?;
        let store = Self {
            conn,
            max_clipboard_entries: MAX_CLIPBOARD_ENTRIES,
            db_path: Some(path.to_path_buf()),
            db_identity,
            blob_dir: Some(clipboard_blob_dir_for_db(path)),
        };
        store.verify_database()?;
        store.configure_and_migrate()?;
        store.verify_database()?;
        tighten_wal_file_modes(path)?;
        Ok(store)
    }

    /// Open an isolated in-memory SQLite store for unit and monkey tests.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        let store = Self {
            conn,
            max_clipboard_entries: MAX_CLIPBOARD_ENTRIES,
            db_path: None,
            db_identity: None,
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

    fn configure_and_migrate(&self) -> Result<(), StoreError> {
        self.conn.busy_timeout(Duration::from_millis(2_500))?;
        self.conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA trusted_schema = OFF;
             PRAGMA secure_delete = ON;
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

             CREATE TABLE IF NOT EXISTS ai_destinations (
                 conversation_id TEXT PRIMARY KEY REFERENCES ai_conversations(id) ON DELETE CASCADE,
                 destination TEXT NOT NULL
             );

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

             CREATE TABLE IF NOT EXISTS notification_rule_revision (
                 singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                 generation INTEGER NOT NULL CHECK (generation > 0),
                 undo_tag TEXT
             );
             CREATE TABLE IF NOT EXISTS notification_rule_undo (
                 id TEXT PRIMARY KEY,
                 position INTEGER NOT NULL UNIQUE,
                 rule_json TEXT NOT NULL
             );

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

        // Idempotent schema upgrades via static allowlisted DDL (zero SQL `format!`).
        for mig in &COLUMN_MIGRATIONS {
            self.ensure_static_column(mig)?;
        }

        // Externalization is an optional storage optimization. A failed
        // backup rolls back the batch. It must never disable unrelated
        // notification rules, history or inline clipboard reads.
        if self.migrate_inline_clipboard_blobs().is_err() {
            tracing::warn!("clipboard migration deferred, retaining existing rows");
        }
        self.gc_orphan_blobs();

        Ok(())
    }

    fn ensure_static_column(&self, mig: &ColumnMigration) -> Result<(), StoreError> {
        let mut stmt = self.conn.prepare(mig.pragma_sql)?;
        let mut exists = false;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(1)?;
            if name == mig.col_name {
                exists = true;
                break;
            }
        }
        drop(rows);
        drop(stmt);

        if !exists {
            self.conn.execute(mig.alter_sql, [])?;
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
        if key.is_empty() || key.len() > MAX_META_KEY_BYTES || has_control_or_bidi(key) {
            return Err(invalid_input("invalid metadata key"));
        }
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
        if key.is_empty() || key.len() > MAX_META_KEY_BYTES || has_control_or_bidi(key) {
            return Err(invalid_input("invalid metadata key"));
        }
        if value.len() > MAX_META_VALUE_BYTES {
            return Err(invalid_input("metadata value exceeds 64 KiB limit"));
        }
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
