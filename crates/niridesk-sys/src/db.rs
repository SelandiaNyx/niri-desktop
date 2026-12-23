//! SQLite WAL persistence (`StateStore`), pure-Rust FIPS 180-4 `Sha256Hasher`, and image header sniffer.
//!
//! Stores bounded ring buffers and history under `$XDG_STATE_HOME/niridesk/shell.db`:
//! `clipboard_entries` (500), `notifications` (500), `app_frecency`, `ai_conversations` / `ai_messages`,
//! `color_swatches` (24), and `notification_rules`, plus header-only `sniff_image_dimensions` (PNG/WebP/JPEG).
//! Does NOT own XDG `.desktop` scanning (`apps_and_store.rs`) or AI HTTP streaming (`ai.rs`).
//! Safety invariants: bounds `text_preview` to 512 chars and streams SHA-256 over fixed stack buffers.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use thiserror::Error;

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
        "state",
    )
    .join("niridesk")
}

/// Streaming FIPS 180-4 SHA-256 hasher so large files can be fingerprinted with a fixed stack buffer.
pub struct Sha256Hasher {
    state: [u32; 8],
    total_len: u64,
    buf: [u8; 64],
    buf_len: usize,
}

impl Default for Sha256Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256Hasher {
    pub const fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c,
                0x1f83d9ab, 0x5be0cd19,
            ],
            total_len: 0,
            buf: [0_u8; 64],
            buf_len: 0,
        }
    }

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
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
    }

    pub fn update(&mut self, data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        let mut offset = 0;
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            if data.len() < need {
                self.buf[self.buf_len..self.buf_len + data.len()].copy_from_slice(data);
                self.buf_len += data.len();
                return;
            }
            self.buf[self.buf_len..64].copy_from_slice(&data[..need]);
            let block = self.buf;
            Self::compress(&mut self.state, &block);
            self.buf_len = 0;
            offset = need;
        }
        while offset + 64 <= data.len() {
            let mut block = [0_u8; 64];
            block.copy_from_slice(&data[offset..offset + 64]);
            Self::compress(&mut self.state, &block);
            offset += 64;
        }
        if offset < data.len() {
            let rem = data.len() - offset;
            self.buf[..rem].copy_from_slice(&data[offset..]);
            self.buf_len = rem;
        }
    }

    pub fn finalize_bytes(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        let rem_len = self.buf_len;
        let mut tail = [0_u8; 128];
        tail[..rem_len].copy_from_slice(&self.buf[..rem_len]);
        tail[rem_len] = 0x80;

        if rem_len < 56 {
            tail[56..64].copy_from_slice(&bit_len.to_be_bytes());
            let mut b0 = [0_u8; 64];
            b0.copy_from_slice(&tail[..64]);
            Self::compress(&mut self.state, &b0);
        } else {
            tail[120..128].copy_from_slice(&bit_len.to_be_bytes());
            let mut b0 = [0_u8; 64];
            let mut b1 = [0_u8; 64];
            b0.copy_from_slice(&tail[..64]);
            b1.copy_from_slice(&tail[64..128]);
            Self::compress(&mut self.state, &b0);
            Self::compress(&mut self.state, &b1);
        }

        let mut out = [0_u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    pub fn finalize_hex(self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let digest = self.finalize_bytes();
        let mut out = String::with_capacity(64);
        for byte in digest {
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
        out
    }
}

/// Pure-Rust FIPS 180-4 SHA-256 digest returning 32 raw bytes.
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256Hasher::new();
    hasher.update(data);
    hasher.finalize_bytes()
}

/// Lowercase 64-char hex SHA-256 digest.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256Hasher::new();
    hasher.update(data);
    hasher.finalize_hex()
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

/// Persistent SQLite 3.54 WAL store backing clipboard history (`niridesk-shell` Omni-Ray),
/// notification archive, and XDG application launch frecency.
pub struct StateStore {
    conn: Connection,
    max_clipboard_entries: usize,
    db_path: Option<PathBuf>,
    blob_dir: Option<PathBuf>,
}

fn clipboard_blob_dir_for_db(db_path: &Path) -> PathBuf {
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

fn blob_filename_for_payload(content_hash: &str, payload: &[u8]) -> String {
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

fn should_externalize_clipboard(mime_type: &str, payload: &[u8]) -> bool {
    !payload.is_empty()
        && (payload.len() > EXTERNAL_CLIPBOARD_BLOB_THRESHOLD_BYTES
            || mime_type.starts_with("image/"))
}

impl Drop for StateStore {
    fn drop(&mut self) {
        let _ = self
            .conn
            .execute_batch("PRAGMA optimize; PRAGMA wal_checkpoint(PASSIVE);");
    }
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

/// Lightweight clipboard row summary excluding the binary `payload` BLOB for fast UI lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardSummary {
    pub id: i64,
    pub mime_type: String,
    pub content_hash: String,
    pub payload_len: usize,
    pub text_preview: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub pinned: bool,
    pub updated_at_ms: i64,
}

impl ClipboardSummary {
    /// Return `(width, height)` when the clipboard entry is an image with parsed dimensions.
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        self.width.zip(self.height)
    }

    /// Return `true` when this summary represents an `image/*` clipboard entry.
    pub fn is_image(&self) -> bool {
        self.mime_type.starts_with("image/")
    }

    /// Return `true` when this summary represents a single-line `http://` or `https://` URL.
    pub fn is_link(&self) -> bool {
        !self.is_image()
            && self
                .text_preview
                .as_deref()
                .is_some_and(is_safe_http_url)
    }

    /// Return `true` when this summary matches `category`.
    pub fn matches_category(&self, category: ClipboardCategory) -> bool {
        category.matches_summary(self)
    }
}

/// Fast category filter for Omni-Ray Clipboard 2.0 history views.
///
/// Categorization uses metadata only (`mime_type`, `pinned`, `text_preview`) so filtering
/// never hydrates binary `payload` BLOBs from SQLite or disk.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ClipboardCategory {
    #[default]
    All,
    Pinned,
    Text,
    Links,
    Images,
}

impl ClipboardCategory {
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Pinned,
        Self::Text,
        Self::Links,
        Self::Images,
    ];

    /// Return `true` when `summary` belongs in this category filter.
    pub fn matches_summary(self, summary: &ClipboardSummary) -> bool {
        match self {
            Self::All => true,
            Self::Pinned => summary.pinned,
            Self::Images => summary.is_image(),
            Self::Links => summary.is_link(),
            Self::Text => {
                !summary.is_image()
                    && !summary.is_link()
                    && (summary.mime_type.starts_with("text/") || summary.text_preview.is_some())
            }
        }
    }
}

/// Strict pure-Rust validator accepting ONLY single-line `http://` or `https://` URLs.
///
/// Rejects dangerous schemes (`file://`, `javascript:`, `data:`, `vbscript:`, `ftp://`,
/// `mailto:`, etc.), embedded whitespace or control characters, backslashes right after
/// the scheme, and empty hosts.
pub fn extract_safe_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return None;
    }
    if trimmed
        .chars()
        .any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }

    let bytes = trimmed.as_bytes();
    let rest = if bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://") {
        &trimmed[7..]
    } else if bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://") {
        &trimmed[8..]
    } else {
        return None;
    };

    if rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\') {
        return None;
    }

    let authority_end = rest
        .find(['/', '?', '#'])
        .unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('\\') {
        return None;
    }

    // Strip optional `user:pass@` prefix only to verify a non-empty host remains.
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if host_port.starts_with('[') {
        // Bracketed IPv6 literal (`[::1]` or `[::1]:8080`)
        let close = host_port.find(']')?;
        &host_port[..=close]
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    if host.is_empty() || !host.bytes().any(|b| b.is_ascii_alphanumeric()) {
        return None;
    }

    Some(trimmed.to_string())
}

/// Return `true` when `raw` is strictly a safe single-line `http://` or `https://` URL.
pub fn is_safe_http_url(raw: &str) -> bool {
    extract_safe_http_url(raw).is_some()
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

/// Stored AI assistant conversation metadata in SQLite WAL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiConversationRow {
    pub id: String,
    pub profile_id: String,
    pub title: String,
    pub model: String,
    pub system_prompt: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Stored AI assistant message row in SQLite WAL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiMessageRow {
    pub id: i64,
    pub conversation_id: String,
    pub role: String,
    pub content: String,
    pub created_at_ms: i64,
}

/// Stored color picker swatch row in SQLite WAL (24-item ring buffer).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorSwatchRow {
    pub hex: String,
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
    pub picked_at_ms: i64,
}

/// Persistent calendar reminder / scheduled task row stored in SQLite WAL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarReminderRow {
    pub id: i64,
    /// Calendar date in `YYYY-MM-DD` format.
    pub date_ymd: String,
    /// Optional local reminder time in `HH:MM` 24-hour format (`None` = all-day task).
    pub time_hhmm: Option<String>,
    pub title: String,
    pub done: bool,
    pub notified: bool,
    pub created_at_ms: i64,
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
    fn begin_immediate(&self) -> Result<ImmediateTxGuard<'_>, StoreError> {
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

    fn write_external_blob(&self, file_name: &str, payload: &[u8]) -> Result<(), StoreError> {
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

    fn read_external_blob(&self, file_name: &str) -> Result<Option<Vec<u8>>, StoreError> {
        let Some(dir) = self.blob_dir.as_deref() else {
            return Ok(None);
        };
        if !is_valid_blob_filename(file_name) {
            return Ok(None);
        }
        let target = dir.join(file_name);
        match std::fs::symlink_metadata(&target) {
            Ok(meta) if !meta.file_type().is_symlink() && meta.is_file() => {
                Ok(Some(std::fs::read(&target)?))
            }
            _ => Ok(None),
        }
    }

    fn remove_unreferenced_blobs(&self, candidates: &[String]) {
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
        if let Ok(meta) = std::fs::symlink_metadata(db_path)
            && !meta.file_type().is_symlink()
            && meta.is_file()
        {
            let bytes = std::fs::read(db_path)?;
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
        let payload_len = payload.len() as i64;

        let (inline_payload, blob_file): (&[u8], Option<String>) =
            if self.blob_dir.is_some() && should_externalize_clipboard(mime_type, payload) {
                let file_name = blob_filename_for_payload(content_hash, payload);
                self.write_external_blob(&file_name, payload)?;
                (&[][..], Some(file_name))
            } else {
                (payload, None)
            };

        let tx = self.begin_immediate()?;
        let prev_blob: Option<String> = self
            .conn
            .query_row(
                "SELECT blob_file FROM clipboard_entries WHERE content_hash = ?1",
                params![content_hash],
                |r| r.get(0),
            )
            .optional()?
            .flatten();

        self.conn.execute(
            "INSERT INTO clipboard_entries
                 (mime_type, content_hash, payload, payload_len, blob_file, text_preview, width, height, pinned, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9)
             ON CONFLICT(content_hash) DO UPDATE SET
                 mime_type = excluded.mime_type,
                 payload = excluded.payload,
                 payload_len = excluded.payload_len,
                 blob_file = excluded.blob_file,
                 text_preview = excluded.text_preview,
                 width = excluded.width,
                 height = excluded.height,
                 updated_at_ms = excluded.updated_at_ms",
            params![
                mime_type,
                content_hash,
                inline_payload,
                payload_len,
                blob_file.as_deref(),
                preview,
                width,
                height,
                now_ms
            ],
        )?;

        let (_, pruned_blobs) = self.prune_clipboard_ring_in_tx(self.max_clipboard_entries)?;

        let id = self.conn.query_row(
            "SELECT id FROM clipboard_entries WHERE content_hash = ?1",
            params![content_hash],
            |r| r.get(0),
        )?;
        tx.commit()?;

        let mut cleanup = pruned_blobs;
        if let Some(old_blob) = prev_blob
            && blob_file.as_deref() != Some(old_blob.as_str())
        {
            cleanup.push(old_blob);
        }
        self.remove_unreferenced_blobs(&cleanup);
        Ok(id)
    }

    fn prune_clipboard_ring_in_tx(
        &self,
        max_entries: usize,
    ) -> Result<(usize, Vec<String>), StoreError> {
        let total: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM clipboard_entries", [], |r| r.get(0))?;
        let excess = total - (max_entries as i64);
        if excess <= 0 {
            return Ok((0, Vec::new()));
        }
        let victims: Vec<(i64, Option<String>)> = {
            let mut stmt = self.conn.prepare(
                "SELECT id, blob_file FROM clipboard_entries
                 WHERE pinned = 0
                 ORDER BY updated_at_ms ASC, id ASC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![excess], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        if victims.is_empty() {
            return Ok((0, Vec::new()));
        }
        let mut deleted = 0usize;
        let mut blobs = Vec::new();
        for (id, blob) in victims {
            deleted += self
                .conn
                .execute("DELETE FROM clipboard_entries WHERE id = ?1", params![id])?;
            if let Some(b) = blob {
                blobs.push(b);
            }
        }
        Ok((deleted, blobs))
    }

    /// Prune oldest unpinned clipboard entries so total row count stays `<= max_entries`
    /// (unless more than `max_entries` rows are explicitly pinned).
    pub fn prune_clipboard_ring(&self, max_entries: usize) -> Result<usize, StoreError> {
        let tx = self.begin_immediate()?;
        let (deleted, blobs) = self.prune_clipboard_ring_in_tx(max_entries)?;
        tx.commit()?;
        self.remove_unreferenced_blobs(&blobs);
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
        let tx = self.begin_immediate()?;
        let blob: Option<String> = self
            .conn
            .query_row(
                "SELECT blob_file FROM clipboard_entries WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let changed = self
            .conn
            .execute("DELETE FROM clipboard_entries WHERE id = ?1", params![id])?;
        tx.commit()?;
        if let Some(b) = blob {
            self.remove_unreferenced_blobs(&[b]);
        }
        Ok(changed > 0)
    }

    /// Clear all unpinned clipboard items (preserving pinned entries).
    pub fn clear_unpinned_clipboard(&self) -> Result<usize, StoreError> {
        let tx = self.begin_immediate()?;
        let blobs: Vec<String> = {
            let mut stmt = self.conn.prepare(
                "SELECT blob_file FROM clipboard_entries WHERE pinned = 0 AND blob_file IS NOT NULL",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let deleted = self
            .conn
            .execute("DELETE FROM clipboard_entries WHERE pinned = 0", [])?;
        tx.commit()?;
        self.remove_unreferenced_blobs(&blobs);
        Ok(deleted)
    }

    /// Wipe all clipboard entries (including pinned) when lock-wipe privacy policy requires full purge.
    pub fn wipe_all_clipboard(&self) -> Result<usize, StoreError> {
        let tx = self.begin_immediate()?;
        let blobs: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare("SELECT blob_file FROM clipboard_entries WHERE blob_file IS NOT NULL")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let deleted = self.conn.execute("DELETE FROM clipboard_entries", [])?;
        tx.commit()?;
        self.remove_unreferenced_blobs(&blobs);
        Ok(deleted)
    }

    /// Fetch most recent clipboard items (pinned first, then newest).
    pub fn recent_clipboard(&self, limit: usize) -> Result<Vec<ClipboardRow>, StoreError> {
        let raw_rows: Vec<(ClipboardRow, Option<String>)> = {
            let mut stmt = self.conn.prepare_cached(
                "SELECT id, mime_type, content_hash, payload, text_preview, width, height, pinned, updated_at_ms, blob_file
                 FROM clipboard_entries
                 ORDER BY pinned DESC, updated_at_ms DESC, id DESC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![limit as i64], Self::map_clipboard_row_with_blob)?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        self.hydrate_clipboard_rows(raw_rows)
    }

    fn clipboard_like_pattern(trimmed_query: &str) -> String {
        format!(
            "%{}%",
            trimmed_query
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        )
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
        let pattern = Self::clipboard_like_pattern(trimmed);
        let raw_rows: Vec<(ClipboardRow, Option<String>)> = {
            let mut stmt = self.conn.prepare_cached(
                "SELECT id, mime_type, content_hash, payload, text_preview, width, height, pinned, updated_at_ms, blob_file
                 FROM clipboard_entries
                 WHERE (text_preview IS NOT NULL AND text_preview LIKE ?1 ESCAPE '\\')
                    OR mime_type LIKE ?1 ESCAPE '\\'
                 ORDER BY pinned DESC, updated_at_ms DESC, id DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(
                params![pattern, limit as i64],
                Self::map_clipboard_row_with_blob,
            )?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        self.hydrate_clipboard_rows(raw_rows)
    }

    /// Fetch lightweight clipboard summaries (metadata + byte length) without loading BLOBs.
    pub fn recent_clipboard_summaries(
        &self,
        limit: usize,
    ) -> Result<Vec<ClipboardSummary>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms
             FROM clipboard_entries
             ORDER BY pinned DESC, updated_at_ms DESC, id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], Self::map_clipboard_summary)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
    }

    /// Search lightweight clipboard summaries without loading binary `payload` BLOBs.
    pub fn search_clipboard_summaries(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<ClipboardSummary>, StoreError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return self.recent_clipboard_summaries(limit);
        }
        let pattern = Self::clipboard_like_pattern(trimmed);
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms
             FROM clipboard_entries
             WHERE (text_preview IS NOT NULL AND text_preview LIKE ?1 ESCAPE '\\')
                OR mime_type LIKE ?1 ESCAPE '\\'
             ORDER BY pinned DESC, updated_at_ms DESC, id DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![pattern, limit as i64], Self::map_clipboard_summary)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
    }

    /// Search lightweight clipboard summaries filtered by [`ClipboardCategory`] using the existing
    /// `(pinned DESC, updated_at_ms DESC, id DESC)` index and zero BLOB hydration.
    ///
    /// Exact URL safety checks for `Links` / `Text` are applied in Rust on top of the indexed SQL
    /// pre-filter so dangerous schemes (`javascript:`, `file://`, `data:`) or malformed URLs are
    /// never misclassified as `Links`.
    pub fn search_clipboard_summaries_filtered(
        &self,
        query: &str,
        category: ClipboardCategory,
        limit: usize,
    ) -> Result<Vec<ClipboardSummary>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let trimmed = query.trim();
        let has_query = !trimmed.is_empty();
        if !has_query && category == ClipboardCategory::All {
            return self.recent_clipboard_summaries(limit);
        }
        if category == ClipboardCategory::All {
            return self.search_clipboard_summaries(trimmed, limit);
        }

        let category_sql = match category {
            ClipboardCategory::All => "1=1",
            ClipboardCategory::Pinned => "pinned = 1",
            ClipboardCategory::Images => "mime_type LIKE 'image/%'",
            ClipboardCategory::Links => {
                "mime_type NOT LIKE 'image/%' AND text_preview IS NOT NULL AND (text_preview LIKE 'http://%' OR text_preview LIKE 'https://%')"
            }
            ClipboardCategory::Text => {
                "mime_type NOT LIKE 'image/%' AND (mime_type LIKE 'text/%' OR text_preview IS NOT NULL)"
            }
        };

        let sql_limit = if matches!(category, ClipboardCategory::Links | ClipboardCategory::Text) {
            // Over-fetch slightly so Rust-side strict URL filtering still fills `limit`.
            limit.saturating_mul(4).clamp(limit, MAX_CLIPBOARD_ENTRIES) as i64
        } else {
            limit as i64
        };

        let rows: Vec<ClipboardSummary> = if has_query {
            let pattern = Self::clipboard_like_pattern(trimmed);
            let sql = format!(
                "SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms
                 FROM clipboard_entries
                 WHERE ({category_sql})
                   AND ((text_preview IS NOT NULL AND text_preview LIKE ?1 ESCAPE '\\')
                        OR mime_type LIKE ?1 ESCAPE '\\')
                 ORDER BY pinned DESC, updated_at_ms DESC, id DESC
                 LIMIT ?2"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let mapped = stmt.query_map(params![pattern, sql_limit], Self::map_clipboard_summary)?;
            mapped.collect::<Result<Vec<_>, _>>()?
        } else {
            let sql = format!(
                "SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms
                 FROM clipboard_entries
                 WHERE {category_sql}
                 ORDER BY pinned DESC, updated_at_ms DESC, id DESC
                 LIMIT ?1"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let mapped = stmt.query_map(params![sql_limit], Self::map_clipboard_summary)?;
            mapped.collect::<Result<Vec<_>, _>>()?
        };

        Ok(rows
            .into_iter()
            .filter(|row| category.matches_summary(row))
            .take(limit)
            .collect())
    }

    /// Run a best-effort non-blocking passive WAL checkpoint and planner statistics update.
    pub fn checkpoint_wal_passive(&self) -> Result<(), StoreError> {
        self.conn
            .execute_batch("PRAGMA wal_checkpoint(PASSIVE); PRAGMA optimize;")?;
        Ok(())
    }

    /// Lazy-load the raw binary `payload` BLOB for a specific clipboard row ID.
    pub fn get_clipboard_payload(&self, id: i64) -> Result<Option<Vec<u8>>, StoreError> {
        let row_opt: Option<(Vec<u8>, Option<String>)> = {
            let mut stmt = self
                .conn
                .prepare_cached("SELECT payload, blob_file FROM clipboard_entries WHERE id = ?1")?;
            stmt.query_row(params![id], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()?
        };
        match row_opt {
            Some((_inline, Some(blob_file))) => self.read_external_blob(&blob_file),
            Some((inline, None)) => Ok(Some(inline)),
            None => Ok(None),
        }
    }

    fn hydrate_clipboard_rows(
        &self,
        raw_rows: Vec<(ClipboardRow, Option<String>)>,
    ) -> Result<Vec<ClipboardRow>, StoreError> {
        let mut out = Vec::with_capacity(raw_rows.len());
        for (mut row, blob_file) in raw_rows {
            if let Some(fname) = blob_file
                && let Some(bytes) = self.read_external_blob(&fname)?
            {
                row.payload = bytes;
            }
            out.push(row);
        }
        Ok(out)
    }

    fn map_clipboard_summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<ClipboardSummary> {
        let payload_len = row
            .get::<_, i64>(3)?
            .try_into()
            .unwrap_or(0);
        Ok(ClipboardSummary {
            id: row.get(0)?,
            mime_type: row.get(1)?,
            content_hash: row.get(2)?,
            payload_len,
            text_preview: row.get(4)?,
            width: row.get::<_, Option<i64>>(5)?.and_then(|v| u32::try_from(v).ok()),
            height: row.get::<_, Option<i64>>(6)?.and_then(|v| u32::try_from(v).ok()),
            pinned: row.get::<_, i64>(7)? != 0,
            updated_at_ms: row.get(8)?,
        })
    }

    fn map_clipboard_row_with_blob(
        row: &rusqlite::Row<'_>,
    ) -> rusqlite::Result<(ClipboardRow, Option<String>)> {
        Ok((
            ClipboardRow {
                id: row.get(0)?,
                mime_type: row.get(1)?,
                content_hash: row.get(2)?,
                payload: row.get(3)?,
                text_preview: row.get(4)?,
                width: row.get::<_, Option<i64>>(5)?.and_then(|v| u32::try_from(v).ok()),
                height: row.get::<_, Option<i64>>(6)?.and_then(|v| u32::try_from(v).ok()),
                pinned: row.get::<_, i64>(7)? != 0,
                updated_at_ms: row.get(8)?,
            },
            row.get(9)?,
        ))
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
        let id = self.conn.last_insert_rowid();
        let _ = self.prune_notifications(MAX_NOTIFICATION_ENTRIES);
        Ok(id)
    }

    /// Prune oldest notifications so total row count stays `<= max_entries`.
    pub fn prune_notifications(&self, max_entries: usize) -> Result<usize, StoreError> {
        let total: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM notifications", [], |r| r.get(0))?;
        let excess = total - (max_entries as i64);
        if excess <= 0 {
            return Ok(0);
        }
        let deleted = self.conn.execute(
            "DELETE FROM notifications
             WHERE id IN (
                 SELECT id FROM notifications
                 ORDER BY timestamp_ms ASC, id ASC
                 LIMIT ?1
             )",
            params![excess],
        )?;
        Ok(deleted)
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

    /// Prune notifications older than the newest `max_keep` rows without loading notification
    /// `body` text, returning deleted `external_id`s so callers can prune in-memory maps cheaply.
    pub fn prune_notifications_beyond(&self, max_keep: usize) -> Result<Vec<u32>, StoreError> {
        let keep = max_keep.max(1) as i64;
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, external_id FROM notifications ORDER BY timestamp_ms DESC, id DESC LIMIT -1 OFFSET ?1",
        )?;
        let stale: Vec<(i64, Option<u32>)> = stmt
            .query_map(params![keep], |row| {
                let id: i64 = row.get(0)?;
                let ext: Option<i64> = row.get(1)?;
                Ok((id, ext.and_then(|v| u32::try_from(v).ok())))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        if stale.is_empty() {
            return Ok(Vec::new());
        }
        let mut del_stmt = self
            .conn
            .prepare_cached("DELETE FROM notifications WHERE id = ?1")?;
        let mut removed_ext_ids = Vec::new();
        for (id, ext) in stale {
            let _ = del_stmt.execute(params![id])?;
            if let Some(ext_id) = ext {
                removed_ext_ids.push(ext_id);
            }
        }
        Ok(removed_ext_ids)
    }

    // ========================================================================
    // Calendar Reminders & Scheduled Tasks (SQLite WAL)
    // ========================================================================

    /// Insert a new calendar reminder for `date_ymd` (`YYYY-MM-DD`) and optional `HH:MM` time.
    pub fn add_calendar_reminder(
        &self,
        date_ymd: &str,
        time_hhmm: Option<&str>,
        title: &str,
        now_ms: i64,
    ) -> Result<i64, StoreError> {
        let clean_title: String = title
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(120)
            .collect();
        if clean_title.is_empty() {
            return Err(StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "reminder title cannot be empty",
            )));
        }
        let clean_time = time_hhmm.and_then(|raw| {
            let t = raw.trim();
            if t.len() == 5 && t.as_bytes()[2] == b':' {
                let hh: u8 = t[0..2].parse().ok()?;
                let mm: u8 = t[3..5].parse().ok()?;
                if hh < 24 && mm < 60 {
                    return Some(format!("{hh:02}:{mm:02}"));
                }
            }
            None
        });
        self.conn.execute(
            "INSERT INTO calendar_reminders (date_ymd, time_hhmm, title, done, notified, created_at_ms)
             VALUES (?1, ?2, ?3, 0, 0, ?4)",
            params![date_ymd.trim(), clean_time, clean_title, now_ms],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// List all reminders for a single date (`YYYY-MM-DD`), undone first then chronological.
    pub fn list_calendar_reminders_for_date(
        &self,
        date_ymd: &str,
    ) -> Result<Vec<CalendarReminderRow>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, date_ymd, time_hhmm, title, done, notified, created_at_ms
             FROM calendar_reminders
             WHERE date_ymd = ?1
             ORDER BY done ASC, COALESCE(time_hhmm, '99:99') ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![date_ymd.trim()], |row| {
            Ok(CalendarReminderRow {
                id: row.get(0)?,
                date_ymd: row.get(1)?,
                time_hhmm: row.get(2)?,
                title: row.get(3)?,
                done: row.get::<_, i64>(4)? != 0,
                notified: row.get::<_, i64>(5)? != 0,
                created_at_ms: row.get(6)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
    }

    /// Summarize reminder counts per day-of-month (`day -> (pending_count, total_count)`) for `year`/`month`.
    pub fn list_calendar_reminder_counts_for_month(
        &self,
        year: i32,
        month: i32,
    ) -> Result<HashMap<u8, (usize, usize)>, StoreError> {
        let prefix = format!("{year:04}-{month:02}-%");
        let mut stmt = self.conn.prepare_cached(
            "SELECT date_ymd,
                    SUM(CASE WHEN done = 0 THEN 1 ELSE 0 END),
                    COUNT(*)
             FROM calendar_reminders
             WHERE date_ymd LIKE ?1
             GROUP BY date_ymd",
        )?;
        let mut map = HashMap::new();
        let mut rows = stmt.query(params![prefix])?;
        while let Some(row) = rows.next()? {
            let ymd: String = row.get(0)?;
            if let Some(day_str) = ymd.rsplit('-').next()
                && let Ok(day) = day_str.parse::<u8>()
            {
                let pending = row.get::<_, i64>(1)?.max(0) as usize;
                let total = row.get::<_, i64>(2)?.max(0) as usize;
                map.insert(day, (pending, total));
            }
        }
        Ok(map)
    }

    /// Toggle completion state for calendar reminder `id`; returns the new `done` state.
    pub fn toggle_calendar_reminder_done(&self, id: i64) -> Result<Option<bool>, StoreError> {
        let current: Option<i64> = self
            .conn
            .query_row(
                "SELECT done FROM calendar_reminders WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(cur) = current else {
            return Ok(None);
        };
        let next = if cur == 0 { 1_i64 } else { 0_i64 };
        self.conn.execute(
            "UPDATE calendar_reminders SET done = ?1 WHERE id = ?2",
            params![next, id],
        )?;
        Ok(Some(next != 0))
    }

    /// Delete a calendar reminder by SQLite `id`.
    pub fn delete_calendar_reminder(&self, id: i64) -> Result<bool, StoreError> {
        let changed = self
            .conn
            .execute("DELETE FROM calendar_reminders WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }

    /// Atomically claim unnotified, incomplete reminders due on `today_ymd` at or before `now_hhmm`
    /// (timed reminders trigger when `time_hhmm <= now_hhmm`; all-day reminders trigger from `09:00`).
    pub fn claim_due_calendar_reminders(
        &self,
        today_ymd: &str,
        now_hhmm: &str,
    ) -> Result<Vec<CalendarReminderRow>, StoreError> {
        let tx = self.begin_immediate()?;
        let due: Vec<CalendarReminderRow> = {
            let mut stmt = self.conn.prepare_cached(
                "SELECT id, date_ymd, time_hhmm, title, done, notified, created_at_ms
                 FROM calendar_reminders
                 WHERE date_ymd = ?1
                   AND done = 0
                   AND notified = 0
                   AND (
                       (time_hhmm IS NOT NULL AND time_hhmm <= ?2)
                       OR (time_hhmm IS NULL AND ?2 >= '09:00')
                   )
                 ORDER BY COALESCE(time_hhmm, '09:00') ASC, id ASC",
            )?;
            let rows = stmt.query_map(params![today_ymd, now_hhmm], |row| {
                Ok(CalendarReminderRow {
                    id: row.get(0)?,
                    date_ymd: row.get(1)?,
                    time_hhmm: row.get(2)?,
                    title: row.get(3)?,
                    done: row.get::<_, i64>(4)? != 0,
                    notified: row.get::<_, i64>(5)? != 0,
                    created_at_ms: row.get(6)?,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        for item in &due {
            self.conn.execute(
                "UPDATE calendar_reminders SET notified = 1 WHERE id = ?1",
                params![item.id],
            )?;
        }
        tx.commit()?;
        Ok(due)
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

    // ========================================================================
    // AI Conversations & Multi-Turn Messages (SQLite WAL)
    // ========================================================================

    /// Create or update an AI conversation metadata row.
    pub fn upsert_ai_conversation(&self, conv: &AiConversationRow) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO ai_conversations
                 (id, profile_id, title, model, system_prompt, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
                 profile_id = excluded.profile_id,
                 title = excluded.title,
                 model = excluded.model,
                 system_prompt = excluded.system_prompt,
                 updated_at_ms = excluded.updated_at_ms",
            params![
                conv.id,
                conv.profile_id,
                conv.title,
                conv.model,
                conv.system_prompt,
                conv.created_at_ms,
                conv.updated_at_ms,
            ],
        )?;
        Ok(())
    }

    /// Fetch a single AI conversation metadata row by `id`.
    pub fn get_ai_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<Option<AiConversationRow>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, profile_id, title, model, system_prompt, created_at_ms, updated_at_ms
                 FROM ai_conversations
                 WHERE id = ?1",
                params![conversation_id],
                |row| {
                    Ok(AiConversationRow {
                        id: row.get(0)?,
                        profile_id: row.get(1)?,
                        title: row.get(2)?,
                        model: row.get(3)?,
                        system_prompt: row.get(4)?,
                        created_at_ms: row.get(5)?,
                        updated_at_ms: row.get(6)?,
                    })
                },
            )
            .optional()?)
    }

    /// List AI conversations ordered by `updated_at_ms DESC`.
    pub fn list_ai_conversations(
        &self,
        profile_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<AiConversationRow>, StoreError> {
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<AiConversationRow> {
            Ok(AiConversationRow {
                id: row.get(0)?,
                profile_id: row.get(1)?,
                title: row.get(2)?,
                model: row.get(3)?,
                system_prompt: row.get(4)?,
                created_at_ms: row.get(5)?,
                updated_at_ms: row.get(6)?,
            })
        };

        if let Some(pid) = profile_filter {
            let mut stmt = self.conn.prepare_cached(
                "SELECT id, profile_id, title, model, system_prompt, created_at_ms, updated_at_ms
                 FROM ai_conversations
                 WHERE profile_id = ?1
                 ORDER BY updated_at_ms DESC, created_at_ms DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![pid, limit as i64], map_row)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
        } else {
            let mut stmt = self.conn.prepare_cached(
                "SELECT id, profile_id, title, model, system_prompt, created_at_ms, updated_at_ms
                 FROM ai_conversations
                 ORDER BY updated_at_ms DESC, created_at_ms DESC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![limit as i64], map_row)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
        }
    }

    /// Delete an AI conversation and cascade-delete all its messages.
    pub fn delete_ai_conversation(&self, conversation_id: &str) -> Result<bool, StoreError> {
        let changed = self.conn.execute(
            "DELETE FROM ai_conversations WHERE id = ?1",
            params![conversation_id],
        )?;
        Ok(changed > 0)
    }

    /// Append a message (`"system"` | `"user"` | `"assistant"`) to `conversation_id`,
    /// bumping `ai_conversations.updated_at_ms`.
    pub fn append_ai_message(
        &self,
        conversation_id: &str,
        role: &str,
        content: &str,
        now_ms: i64,
    ) -> Result<i64, StoreError> {
        let tx = self.begin_immediate()?;
        self.conn.execute(
            "INSERT INTO ai_messages (conversation_id, role, content, created_at_ms)
             VALUES (?1, ?2, ?3, ?4)",
            params![conversation_id, role, content, now_ms],
        )?;
        let msg_id = self.conn.last_insert_rowid();
        self.conn.execute(
            "UPDATE ai_conversations SET updated_at_ms = ?1 WHERE id = ?2",
            params![now_ms, conversation_id],
        )?;
        tx.commit()?;
        Ok(msg_id)
    }

    /// Fetch all messages in `conversation_id` in chronological order.
    pub fn list_ai_messages(&self, conversation_id: &str) -> Result<Vec<AiMessageRow>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, conversation_id, role, content, created_at_ms
             FROM ai_messages
             WHERE conversation_id = ?1
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![conversation_id], |row| {
            Ok(AiMessageRow {
                id: row.get(0)?,
                conversation_id: row.get(1)?,
                role: row.get(2)?,
                content: row.get(3)?,
                created_at_ms: row.get(4)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
    }

    /// Clear all messages inside `conversation_id` while retaining the conversation shell.
    pub fn clear_ai_conversation_messages(
        &self,
        conversation_id: &str,
    ) -> Result<usize, StoreError> {
        Ok(self.conn.execute(
            "DELETE FROM ai_messages WHERE conversation_id = ?1",
            params![conversation_id],
        )?)
    }

    // ========================================================================
    // Color Swatches Ring Buffer (Max 24 Recent Colors)
    // ========================================================================

    /// Upsert a picked RGBA color swatch into the 24-item ring buffer (`color_swatches`).
    pub fn record_color_swatch(
        &self,
        r: u8,
        g: u8,
        b: u8,
        a: u8,
        now_ms: i64,
    ) -> Result<String, StoreError> {
        let hex = if a == 255 {
            format!("#{r:02X}{g:02X}{b:02X}")
        } else {
            format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
        };
        let tx = self.begin_immediate()?;
        let next_seq: i64 = self.conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM color_swatches",
            [],
            |row| row.get(0),
        )?;
        self.conn.execute(
            "INSERT INTO color_swatches (hex, r, g, b, a, picked_at_ms, seq)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(hex) DO UPDATE SET
                 r = excluded.r,
                 g = excluded.g,
                 b = excluded.b,
                 a = excluded.a,
                 picked_at_ms = excluded.picked_at_ms,
                 seq = excluded.seq",
            params![
                hex,
                i64::from(r),
                i64::from(g),
                i64::from(b),
                i64::from(a),
                now_ms,
                next_seq
            ],
        )?;

        let total: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM color_swatches", [], |row| row.get(0))?;
        let excess = total - (MAX_COLOR_SWATCHES as i64);
        if excess > 0 {
            self.conn.execute(
                "DELETE FROM color_swatches
                 WHERE hex IN (
                     SELECT hex FROM color_swatches
                     ORDER BY picked_at_ms ASC, seq ASC
                     LIMIT ?1
                 )",
                params![excess],
            )?;
        }
        tx.commit()?;
        Ok(hex)
    }

    /// Return up to `MAX_COLOR_SWATCHES` recent picked color swatches newest-first.
    pub fn list_color_swatches(&self) -> Result<Vec<ColorSwatchRow>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT hex, r, g, b, a, picked_at_ms
             FROM color_swatches
             ORDER BY picked_at_ms DESC, seq DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![MAX_COLOR_SWATCHES as i64], |row| {
            Ok(ColorSwatchRow {
                hex: row.get(0)?,
                r: row.get::<_, i64>(1)?.clamp(0, 255) as u8,
                g: row.get::<_, i64>(2)?.clamp(0, 255) as u8,
                b: row.get::<_, i64>(3)?.clamp(0, 255) as u8,
                a: row.get::<_, i64>(4)?.clamp(0, 255) as u8,
                picked_at_ms: row.get(5)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
    }

    /// Delete a color swatch by `#RRGGBB` / `#RRGGBBAA` hex key.
    pub fn delete_color_swatch(&self, hex: &str) -> Result<bool, StoreError> {
        let normalized = hex.trim().to_ascii_uppercase();
        let key = if normalized.starts_with('#') {
            normalized
        } else {
            format!("#{normalized}")
        };
        let changed = self
            .conn
            .execute("DELETE FROM color_swatches WHERE hex = ?1", params![key])?;
        Ok(changed > 0)
    }

    /// Clear all stored color swatches.
    pub fn clear_color_swatches(&self) -> Result<usize, StoreError> {
        Ok(self.conn.execute("DELETE FROM color_swatches", [])?)
    }

    // ========================================================================
    // Notification Rules Persistence (`notification_rules` ordered table)
    // ========================================================================

    /// Atomically replace the ordered list of `(rule_id, rule_json)` entries using `BEGIN IMMEDIATE`.
    pub fn save_notification_rule_rows(
        &mut self,
        rows: &[(String, String)],
    ) -> Result<(), StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM notification_rules", [])?;
        for (idx, (id, json_str)) in rows.iter().enumerate() {
            tx.execute(
                "INSERT INTO notification_rules (id, position, rule_json) VALUES (?1, ?2, ?3)",
                params![id, idx as i64, json_str],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Load ordered `rule_json` strings from `notification_rules`.
    pub fn load_notification_rule_rows(&self) -> Result<Vec<String>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT rule_json FROM notification_rules ORDER BY position ASC",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::from)
    }
}

struct ImmediateTxGuard<'a> {
    conn: &'a Connection,
    committed: bool,
}

impl ImmediateTxGuard<'_> {
    fn commit(mut self) -> Result<(), StoreError> {
        self.conn.execute_batch("COMMIT")?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for ImmediateTxGuard<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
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
            "niridesk-sqlite-test-{}-{}.db",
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
            .record_clipboard("text/plain;charset=utf-8", "NiriDesk".as_bytes(), 100)
            .unwrap();
        // Duplicate payload with newer timestamp must deduplicate by SHA-256!
        let id1_dup = store
            .record_clipboard("text/plain;charset=utf-8", "NiriDesk".as_bytes(), 150)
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
        assert_eq!(recent[1].text_preview.as_deref(), Some("NiriDesk"));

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

        // Concurrent WAL writers on shared file DB must serialize cleanly with BEGIN IMMEDIATE
        let store_b = StateStore::open_wal(&path).expect("open second WAL handle");
        let t1 = std::thread::spawn({
            let p = path.clone();
            move || {
                let s = StateStore::open_wal(&p).unwrap();
                for i in 0..20 {
                    s.record_color_swatch((i * 10) as u8, 100, 200, 255, 1000 + i).unwrap();
                }
            }
        });
        for i in 0..20 {
            store_b.record_clipboard("text/plain", format!("concurrent-{i}").as_bytes(), 2000 + i).unwrap();
        }
        t1.join().unwrap();
        drop(store_b);

        drop(store);
        let _ = std::fs::remove_dir_all(clipboard_blob_dir_for_db(&path));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
        let _ = std::fs::remove_file(format!("{}.pre-phase0.bak", path.display()));
    }

    #[test]
    fn clipboard_summaries_avoid_blobs_and_lazy_payload_loads() {
        let store = StateStore::open_in_memory().unwrap();
        let big_blob = vec![0xAB_u8; 4096];
        let id_text = store
            .record_clipboard("text/plain", b"100% ready_check", 100)
            .unwrap();
        let id_blob = store
            .record_clipboard("application/octet-stream", &big_blob, 200)
            .unwrap();

        let summaries = store.recent_clipboard_summaries(10).unwrap();
        assert_eq!(summaries.len(), 2);
        assert_eq!(summaries[0].id, id_blob);
        assert_eq!(summaries[0].payload_len, 4096);
        assert_eq!(summaries[1].id, id_text);
        assert_eq!(summaries[1].payload_len, b"100% ready_check".len());

        // Search escapes `%` and `_` literally rather than matching wildcards
        let pct = store.search_clipboard_summaries("100%", 10).unwrap();
        assert_eq!(pct.len(), 1);
        assert_eq!(pct[0].id, id_text);

        let wildcard_miss = store.search_clipboard_summaries("100__", 10).unwrap();
        assert!(wildcard_miss.is_empty());

        // Blank search delegates to recent summaries
        assert_eq!(store.search_clipboard_summaries("   ", 10).unwrap().len(), 2);

        // Lazy payload lookup returns exact bytes and `None` when absent
        assert_eq!(store.get_clipboard_payload(id_blob).unwrap(), Some(big_blob));
        assert_eq!(store.get_clipboard_payload(999_999).unwrap(), None);

        // Hot queries use covering indexes with zero TEMP B-TREE ORDER BY sorts
        for sql in [
            "EXPLAIN QUERY PLAN SELECT id, mime_type, content_hash, COALESCE(payload_len, LENGTH(payload)), text_preview, width, height, pinned, updated_at_ms FROM clipboard_entries ORDER BY pinned DESC, updated_at_ms DESC, id DESC LIMIT 10",
            "EXPLAIN QUERY PLAN SELECT id, external_id, app_name, app_icon, summary, body, category, urgency, actions_json, timestamp_ms, is_read FROM notifications ORDER BY timestamp_ms DESC, id DESC LIMIT 10",
            "EXPLAIN QUERY PLAN SELECT id, external_id, app_name, app_icon, summary, body, category, urgency, actions_json, timestamp_ms, is_read FROM notifications WHERE is_read = 0 ORDER BY timestamp_ms DESC, id DESC LIMIT 10",
            "EXPLAIN QUERY PLAN SELECT id, conversation_id, role, content, created_at_ms FROM ai_messages WHERE conversation_id = 'c1' ORDER BY id ASC",
        ] {
            let mut stmt = store.conn.prepare(sql).unwrap();
            let details: Vec<String> = stmt
                .query_map([], |row| row.get::<_, String>(3))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            let joined = details.join(" | ");
            assert!(
                joined.contains("USING INDEX") || joined.contains("USING COVERING INDEX"),
                "expected index scan for `{sql}`, got: {joined}"
            );
            assert!(
                !joined.contains("TEMP B-TREE"),
                "unexpected TEMP B-TREE sort for `{sql}`: {joined}"
            );
        }
        store.checkpoint_wal_passive().unwrap();
    }

    #[test]
    fn db_notification_pruning_and_wal_pragmas_stay_bounded() {
        let store = StateStore::open_in_memory().unwrap();
        let cache_size: i64 = store
            .conn
            .query_row("PRAGMA cache_size;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cache_size, -1024);
        let wal_auto: i64 = store
            .conn
            .query_row("PRAGMA wal_autocheckpoint;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(wal_auto, 1000);

        for i in 0..520_i64 {
            store
                .insert_notification(&NewNotification {
                    external_id: Some(i as u32),
                    app_name: "notify-send".into(),
                    app_icon: String::new(),
                    summary: format!("s-{i}"),
                    body: "b".into(),
                    category: String::new(),
                    urgency: 1,
                    actions: Vec::new(),
                    timestamp_ms: 1000 + i,
                    read: false,
                })
                .unwrap();
        }
        let total: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM notifications", [], |r| r.get(0))
            .unwrap();
        assert_eq!(total, MAX_NOTIFICATION_ENTRIES as i64);
        let latest = store.list_notifications(1, false).unwrap();
        assert_eq!(latest[0].summary, "s-519");
    }

    #[test]
    fn wal_clipboard_blob_migration_creates_backup_preserves_not_null_and_cleans_blobs() {
        let dir = std::env::temp_dir().join(format!(
            "niridesk-blob-mig-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("shell.db");

        // 1. Seed a legacy pre-Phase-0 SQLite database with inline large image & text blobs.
        let mut legacy_img = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        legacy_img.extend_from_slice(&13_u32.to_be_bytes());
        legacy_img.extend_from_slice(b"IHDR");
        legacy_img.extend_from_slice(&1920_u32.to_be_bytes());
        legacy_img.extend_from_slice(&1080_u32.to_be_bytes());
        legacy_img.resize(128 * 1024, 0x5A);
        let legacy_hash = sha256_hex(&legacy_img);
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "PRAGMA journal_mode = WAL;
                 CREATE TABLE clipboard_entries (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     mime_type TEXT NOT NULL,
                     content_hash TEXT NOT NULL UNIQUE,
                     payload BLOB NOT NULL,
                     text_preview TEXT,
                     width INTEGER,
                     height INTEGER,
                     pinned INTEGER NOT NULL DEFAULT 0,
                     updated_at_ms INTEGER NOT NULL
                 );",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO clipboard_entries
                     (mime_type, content_hash, payload, text_preview, width, height, pinned, updated_at_ms)
                 VALUES ('image/png', ?1, ?2, NULL, 1920, 1080, 0, 1000)",
                params![&legacy_hash, &legacy_img],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO clipboard_entries
                     (mime_type, content_hash, payload, text_preview, width, height, pinned, updated_at_ms)
                 VALUES ('text/plain', ?1, ?2, 'hello', NULL, NULL, 1, 900)",
                params![sha256_hex(b"hello"), &b"hello"[..]],
            )
            .unwrap();
        }
        let legacy_size = std::fs::metadata(&db_path).unwrap().len();

        // 2. Opening with StateStore::open_wal must back up, externalize, preserve NOT NULL, and VACUUM.
        let store = StateStore::open_wal(&db_path).expect("open & migrate WAL db");
        let bak_path = PathBuf::from(format!("{}.pre-phase0.bak", db_path.display()));
        assert!(bak_path.is_file(), "pre-phase0 backup must be created");
        let blob_dir = store.clipboard_blob_dir().unwrap().to_path_buf();
        let expected_blob = blob_dir.join(format!("{legacy_hash}.blob"));
        assert!(expected_blob.is_file(), "migrated image blob must exist on disk");

        // Verify inline payload column is empty BLOB (NOT NULL) and file shrank markedly.
        let (inline_len, stored_len, is_null): (i64, i64, i64) = store
            .conn
            .query_row(
                "SELECT LENGTH(payload), payload_len, payload IS NULL FROM clipboard_entries WHERE content_hash = ?1",
                params![&legacy_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(is_null, 0, "payload column must remain NOT NULL");
        assert_eq!(inline_len, 0, "externalized row must clear inline payload bytes");
        assert_eq!(stored_len, legacy_img.len() as i64);

        let migrated_size = std::fs::metadata(&db_path).unwrap().len();
        assert!(
            migrated_size < legacy_size,
            "VACUUM must shrink migrated db ({migrated_size} < {legacy_size})"
        );

        // API compatibility: summary payload_len and lazy payload read return original bytes.
        let summaries = store.recent_clipboard_summaries(10).unwrap();
        assert_eq!(summaries.len(), 2);
        let img_summary = summaries
            .iter()
            .find(|s| s.content_hash == legacy_hash)
            .unwrap();
        assert_eq!(img_summary.payload_len, legacy_img.len());
        assert_eq!(
            store.get_clipboard_payload(img_summary.id).unwrap().as_deref(),
            Some(legacy_img.as_slice())
        );

        // 3. Clearing unpinned must unlink the unpinned image blob while keeping pinned text.
        assert_eq!(store.clear_unpinned_clipboard().unwrap(), 1);
        assert!(
            !expected_blob.exists(),
            "cleared unpinned clipboard entry must unlink its external blob file"
        );

        // 4. Plant an orphan blob file and verify reopening triggers orphan GC cleanly.
        let orphan_hash = sha256_hex(b"orphan-blob");
        let orphan_path = blob_dir.join(format!("{orphan_hash}.blob"));
        std::fs::write(&orphan_path, b"stale").unwrap();
        assert!(orphan_path.is_file());
        drop(store);

        let _reopened = StateStore::open_wal(&db_path).unwrap();
        assert!(!orphan_path.exists(), "orphan blob must be GC'd on reopen");
        drop(_reopened);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clipboard_category_filters_and_pin_sorting_survive_clear_unpinned() {
        let store = StateStore::open_in_memory().unwrap();
        let id_text = store
            .record_clipboard("text/plain;charset=utf-8", b"hello world", 100)
            .unwrap();
        let id_html = store
            .record_clipboard("text/html", b"<p>Rich text</p>", 150)
            .unwrap();
        let id_link = store
            .record_clipboard("text/plain", b"https://archlinux.org/packages/", 200)
            .unwrap();
        let id_bad_link = store
            .record_clipboard("text/plain", b"javascript:alert(1)", 220)
            .unwrap();
        let id_img = store
            .record_clipboard("image/png", b"\x89PNG\r\n\x1a\nfake", 250)
            .unwrap();
        let id_bin = store
            .record_clipboard("application/octet-stream", &[0xff, 0x00, 0xfe], 280)
            .unwrap();

        // Pin the oldest text entry and verify it floats cleanly to the top everywhere
        assert!(store.set_clipboard_pinned(id_text, true).unwrap());
        let all = store
            .search_clipboard_summaries_filtered("", ClipboardCategory::All, 20)
            .unwrap();
        assert_eq!(all.len(), 6);
        assert_eq!(all[0].id, id_text);
        assert!(all[0].pinned);

        let pinned = store
            .search_clipboard_summaries_filtered("", ClipboardCategory::Pinned, 20)
            .unwrap();
        assert_eq!(pinned.len(), 1);
        assert_eq!(pinned[0].id, id_text);

        let links = store
            .search_clipboard_summaries_filtered("", ClipboardCategory::Links, 20)
            .unwrap();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].id, id_link);

        let images = store
            .search_clipboard_summaries_filtered("", ClipboardCategory::Images, 20)
            .unwrap();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].id, id_img);

        let texts = store
            .search_clipboard_summaries_filtered("", ClipboardCategory::Text, 20)
            .unwrap();
        let text_ids: Vec<i64> = texts.iter().map(|r| r.id).collect();
        assert_eq!(text_ids, vec![id_text, id_bad_link, id_html]);
        assert!(!text_ids.contains(&id_link));
        assert!(!text_ids.contains(&id_img));
        assert!(!text_ids.contains(&id_bin));

        // Combined query + category predicate
        let q_link = store
            .search_clipboard_summaries_filtered("archlinux", ClipboardCategory::Links, 20)
            .unwrap();
        assert_eq!(q_link.len(), 1);
        assert_eq!(q_link[0].id, id_link);
        assert!(
            store
                .search_clipboard_summaries_filtered("archlinux", ClipboardCategory::Images, 20)
                .unwrap()
                .is_empty()
        );

        // Clear unpinned preserves pinned items while full wipe removes everything
        assert_eq!(store.clear_unpinned_clipboard().unwrap(), 5);
        let after_clear_unpinned = store.recent_clipboard_summaries(20).unwrap();
        assert_eq!(after_clear_unpinned.len(), 1);
        assert_eq!(after_clear_unpinned[0].id, id_text);

        assert_eq!(store.wipe_all_clipboard().unwrap(), 1);
        assert!(store.recent_clipboard_summaries(20).unwrap().is_empty());
    }

    #[test]
    fn safe_http_url_classifier_allows_only_strict_http_and_https() {
        assert_eq!(
            extract_safe_http_url("  https://wiki.archlinux.org/title/Niri  "),
            Some("https://wiki.archlinux.org/title/Niri".to_string())
        );
        assert_eq!(
            extract_safe_http_url("http://127.0.0.1:8080/status?ok=1#top"),
            Some("http://127.0.0.1:8080/status?ok=1#top".to_string())
        );
        assert!(is_safe_http_url("HTTPS://example.com"));
        assert!(is_safe_http_url("http://[::1]:3000/"));

        for bad in [
            "",
            "   ",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "vbscript:msgbox(1)",
            "ftp://example.com/file",
            "mailto:test@example.com",
            "https://",
            "https:///missing-host",
            "https://\\evil.com",
            "https://example.com\nhttps://evil.com",
            "https://example.com path",
            "https://example.com\0",
            "not a url",
            "example.com",
            "你好世界",
            "日本語テスト",
            "🚀🔥✨",
        ] {
            assert_eq!(extract_safe_http_url(bad), None, "expected reject for {bad:?}");
        }
    }

    #[test]
    fn clipboard_category_metadata_predicates_classify_binary_empty_and_mixed_mime_entries() {
        let mk = |mime: &str, preview: Option<&str>, pinned: bool| ClipboardSummary {
            id: 1,
            mime_type: mime.to_string(),
            content_hash: "a".repeat(64),
            payload_len: 16,
            text_preview: preview.map(str::to_string),
            width: None,
            height: None,
            pinned,
            updated_at_ms: 1,
        };
        let webp = mk("image/webp", None, true);
        assert!(webp.is_image());
        assert!(!webp.is_link());
        assert!(webp.matches_category(ClipboardCategory::All));
        assert!(webp.matches_category(ClipboardCategory::Pinned));
        assert!(webp.matches_category(ClipboardCategory::Images));
        assert!(!webp.matches_category(ClipboardCategory::Text));
        assert!(!webp.matches_category(ClipboardCategory::Links));

        let url_pinned = mk("text/plain;charset=utf-8", Some("https://example.org"), true);
        assert!(url_pinned.is_link());
        assert!(url_pinned.matches_category(ClipboardCategory::Links));
        assert!(url_pinned.matches_category(ClipboardCategory::Pinned));
        assert!(!url_pinned.matches_category(ClipboardCategory::Text));

        let bin = mk("application/octet-stream", None, false);
        assert!(bin.matches_category(ClipboardCategory::All));
        assert!(!bin.matches_category(ClipboardCategory::Text));
        assert!(!bin.matches_category(ClipboardCategory::Links));
        assert!(!bin.matches_category(ClipboardCategory::Images));
        assert!(!bin.matches_category(ClipboardCategory::Pinned));
    }

    #[test]
    fn search_clipboard_summaries_filtered_escapes_sql_wildcards() {
        let store = StateStore::open_in_memory().unwrap();
        let id_pct = store
            .record_clipboard("text/plain", b"discount 50% off", 100)
            .unwrap();
        let _id_other = store
            .record_clipboard("text/plain", b"discount 500 off", 200)
            .unwrap();
        let hits = store
            .search_clipboard_summaries_filtered("50%", ClipboardCategory::Text, 10)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, id_pct);
        assert!(
            store
                .search_clipboard_summaries_filtered("50%", ClipboardCategory::Links, 10)
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .search_clipboard_summaries_filtered("50%", ClipboardCategory::Text, 0)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn calendar_reminders_crud_month_counts_and_due_claiming() {
        let store = StateStore::open_in_memory().unwrap();
        let id1 = store
            .add_calendar_reminder("2026-12-20", Some("08:30"), "妈妈农历生日", 1_000)
            .unwrap();
        let id2 = store
            .add_calendar_reminder("2026-12-20", Some("19:00"), "晚间健身", 2_000)
            .unwrap();
        let id3 = store
            .add_calendar_reminder("2026-12-20", None, "买鲜花", 3_000)
            .unwrap();
        assert!(store.add_calendar_reminder("2026-12-20", None, "   ", 4_000).is_err());

        let day_list = store.list_calendar_reminders_for_date("2026-12-20").unwrap();
        assert_eq!(day_list.len(), 3);
        assert_eq!(day_list[0].id, id1);
        assert_eq!(day_list[1].id, id2);
        assert_eq!(day_list[2].id, id3);

        let counts = store.list_calendar_reminder_counts_for_month(2026, 12).unwrap();
        assert_eq!(counts.get(&20), Some(&(3, 3)));

        // At 08:45 only 08:30 timed reminder is due (all-day starts at 09:00).
        let due1 = store.claim_due_calendar_reminders("2026-12-20", "08:45").unwrap();
        assert_eq!(due1.len(), 1);
        assert_eq!(due1[0].id, id1);
        // Second call at same minute must NOT re-fire.
        assert!(store.claim_due_calendar_reminders("2026-12-20", "08:45").unwrap().is_empty());

        // At 09:05 the all-day reminder fires; 19:00 still waits.
        let due2 = store.claim_due_calendar_reminders("2026-12-20", "09:05").unwrap();
        assert_eq!(due2.len(), 1);
        assert_eq!(due2[0].id, id3);

        // Toggle done updates month pending count.
        assert_eq!(store.toggle_calendar_reminder_done(id2).unwrap(), Some(true));
        let counts2 = store.list_calendar_reminder_counts_for_month(2026, 12).unwrap();
        assert_eq!(counts2.get(&20), Some(&(2, 3)));

        // Delete works cleanly.
        assert!(store.delete_calendar_reminder(id1).unwrap());
        assert_eq!(store.list_calendar_reminders_for_date("2026-12-20").unwrap().len(), 2);
    }
}
