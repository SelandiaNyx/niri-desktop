//! Fault-isolated Omni-Ray text snippets & dynamic template expansion (`;` power mode).
//!
//! - **What this file owns**:
//!   - [`SnippetEntry`] and [`SnippetCommand`] (`;+ key = text` / `;- key` inline CRUD parser).
//!   - Safe `$XDG_CONFIG_HOME/niridesk/snippets.json` loader/saver using
//!     [`crate::fs_safe::atomic_write_bytes_strict`] (`0o600`, symlink-rejecting).
//!   - Zero-crash fallback to built-in starter snippets when the config file is absent,
//!     corrupt, a symlink, or exceeds [`MAX_SNIPPETS_FILE_BYTES`].
//!   - Dynamic placeholder expansion: `{{date}}`, `{{time}}`, `{{datetime}}`, `{{clipboard}}`.
//! - **Explicitly does NOT own**: SQLite clipboard storage (`db.rs`), emoji search
//!   (`omniray_emoji.rs`), or GTK4 launcher rendering (`niridesk-shell`).
//! - **Safety & isolation invariants**: Never writes outside the resolved snippet file path,
//!   never follows symlinks on load/save, caps file size (`128 KiB`), entry count (`256`), key
//!   length (`64` chars), and template length (`4096` chars).

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::fs_safe::{atomic_write_bytes_strict, resolve_xdg_dir_private_fallback};
use crate::text_sanitize::is_bidi_or_invisible_format;

/// Maximum JSON file size accepted when loading `snippets.json` (`128 KiB`).
pub const MAX_SNIPPETS_FILE_BYTES: usize = 128 * 1024;
/// Maximum number of snippets retained in a single file.
pub const MAX_SNIPPETS: usize = 256;
/// Maximum character length allowed for a snippet trigger key.
pub const MAX_SNIPPET_KEY_CHARS: usize = 64;
/// Maximum character length allowed for a snippet body template.
pub const MAX_SNIPPET_TEXT_CHARS: usize = 4096;

/// One reusable text snippet with optional dynamic placeholders.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetEntry {
    pub key: String,
    pub text: String,
}

/// Parsed inline `;+ key = text` or `;- key` mutation command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnippetCommand {
    Add { key: String, text: String },
    Remove { key: String },
}

/// Return the canonical user snippet store path: `$XDG_CONFIG_HOME/niridesk/snippets.json`.
pub fn snippets_config_path() -> PathBuf {
    resolve_xdg_dir_private_fallback("XDG_CONFIG_HOME", ".config", "omniray")
        .join("niridesk")
        .join("snippets.json")
}

/// Starter built-in snippets surfaced cleanly when `snippets.json` does not exist yet or is corrupt.
pub fn default_snippets() -> Vec<SnippetEntry> {
    vec![
        SnippetEntry {
            key: "date".to_string(),
            text: "{{date}}".to_string(),
        },
        SnippetEntry {
            key: "time".to_string(),
            text: "{{time}}".to_string(),
        },
        SnippetEntry {
            key: "dt".to_string(),
            text: "{{datetime}}".to_string(),
        },
        SnippetEntry {
            key: "shrug".to_string(),
            text: "¯\\_(ツ)_/¯".to_string(),
        },
        SnippetEntry {
            key: "quote".to_string(),
            text: "> {{clipboard}}".to_string(),
        },
        SnippetEntry {
            key: "todo".to_string(),
            text: "- [ ] {{date}} {{clipboard}}".to_string(),
        },
    ]
}

/// Load snippets from the canonical XDG path, safely falling back to [`default_snippets`].
pub fn load_snippets() -> Vec<SnippetEntry> {
    load_snippets_from(&snippets_config_path())
}

/// Load snippets from `path`, returning [`default_snippets`] if missing, unreadable, a symlink,
/// oversized (`> 128 KiB`), or invalid JSON.
pub fn load_snippets_from(path: &Path) -> Vec<SnippetEntry> {
    let Ok(buf) = crate::fs_safe::read_bytes_bounded_strict(path, MAX_SNIPPETS_FILE_BYTES, true)
    else {
        return default_snippets();
    };
    let Ok(parsed) = serde_json::from_slice::<Vec<SnippetEntry>>(&buf) else {
        return default_snippets();
    };

    let mut clean = Vec::with_capacity(parsed.len().min(MAX_SNIPPETS));
    for entry in parsed {
        let key = entry.key.trim().to_string();
        if !is_valid_snippet_key(&key) || entry.text.trim().is_empty() {
            continue;
        }
        if entry.text.chars().count() > MAX_SNIPPET_TEXT_CHARS {
            continue;
        }
        if let Some(existing) = clean.iter_mut().find(|s: &&mut SnippetEntry| s.key == key) {
            existing.text = entry.text;
        } else if clean.len() < MAX_SNIPPETS {
            clean.push(SnippetEntry {
                key,
                text: entry.text,
            });
        }
    }
    if clean.is_empty() && buf.trim_ascii() != b"[]" {
        return default_snippets();
    }
    clean
}

/// Atomically persist `snippets` to `path` with strict `0o600` mode and symlink rejection.
pub fn save_snippets_to(path: &Path, snippets: &[SnippetEntry]) -> std::io::Result<()> {
    let bounded: Vec<&SnippetEntry> = snippets.iter().take(MAX_SNIPPETS).collect();
    let mut bytes = serde_json::to_vec_pretty(&bounded)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    bytes.push(b'\n');
    if bytes.len() > MAX_SNIPPETS_FILE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "snippets file exceeds 128 KiB limit",
        ));
    }
    atomic_write_bytes_strict(path, &bytes, 0o600, true)
}

/// Insert or replace a snippet by `key` in `path`, returning the updated snippet list.
pub fn upsert_snippet_in(
    path: &Path,
    key: &str,
    text: &str,
) -> std::io::Result<Vec<SnippetEntry>> {
    let clean_key = key.trim();
    if !is_valid_snippet_key(clean_key) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid snippet key",
        ));
    }
    if text.trim().is_empty() || text.chars().count() > MAX_SNIPPET_TEXT_CHARS {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid snippet text",
        ));
    }
    let mut list = load_snippets_from(path);
    if let Some(existing) = list.iter_mut().find(|s| s.key == clean_key) {
        existing.text = text.to_string();
    } else {
        if list.len() >= MAX_SNIPPETS {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "snippet limit reached (256)",
            ));
        }
        list.push(SnippetEntry {
            key: clean_key.to_string(),
            text: text.to_string(),
        });
    }
    save_snippets_to(path, &list)?;
    Ok(list)
}

/// Remove a snippet by `key` in `path`, returning `(updated_list, removed)`.
pub fn remove_snippet_in(path: &Path, key: &str) -> std::io::Result<(Vec<SnippetEntry>, bool)> {
    let clean_key = key.trim();
    let mut list = load_snippets_from(path);
    let before = list.len();
    list.retain(|s| s.key != clean_key);
    let removed = list.len() < before;
    if removed {
        save_snippets_to(path, &list)?;
    }
    Ok((list, removed))
}

/// Validate a snippet key (non-empty, `<= 64` chars, no whitespace, control, canonical 17-char
/// Bidi/BOM/ZWSP format characters, or `=`).
pub fn is_valid_snippet_key(key: &str) -> bool {
    let len = key.chars().count();
    len > 0
        && len <= MAX_SNIPPET_KEY_CHARS
        && !key.chars().any(|c| {
            c.is_whitespace() || c.is_control() || is_bidi_or_invisible_format(c) || c == '='
        })
}

/// Parse inline snippet commands after the `;` prefix:
/// - `+ key = text` -> [`SnippetCommand::Add`]
/// - `- key` -> [`SnippetCommand::Remove`]
pub fn parse_snippet_command(after_semicolon: &str) -> Option<SnippetCommand> {
    let trimmed = after_semicolon.trim();
    if let Some(rest) = trimmed.strip_prefix('+') {
        let (raw_key, raw_text) = rest.split_once('=')?;
        let key = raw_key.trim();
        let text = raw_text.trim();
        if !is_valid_snippet_key(key)
            || text.is_empty()
            || text.chars().count() > MAX_SNIPPET_TEXT_CHARS
        {
            return None;
        }
        return Some(SnippetCommand::Add {
            key: key.to_string(),
            text: text.to_string(),
        });
    }
    if let Some(rest) = trimmed.strip_prefix('-') {
        let key = rest.trim();
        if !is_valid_snippet_key(key) {
            return None;
        }
        return Some(SnippetCommand::Remove {
            key: key.to_string(),
        });
    }
    None
}

/// Rank and filter `snippets` by `query` (exact > prefix > substring on key, then substring on text).
pub fn search_snippets<'a>(
    snippets: &'a [SnippetEntry],
    query: &str,
    limit: usize,
) -> Vec<&'a SnippetEntry> {
    if limit == 0 {
        return Vec::new();
    }
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return snippets.iter().take(limit).collect();
    }
    let mut scored: Vec<(u32, usize, &'a SnippetEntry)> = Vec::new();
    for (idx, entry) in snippets.iter().enumerate() {
        let k_low = entry.key.to_lowercase();
        let t_low = entry.text.to_lowercase();
        let score = if k_low == q {
            400
        } else if k_low.starts_with(&q) {
            300
        } else if k_low.contains(&q) {
            200
        } else if t_low.contains(&q) {
            100
        } else {
            0
        };
        if score > 0 {
            scored.push((score, idx, entry));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().take(limit).map(|(_, _, e)| e).collect()
}

/// Expand `{{date}}`, `{{time}}`, `{{datetime}}`, and `{{clipboard}}` placeholders using the
/// provided Unix epoch seconds and UTC offset (in seconds). Pure and deterministic for testing.
pub fn expand_snippet_template(
    template: &str,
    clipboard: Option<&str>,
    now_unix_secs: i64,
    tz_offset_secs: i32,
) -> String {
    if !template.contains("{{") {
        return template.to_string();
    }
    let local_secs = now_unix_secs.saturating_add(i64::from(tz_offset_secs));
    let (year, month, day, hour, minute, second) = unix_secs_to_ymd_hms(local_secs);
    let date_str = format!("{year:04}-{month:02}-{day:02}");
    let time_str = format!("{hour:02}:{minute:02}:{second:02}");
    let datetime_str = format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}");
    let clip_str = clipboard.unwrap_or("");

    template
        .replace("{{datetime}}", &datetime_str)
        .replace("{{date}}", &date_str)
        .replace("{{time}}", &time_str)
        .replace("{{clipboard}}", clip_str)
}

/// Expand a snippet template using the system clock and local timezone offset.
pub fn expand_snippet_now(template: &str, clipboard: Option<&str>) -> String {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    expand_snippet_template(template, clipboard, now_secs, local_tz_offset_secs())
}

/// Read the system's current local UTC offset in seconds via POSIX `localtime_r`.
pub fn local_tz_offset_secs() -> i32 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as libc::time_t);
    // SAFETY: `libc::tm` is a plain C struct where all-zero bytes are a valid initial value before
    // `localtime_r` populates its fields.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: `now` and `tm` are valid stack-allocated values owned by this frame.
    let ptr = unsafe { libc::localtime_r(&now, &mut tm) };
    if ptr.is_null() {
        0
    } else {
        tm.tm_gmtoff as i32
    }
}

/// Pure-Rust Unix seconds -> proleptic Gregorian `(year, month, day, hour, minute, second)`
/// using Howard Hinnant's `civil_from_days` algorithm (handles negative epochs cleanly).
pub(crate) fn unix_secs_to_ymd_hms(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let hour = (sod / 3600) as u32;
    let minute = ((sod % 3600) / 60) as u32;
    let second = (sod % 60) as u32;

    let z = days.saturating_add(719_468);
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    let year = y + i64::from(m <= 2);
    (year, m, d, hour, minute, second)
}

#[cfg(test)]
mod tests {
    use super::{MAX_SNIPPET_KEY_CHARS, is_valid_snippet_key, parse_snippet_command};

    #[test]
    fn snippet_key_rejects_canonical_17_bidi_bom_zwsp_chars() {
        let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
        for ch in bidi_all.chars() {
            assert!(!is_valid_snippet_key(&format!("{ch}key")));
            assert!(!is_valid_snippet_key(&format!("k{ch}ey")));
            assert!(!is_valid_snippet_key(&format!("key{ch}")));
            assert!(parse_snippet_command(&format!("+ k{ch}ey = value")).is_none());
            assert!(parse_snippet_command(&format!("- k{ch}ey")).is_none());
        }
        assert!(is_valid_snippet_key("mail"));
        assert!(is_valid_snippet_key("签名_1"));
        assert!(is_valid_snippet_key(&"a".repeat(MAX_SNIPPET_KEY_CHARS)));
        assert!(!is_valid_snippet_key(&"a".repeat(MAX_SNIPPET_KEY_CHARS + 1)));

        for ws in ['\u{00A0}', '\u{2009}', '\u{3000}'] {
            assert!(!is_valid_snippet_key(&format!("a{ws}b")));
            assert!(parse_snippet_command(&format!("+ a{ws}b = val")).is_none());
        }
        assert_eq!(
            parse_snippet_command("+ key\u{3000}= val"),
            Some(super::SnippetCommand::Add {
                key: "key".to_string(),
                text: "val".to_string(),
            })
        );
    }
}
