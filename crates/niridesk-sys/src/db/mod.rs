//! SQLite WAL persistence (`StateStore`), pure-Rust FIPS 180-4 `Sha256Hasher`, and image header sniffer.
//!
//! Stores bounded ring buffers and history under `$XDG_STATE_HOME/niridesk/shell.db`:
//! `clipboard_entries` (500), `notifications` (500), `app_frecency`, `ai_conversations` / `ai_messages`,
//! `color_swatches` (24), `notification_rules`, and `calendar_reminders`, plus header-only
//! `sniff_image_dimensions` (PNG/WebP/JPEG).
//! Does NOT own XDG `.desktop` scanning (`apps_and_store.rs`) or AI HTTP streaming (`ai.rs`).
//! Safety invariants: bounds `text_preview` to 512 chars and streams SHA-256 over fixed stack buffers.

use std::path::PathBuf;

use rusqlite::Connection;
use thiserror::Error;

mod ai_chat_repo;
mod clipboard_repo;
mod hash_and_media;
mod notifications_repo;
mod reminders_repo;
mod schema_migrations;

#[cfg(test)]
mod tests;

pub use ai_chat_repo::{AiConversationRow, AiMessageRow, AppFrecency, ColorSwatchRow};
pub use clipboard_repo::{ClipboardCategory, ClipboardRow, ClipboardSummary};
pub use hash_and_media::{
    Sha256Hasher, extract_safe_http_url, is_safe_http_url, sha256_bytes, sha256_hex,
    sniff_image_dimensions,
};
pub use notifications_repo::{NewNotification, NotificationRow};
pub use reminders_repo::CalendarReminderRow;

/// Default maximum number of clipboard entries retained in the ring buffer
/// (unpinned oldest entries are pruned automatically once exceeded).
pub const MAX_CLIPBOARD_ENTRIES: usize = 500;

/// Default maximum number of notifications retained in the SQLite archive.
pub const MAX_NOTIFICATION_ENTRIES: usize = 500;

/// Default maximum number of picked color swatches retained in the ring buffer.
pub const MAX_COLOR_SWATCHES: usize = 24;

/// Clipboard payloads strictly larger than this threshold (or any `image/*` payload) are stored
/// as `0600` content-addressed files under the sibling `clipboard_blobs/` directory on file-backed
/// WAL stores, keeping `shell.db` compact while preserving `payload BLOB NOT NULL`.
pub const EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES: usize = 16 * 1024;

/// Maximum number of characters stored in `text_preview` for fast SQLite `LIKE` search.
pub(super) const MAX_TEXT_PREVIEW_CHARS: usize = 512;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Resolve `~/.local/state/niridesk/shell.db` (honoring `$XDG_STATE_HOME`).
pub fn default_state_db_path() -> PathBuf {
    state_root_dir().join("shell.db")
}

/// Resolve `~/.local/state/niridesk` (honoring `$XDG_STATE_HOME`, `$HOME`, `getpwuid_r`,
/// or a UID-private `0700` fallback directory — never shared `/tmp/niridesk-state`).
pub fn state_root_dir() -> PathBuf {
    crate::fs_safe::resolve_xdg_dir_private_fallback(
        "XDG_STATE_HOME",
        ".local/state",
        "niridesk-state",
    )
    .join("niridesk")
}

pub struct StateStore {
    conn: Connection,
    db_path: Option<PathBuf>,
    blob_dir: Option<PathBuf>,
    max_clipboard_entries: usize,
}

impl Drop for StateStore {
    fn drop(&mut self) {
        let _ = self.conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
    }
}

struct ImmediateTxGuard<'a> {
    conn: &'a Connection,
    committed: bool,
}

impl ImmediateTxGuard<'_> {
    fn commit(mut self) -> Result<(), rusqlite::Error> {
        self.conn.execute_batch("COMMIT;")?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for ImmediateTxGuard<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let _ = self.conn.execute_batch("ROLLBACK;");
        }
    }
}
