use std::collections::HashMap;
use std::env;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Default maximum number of clipboard entries retained in the ring buffer
/// (unpinned oldest entries are pruned automatically once exceeded).
pub const MAX_CLIPBOARD_ENTRIES: usize = 500;

/// Maximum number of characters stored in `text_preview` for fast SQLite `LIKE` search.
const MAX_TEXT_PREVIEW_CHARS: usize = 512;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Resolve `~/.local/state/selandia-niri/shell.db` (honoring `$XDG_STATE_HOME`).
pub fn default_state_db_path() -> PathBuf {
    state_root_dir().join("shell.db")
}

/// Resolve `~/.local/state/selandia-niri` (honoring `$XDG_STATE_HOME`).
pub fn state_root_dir() -> PathBuf {
    if let Some(dir) = env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("selandia-niri");
    }
    if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join(".local/state/selandia-niri");
    }
    PathBuf::from("/tmp/selandia-niri-state")
}

/// Pure-Rust FIPS 180-4 SHA-256 digest returning 32 raw bytes.
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let full_chunks = data.len() / 64;

    let compress = |state: &mut [u32; 8], block: &[u8; 64]| {
        let mut w = [0_u32; 64];
        for (i, word) in w.iter_mut().take(16).enumerate() {
            let off = i * 4;
            *word = u32::from_be_bytes([block[off], block[off + 1], block[off + 2], block[off + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(hh);
    };

    for idx in 0..full_chunks {
        let slice = &data[idx * 64..(idx + 1) * 64];
        let mut block = [0_u8; 64];
        block.copy_from_slice(slice);
        compress(&mut h, &block);
    }

    let rem = &data[full_chunks * 64..];
    let mut tail = [0_u8; 128];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;

    if rem.len() < 56 {
        tail[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let mut b0 = [0_u8; 64];
        b0.copy_from_slice(&tail[..64]);
        compress(&mut h, &b0);
    } else {
        tail[120..128].copy_from_slice(&bit_len.to_be_bytes());
        let mut b0 = [0_u8; 64];
        let mut b1 = [0_u8; 64];
        b0.copy_from_slice(&tail[..64]);
        b1.copy_from_slice(&tail[64..128]);
        compress(&mut h, &b0);
        compress(&mut h, &b1);
    }

    let mut out = [0_u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Lowercase 64-char hex SHA-256 digest.
pub fn sha256_hex(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = sha256_bytes(data);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Sniff `(width, height)` pixel dimensions from PNG, WebP, or JPEG headers without pixel decode.
/// Safely returns `None` on truncated, corrupt, or non-image payloads.
pub fn sniff_image_dimensions(mime_type: &str, bytes: &[u8]) -> Option<(u32, u32)> {
    // 1. PNG (`\x89PNG\r\n\x1a\n` + 4-byte len + `IHDR` + u32 width + u32 height = 24 bytes)
    if bytes.len() >= 24
        && &bytes[0..8] == b"\x89PNG\r\n\x1a\n"
        && &bytes[12..16] == b"IHDR"
    {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }

    // 2. WebP (`RIFF....WEBP`)
    if bytes.len() >= 30 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        match &bytes[12..16] {
            b"VP8 " if bytes.len() >= 30 && bytes[23..26] == [0x9d, 0x01, 0x2a] => {
                let w = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3fff);
                let h = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3fff);
                if w > 0 && h > 0 {
                    return Some((w, h));
                }
            }
            b"VP8L" if bytes.len() >= 25 && bytes[20] == 0x2f => {
                let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
                let w = (bits & 0x3fff) + 1;
                let h = ((bits >> 14) & 0x3fff) + 1;
                return Some((w, h));
            }
            b"VP8X" if bytes.len() >= 30 => {
                let w = (u32::from(bytes[24])
                    | (u32::from(bytes[25]) << 8)
                    | (u32::from(bytes[26]) << 16))
                    + 1;
                let h = (u32::from(bytes[27])
                    | (u32::from(bytes[28]) << 8)
                    | (u32::from(bytes[29]) << 16))
                    + 1;
                return Some((w, h));
            }
            _ => {}
        }
    }

    // 3. JPEG (`\xff\xd8` SOI marker scan for SOF markers)
    if (mime_type.contains("jpeg") || mime_type.contains("jpg") || bytes.starts_with(&[0xff, 0xd8]))
        && bytes.len() >= 11
        && bytes[0] == 0xff
        && bytes[1] == 0xd8
    {
        let mut pos = 2_usize;
        while pos + 8 < bytes.len() {
            if bytes[pos] != 0xff {
                pos += 1;
                continue;
            }
            while pos < bytes.len() && bytes[pos] == 0xff {
                pos += 1;
            }
            if pos >= bytes.len() {
                break;
            }
            let marker = bytes[pos];
            pos += 1;
            if marker == 0xd8 || marker == 0xd9 || (0xd0..=0xd7).contains(&marker) || marker == 0x01
            {
                continue;
            }
            if pos + 2 > bytes.len() {
                break;
            }
            let seg_len = usize::from(u16::from_be_bytes([bytes[pos], bytes[pos + 1]]));
            if seg_len < 2 || pos + seg_len > bytes.len() {
                break;
            }
            if matches!(
                marker,
                0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf
            ) && seg_len >= 7
            {
                let h = u32::from(u16::from_be_bytes([bytes[pos + 3], bytes[pos + 4]]));
                let w = u32::from(u16::from_be_bytes([bytes[pos + 5], bytes[pos + 6]]));
                if w > 0 && h > 0 {
                    return Some((w, h));
                }
            }
            pos += seg_len;
        }
    }

    None
}

fn extract_text_preview(mime_type: &str, payload: &[u8]) -> Option<String> {
    if mime_type.starts_with("image/") {
        return None;
    }
    let text = std::str::from_utf8(payload).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some(String::new());
    }
    let preview: String = trimmed.chars().take(MAX_TEXT_PREVIEW_CHARS).collect();
    Some(preview)
}

/// Persistent SQLite 3.54 WAL store backing clipboard history (`selandia-shell` Omni-Ray),
/// notification archive, and XDG application launch frecency.
pub struct StateStore {
    conn: Connection,
    max_clipboard_entries: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardRow {
    pub id: i64,
    pub mime_type: String,
    pub content_hash: String,
    pub payload: Vec<u8>,
    pub text_preview: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub pinned: bool,
    pub updated_at_ms: i64,
}

impl ClipboardRow {
    /// Return `(width, height)` when the clipboard entry is an image with parsed dimensions.
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        self.width.zip(self.height)
    }
}

/// Input record for inserting a desktop notification into SQLite history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewNotification {
    pub external_id: Option<u32>,
    pub app_name: String,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub category: String,
    pub urgency: u8,
    /// Pairs of `(action_key, localized_label)`.
    pub actions: Vec<(String, String)>,
    pub timestamp_ms: i64,
    pub read: bool,
}

/// Stored desktop notification row read from SQLite WAL archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationRow {
    pub id: i64,
    pub external_id: Option<u32>,
    pub app_name: String,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub category: String,
    pub urgency: u8,
    pub actions: Vec<(String, String)>,
    pub timestamp_ms: i64,
    pub read: bool,
}

/// Frecency metadata for an installed XDG `.desktop` entry.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AppFrecency {
    pub launch_count: u64,
    pub last_launched_ms: i64,
}

impl AppFrecency {
    /// Compute time-decayed frecency score relative to `now_ms`.
    pub fn score(&self, now_ms: i64) -> f64 {
        let age_hours = ((now_ms.saturating_sub(self.last_launched_ms)) as f64) / 3_600_000.0;
        let recency_weight = if age_hours <= 4.0 {
            4.0
        } else if age_hours <= 24.0 {
            2.5
        } else if age_hours <= 168.0 {
            1.5
        } else {
            0.8
        };
        ((self.launch_count as f64).ln_1p() * 25.0) * recency_weight
    }
}

impl StateStore {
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
        };
        store.configure_and_migrate()?;
        Ok(store)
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

             CREATE TABLE IF NOT EXISTS kv_meta (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );

             CREATE TABLE IF NOT EXISTS clipboard_entries (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 mime_type TEXT NOT NULL,
                 content_hash TEXT NOT NULL UNIQUE,
                 payload BLOB NOT NULL,
                 text_preview TEXT,
                 width INTEGER,
                 height INTEGER,
                 pinned INTEGER NOT NULL DEFAULT 0,
                 updated_at_ms INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_clipboard_recent
                 ON clipboard_entries(pinned DESC, updated_at_ms DESC);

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
             );",
        )?;

        // Idempotent schema upgrade if `clipboard_entries` existed from an earlier schema without dimension columns.
        self.ensure_column("clipboard_entries", "text_preview", "TEXT")?;
        self.ensure_column("clipboard_entries", "width", "INTEGER")?;
        self.ensure_column("clipboard_entries", "height", "INTEGER")?;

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

    /// Compute SHA-256 hash, sniff PNG/WebP/JPEG dimensions, upsert into `clipboard_entries`,
    /// and enforce the max-500 ring prune on unpinned items.
    pub fn record_clipboard(
        &self,
        mime_type: &str,
        payload: &[u8],
        now_ms: i64,
    ) -> Result<i64, StoreError> {
        let hash = sha256_hex(payload);
        self.upsert_clipboard(mime_type, &hash, payload, now_ms)
    }

    /// Upsert a clipboard entry by `content_hash`, bumping `updated_at_ms` on duplicates,
    /// preserving any existing `pinned` flag, and pruning unpinned rows beyond `max_clipboard_entries`.
    pub fn upsert_clipboard(
        &self,
        mime_type: &str,
        content_hash: &str,
        payload: &[u8],
        now_ms: i64,
    ) -> Result<i64, StoreError> {
        let preview = extract_text_preview(mime_type, payload);
        let dims = sniff_image_dimensions(mime_type, payload);
        let width = dims.map(|(w, _)| i64::from(w));
        let height = dims.map(|(_, h)| i64::from(h));

        self.conn.execute(
            "INSERT INTO clipboard_entries
                 (mime_type, content_hash, payload, text_preview, width, height, pinned, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)
             ON CONFLICT(content_hash) DO UPDATE SET
                 mime_type = excluded.mime_type,
                 payload = excluded.payload,
                 text_preview = excluded.text_preview,
                 width = excluded.width,
                 height = excluded.height,
                 updated_at_ms = excluded.updated_at_ms",
            params![
                mime_type,
                content_hash,
                payload,
                preview,
                width,
                height,
                now_ms
            ],
        )?;

        self.prune_clipboard_ring(self.max_clipboard_entries)?;

        let id = self.conn.query_row(
            "SELECT id FROM clipboard_entries WHERE content_hash = ?1",
            params![content_hash],
            |r| r.get(0),
        )?;
        Ok(id)
    }

    /// Prune oldest unpinned clipboard entries so total row count stays `<= max_entries`
    /// (unless more than `max_entries` rows are explicitly pinned).
    pub fn prune_clipboard_ring(&self, max_entries: usize) -> Result<usize, StoreError> {
        let total: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM clipboard_entries", [], |r| r.get(0))?;
        let excess = total - (max_entries as i64);
        if excess <= 0 {
            return Ok(0);
        }
        let deleted = self.conn.execute(
            "DELETE FROM clipboard_entries
             WHERE id IN (
                 SELECT id FROM clipboard_entries
                 WHERE pinned = 0
                 ORDER BY updated_at_ms ASC, id ASC
                 LIMIT ?1
             )",
            params![excess],
        )?;
        Ok(deleted)
    }

    /// Pin or unpin a clipboard item by `id`.
    pub fn set_clipboard_pinned(&self, id: i64, pinned: bool) -> Result<bool, StoreError> {
        let changed = self.conn.execute(
            "UPDATE clipboard_entries SET pinned = ?1 WHERE id = ?2",
            params![i64::from(pinned), id],
        )?;
        Ok(changed > 0)
    }

    /// Delete a single clipboard entry by `id`.
    pub fn delete_clipboard_entry(&self, id: i64) -> Result<bool, StoreError> {
        let changed = self
            .conn
            .execute("DELETE FROM clipboard_entries WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }

    /// Clear all unpinned clipboard items (preserving pinned entries).
    pub fn clear_unpinned_clipboard(&self) -> Result<usize, StoreError> {
        Ok(self
            .conn
            .execute("DELETE FROM clipboard_entries WHERE pinned = 0", [])?)
    }

    /// Wipe all clipboard entries (including pinned) when lock-wipe privacy policy requires full purge.
    pub fn wipe_all_clipboard(&self) -> Result<usize, StoreError> {
        Ok(self.conn.execute("DELETE FROM clipboard_entries", [])?)
    }

    /// Fetch most recent clipboard items (pinned first, then newest).
    pub fn recent_clipboard(&self, limit: usize) -> Result<Vec<ClipboardRow>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, mime_type, content_hash, payload, text_preview, width, height, pinned, updated_at_ms
             FROM clipboard_entries
             ORDER BY pinned DESC, updated_at_ms DESC, id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], Self::map_clipboard_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
    }

    /// Search clipboard entries by substring query across `text_preview` and `mime_type`.
    pub fn search_clipboard(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<ClipboardRow>, StoreError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return self.recent_clipboard(limit);
        }
        let pattern = format!("%{}%", trimmed.replace('%', "\\%").replace('_', "\\_"));
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, mime_type, content_hash, payload, text_preview, width, height, pinned, updated_at_ms
             FROM clipboard_entries
             WHERE (text_preview IS NOT NULL AND text_preview LIKE ?1 ESCAPE '\\')
                OR mime_type LIKE ?1 ESCAPE '\\'
             ORDER BY pinned DESC, updated_at_ms DESC, id DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![pattern, limit as i64], Self::map_clipboard_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
    }

    fn map_clipboard_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ClipboardRow> {
        Ok(ClipboardRow {
            id: row.get(0)?,
            mime_type: row.get(1)?,
            content_hash: row.get(2)?,
            payload: row.get(3)?,
            text_preview: row.get(4)?,
            width: row.get::<_, Option<i64>>(5)?.and_then(|v| u32::try_from(v).ok()),
            height: row.get::<_, Option<i64>>(6)?.and_then(|v| u32::try_from(v).ok()),
            pinned: row.get::<_, i64>(7)? != 0,
            updated_at_ms: row.get(8)?,
        })
    }

    /// Persist a notification in the `notifications` archive and return its SQLite row ID.
    pub fn insert_notification(&self, notif: &NewNotification) -> Result<i64, StoreError> {
        let actions_json = serde_json::to_string(&notif.actions)?;
        self.conn.execute(
            "INSERT INTO notifications
                 (external_id, app_name, app_icon, summary, body, category, urgency, actions_json, timestamp_ms, is_read)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                notif.external_id.map(i64::from),
                notif.app_name,
                notif.app_icon,
                notif.summary,
                notif.body,
                notif.category,
                i64::from(notif.urgency),
                actions_json,
                notif.timestamp_ms,
                i64::from(notif.read),
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// List recent notifications ordered newest-first, optionally filtering to unread items only.
    pub fn list_notifications(
        &self,
        limit: usize,
        unread_only: bool,
    ) -> Result<Vec<NotificationRow>, StoreError> {
        let sql = if unread_only {
            "SELECT id, external_id, app_name, app_icon, summary, body, category, urgency, actions_json, timestamp_ms, is_read
             FROM notifications
             WHERE is_read = 0
             ORDER BY timestamp_ms DESC, id DESC
             LIMIT ?1"
        } else {
            "SELECT id, external_id, app_name, app_icon, summary, body, category, urgency, actions_json, timestamp_ms, is_read
             FROM notifications
             ORDER BY timestamp_ms DESC, id DESC
             LIMIT ?1"
        };
        let mut stmt = self.conn.prepare_cached(sql)?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            let actions_raw: String = row.get(8)?;
            let actions: Vec<(String, String)> =
                serde_json::from_str(&actions_raw).unwrap_or_default();
            Ok(NotificationRow {
                id: row.get(0)?,
                external_id: row
                    .get::<_, Option<i64>>(1)?
                    .and_then(|v| u32::try_from(v).ok()),
                app_name: row.get(2)?,
                app_icon: row.get(3)?,
                summary: row.get(4)?,
                body: row.get(5)?,
                category: row.get(6)?,
                urgency: row.get::<_, i64>(7)?.clamp(0, 255) as u8,
                actions,
                timestamp_ms: row.get(9)?,
                read: row.get::<_, i64>(10)? != 0,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
    }

    /// Count currently unread notifications.
    pub fn unread_notification_count(&self) -> Result<u32, StoreError> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM notifications WHERE is_read = 0",
            [],
            |r| r.get(0),
        )?;
        Ok(u32::try_from(count.max(0)).unwrap_or(u32::MAX))
    }

    /// Mark a single notification row as read.
    pub fn mark_notification_read(&self, id: i64) -> Result<bool, StoreError> {
        let changed = self.conn.execute(
            "UPDATE notifications SET is_read = 1 WHERE id = ?1",
            params![id],
        )?;
        Ok(changed > 0)
    }

    /// Mark all notifications as read.
    pub fn mark_all_notifications_read(&self) -> Result<usize, StoreError> {
        Ok(self
            .conn
            .execute("UPDATE notifications SET is_read = 1 WHERE is_read = 0", [])?)
    }

    /// Delete a notification row by SQLite ID.
    pub fn delete_notification(&self, id: i64) -> Result<bool, StoreError> {
        let changed = self
            .conn
            .execute("DELETE FROM notifications WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }

    /// Clear all stored notifications.
    pub fn clear_notifications(&self) -> Result<usize, StoreError> {
        Ok(self.conn.execute("DELETE FROM notifications", [])?)
    }

    /// Increment launch counter and update last-launched timestamp for `desktop_id`.
    pub fn record_app_launch(&self, desktop_id: &str, now_ms: i64) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO app_frecency (desktop_id, launch_count, last_launched_ms)
             VALUES (?1, 1, ?2)
             ON CONFLICT(desktop_id) DO UPDATE SET
                 launch_count = app_frecency.launch_count + 1,
                 last_launched_ms = excluded.last_launched_ms",
            params![desktop_id, now_ms],
        )?;
        Ok(())
    }

    /// Load the full `desktop_id -> AppFrecency` map for Omni-Ray launcher ranking.
    pub fn app_frecencies(&self) -> Result<HashMap<String, AppFrecency>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT desktop_id, launch_count, last_launched_ms FROM app_frecency",
        )?;
        let mut map = HashMap::new();
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let count: i64 = row.get(1)?;
            let ts: i64 = row.get(2)?;
            map.insert(
                id,
                AppFrecency {
                    launch_count: u64::try_from(count.max(0)).unwrap_or(0),
                    last_launched_ms: ts,
                },
            );
        }
        Ok(map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn sniffs_png_webp_jpeg_dimensions_and_survives_corrupt_headers() {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png.extend_from_slice(&13_u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&3840_u32.to_be_bytes());
        png.extend_from_slice(&2160_u32.to_be_bytes());
        assert_eq!(sniff_image_dimensions("image/png", &png), Some((3840, 2160)));

        // Truncated/corrupt headers must never panic
        assert_eq!(sniff_image_dimensions("image/png", &png[..10]), None);
        assert_eq!(sniff_image_dimensions("image/jpeg", &[0xff, 0xd8, 0xff]), None);

        // Minimal JPEG with SOF0 (1920x1080)
        let jpeg = [
            0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0x00, 0x00, 0xff, 0xc0, 0x00, 0x0b, 0x08, 0x04,
            0x38, 0x07, 0x80, 0x01, 0x01, 0x11, 0x00,
        ];
        assert_eq!(sniff_image_dimensions("image/jpeg", &jpeg), Some((1920, 1080)));
    }

    #[test]
    fn sqlite_wal_dedup_ring_prune_and_notifications_work_cleanly() {
        let path = std::env::temp_dir().join(format!(
            "selandia-sqlite-test-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut store = StateStore::open_wal(&path).expect("open WAL db");
        let version = store.sqlite_version().expect("sqlite_version");
        assert!(version.starts_with("3."), "unexpected sqlite version {version}");

        let id1 = store
            .record_clipboard("text/plain;charset=utf-8", "夜序 Nyx".as_bytes(), 100)
            .unwrap();
        // Duplicate payload with newer timestamp must deduplicate by SHA-256!
        let id1_dup = store
            .record_clipboard("text/plain;charset=utf-8", "夜序 Nyx".as_bytes(), 150)
            .unwrap();
        assert_eq!(id1, id1_dup);

        let mut png_hdr = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png_hdr.extend_from_slice(&13_u32.to_be_bytes());
        png_hdr.extend_from_slice(b"IHDR");
        png_hdr.extend_from_slice(&640_u32.to_be_bytes());
        png_hdr.extend_from_slice(&360_u32.to_be_bytes());
        store.record_clipboard("image/png", &png_hdr, 200).unwrap();

        let recent = store.recent_clipboard(10).unwrap();
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].mime_type, "image/png");
        assert_eq!(recent[0].dimensions(), Some((640, 360)));
        assert_eq!(recent[1].text_preview.as_deref(), Some("夜序 Nyx"));

        // Pin id1 and test ring pruning at cap=3
        store.set_clipboard_pinned(id1, true).unwrap();
        store.set_max_clipboard_entries(3);
        for step in 0..5 {
            store
                .record_clipboard(
                    "text/plain",
                    format!("item-{step}").as_bytes(),
                    300 + step,
                )
                .unwrap();
        }
        let after_prune = store.recent_clipboard(10).unwrap();
        assert_eq!(after_prune.len(), 3);
        assert!(after_prune[0].pinned);
        assert_eq!(after_prune[0].id, id1);

        // Notifications CRUD
        let nid = store
            .insert_notification(&NewNotification {
                external_id: Some(42),
                app_name: "Antigravity".into(),
                app_icon: "dialog-information".into(),
                summary: "Build Complete".into(),
                body: "0 warnings".into(),
                category: "dev".into(),
                urgency: 1,
                actions: vec![("default".into(), "打开".into())],
                timestamp_ms: 1_700_000_000_000,
                read: false,
            })
            .unwrap();
        assert_eq!(store.unread_notification_count().unwrap(), 1);
        let notifs = store.list_notifications(10, true).unwrap();
        assert_eq!(notifs.len(), 1);
        assert_eq!(notifs[0].actions[0].1, "打开");
        store.mark_notification_read(nid).unwrap();
        assert_eq!(store.unread_notification_count().unwrap(), 0);

        // App frecency
        store.record_app_launch("Alacritty.desktop", 1_000).unwrap();
        store.record_app_launch("Alacritty.desktop", 2_000).unwrap();
        let frec = store.app_frecencies().unwrap();
        assert_eq!(frec["Alacritty.desktop"].launch_count, 2);

        drop(store);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }
}
