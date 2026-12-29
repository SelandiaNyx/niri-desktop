//! SQLite WAL persistence (`StateStore`), ring-backed `Sha256Hasher`, and image header sniffer.
//!
//! Stores bounded ring buffers and history under `$XDG_STATE_HOME/niridesk/shell.db`:
//! `clipboard_entries` (500), `notifications` (500), `app_frecency`, `ai_conversations` / `ai_messages`,
//! `color_swatches` (24), `notification_rules`, and `calendar_reminders`, plus header-only
//! `sniff_image_dimensions` (PNG/WebP/JPEG).
//! Does NOT own XDG `.desktop` scanning (`apps_and_store.rs`) or AI HTTP streaming (`ai.rs`).
//! Safety invariants: bounds `text_preview` to 512 chars, enforces `0o700` parent / `0o600`
//! DB/WAL/SHM/blob modes with `O_NOFOLLOW`, caps clipboard payloads at 32 MiB, and streams
//! SHA-256 over bounded chunks.

use std::path::PathBuf;

use rusqlite::Connection;
use thiserror::Error;

mod ai_chat_repo;
pub(crate) use ai_chat_repo::MAX_AI_MESSAGE_BYTES;
mod ai_history;
pub use ai_history::Transcript;
mod blob_migration;
mod blob_storage;
mod clipboard_repo;
mod hash_and_media;
mod notifications_repo;
pub(crate) mod rule_history;
mod reminders_repo;
mod schema_migrations;
mod wal_security;

#[cfg(test)]
mod tests;

pub use ai_chat_repo::{AiConversationRow, AiMessageRow, AppFrecency, ColorSwatchRow};
pub use clipboard_repo::{ClipboardCategory, ClipboardRow, ClipboardSummary};
pub use hash_and_media::{
    Sha256Hasher, extract_safe_http_url, is_safe_http_url, sha256_bytes, sha256_hex,
    sniff_image_dimensions,
};
pub use notifications_repo::{NewNotification, NotificationRow, PreparedNotification};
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

/// Maximum clipboard payload byte length accepted for inline or external blob storage (`32 MiB`).
pub const MAX_CLIPBOARD_PAYLOAD_BYTES: usize = 32 * 1024 * 1024;

/// Maximum number of characters stored in `text_preview` for fast SQLite `LIKE` search.
pub(super) const MAX_TEXT_PREVIEW_CHARS: usize = 512;

/// Canonical 17 Unicode Bidi/BOM/ZWSP format characters stripped from untrusted metadata strings.
pub(super) fn is_bidi_or_invisible(c: char) -> bool {
    crate::text_sanitize::is_bidi_or_invisible_format(c)
}

/// Return `true` if `s` contains any control character or canonical 17-char Bidi/invisible char.
pub(super) fn has_control_or_bidi(s: &str) -> bool {
    s.chars().any(|c| c.is_control() || is_bidi_or_invisible(c))
}

/// Strip control and canonical 17-char Bidi/invisible characters, trim, and cap to `max_chars`.
pub(super) fn sanitize_single_line_text(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|&c| !c.is_control() && !is_bidi_or_invisible(c))
        .collect::<String>()
        .trim()
        .chars()
        .take(max_chars)
        .collect()
}

/// Strip canonical 17-char Bidi/invisible and unsafe control characters (preserving `\n`/`\t`),
/// trim, and cap to `max_chars`.
pub(super) fn sanitize_multiline_text(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|&c| !is_bidi_or_invisible(c) && (!c.is_control() || matches!(c, '\n' | '\t')))
        .collect::<String>()
        .trim()
        .chars()
        .take(max_chars)
        .collect()
}

/// Construct an `InvalidInput` [`StoreError`] with a static/contextual message.
pub(super) fn invalid_input(msg: impl Into<String>) -> StoreError {
    StoreError::Io(std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        msg.into(),
    ))
}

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
    db_identity: Option<(u64, u64)>,
    blob_dir: Option<PathBuf>,
    max_clipboard_entries: usize,
}

impl StateStore {
    fn verify_database(&self) -> Result<(), StoreError> {
        wal_security::verify_connection(&self.conn, self.db_path.as_deref(), self.db_identity)
    }
}

impl Drop for StateStore {
    fn drop(&mut self) {
        if self.verify_database().is_ok() {
            let _ = self.conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
        }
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
