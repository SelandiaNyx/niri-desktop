//! Strict-absolute path validation, bounded `O_NONBLOCK` proc/sysfs readers, bounded line
//! parsers, and whitespace-first Bidi/control sanitization for `health_audit::runner`.
//!
//! - **What this file owns**: Path validation (`is_strict_absolute_path`), strict XDG/state root
//!   resolution (no `/tmp` fallback), bounded `O_NONBLOCK` reads with `reject_symlink = false`
//!   so kernel symlinks (`/proc/mounts`, `/sys/class/*`) resolve safely, bounded parsers placing
//!   `.take(MAX)` after `.filter_map(...)`, and audit finding text sanitization.
//! - **Explicitly does NOT touch**: Async probe orchestration (`probes.rs`) or layer copy tables.
//! - **Safety & fault-isolation boundaries**: Rejects relative or NUL-containing paths, bounds
//!   all reads and line scans, and strips Bidi/format and control characters without gluing tokens.

use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::super::types_and_guards::HealthAuditItem;
use crate::fs_safe::{read_string_bounded_strict, resolve_xdg_dir_strict};

/// Timeout applied to each independent probe inside the 7-layer audit.
pub(super) const PROBE_TIMEOUT: Duration = Duration::from_secs(4);
/// Maximum bytes read from `/proc/swaps` or `/proc/mounts`.
pub(super) const MAX_PROC_READ_BYTES: usize = 128 * 1024;
/// Maximum bytes read from `/proc/sys/vm/swappiness`.
pub(super) const MAX_SWAPPINESS_READ_BYTES: usize = 256;
/// Maximum relevant lines inspected from proc pseudo-files after filtering.
pub(super) const MAX_PROC_LINES: usize = 4096;
/// Maximum characters retained in any single audit item text field.
pub(super) const MAX_AUDIT_TEXT_CHARS: usize = 1024;
/// Default Linux `vm.swappiness` fallback when the sysctl cannot be read or validated.
pub(super) const DEFAULT_SWAPPINESS: u32 = 60;
/// Maximum valid Linux `vm.swappiness` value (kernel permits `0..=200`).
const MAX_VALID_SWAPPINESS: u32 = 200;

/// Return `true` only when `path` is non-empty, absolute, and contains no interior NUL bytes.
pub(super) fn is_strict_absolute_path(path: &Path) -> bool {
    let bytes = path.as_os_str().as_bytes();
    !bytes.is_empty() && path.is_absolute() && !bytes.contains(&0)
}

/// Strictly resolve `$XDG_CONFIG_HOME` (or trusted `<home>/.config`), never falling back to `/tmp`.
pub(super) fn resolve_strict_xdg_config_dir() -> Option<PathBuf> {
    resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config")
        .ok()
        .filter(|p| is_strict_absolute_path(p))
}

/// Strictly resolve `$XDG_STATE_HOME/niridesk` (or trusted `<home>/.local/state/niridesk`).
pub(super) fn resolve_strict_state_root_dir() -> Option<PathBuf> {
    resolve_xdg_dir_strict("XDG_STATE_HOME", ".local/state")
        .ok()
        .map(|p| p.join("niridesk"))
        .filter(|p| is_strict_absolute_path(p))
}

/// Read a `/proc/*` or `/sys/*` attribute via `O_NONBLOCK` bounded I/O without `O_NOFOLLOW` so
/// kernel symlinks (e.g. `/proc/mounts -> self/mounts`, `/sys/class/*`) resolve cleanly while
/// `fstat` still enforces regular-file and byte-cap safety.
pub(super) fn read_proc_or_sysfs_bounded(path: &Path, max_bytes: usize) -> Option<String> {
    read_string_bounded_strict(path, max_bytes, false).ok()
}

/// Parse `/proc/swaps` for an active `/dev/zram` device, filtering blank/header lines before
/// applying the `MAX_PROC_LINES` cap.
pub(super) fn parse_zram_active(swaps_raw: &str) -> bool {
    swaps_raw
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with("Filename") {
                None
            } else {
                Some(trimmed)
            }
        })
        .take(MAX_PROC_LINES)
        .any(|line| line.contains("/dev/zram"))
}

/// Parse `/proc/sys/vm/swappiness` within the Linux kernel range `0..=200`.
pub(super) fn parse_swappiness(raw: &str) -> u32 {
    raw.trim()
        .parse::<u32>()
        .ok()
        .filter(|&v| v <= MAX_VALID_SWAPPINESS)
        .unwrap_or(DEFAULT_SWAPPINESS)
}

/// Parse `/proc/mounts` for any `btrfs` mount carrying exact option `discard=async`, filtering
/// non-btrfs/malformed lines before applying the `MAX_PROC_LINES` cap.
pub(super) fn parse_btrfs_async_discard(mounts_raw: &str) -> bool {
    mounts_raw
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let _src = fields.next()?;
            let _target = fields.next()?;
            let fstype = fields.next()?;
            let opts = fields.next()?;
            (fstype == "btrfs").then_some(opts)
        })
        .take(MAX_PROC_LINES)
        .any(|opts| opts.split(',').any(|opt| opt == "discard=async"))
}

/// Return `true` for Unicode Bidi override/isolate marks and invisible zero-width format chars.
fn is_bidi_or_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize audit display text: strip Bidi/format chars, collapse whitespace BEFORE `is_control()`
/// (so `\t`/`\n`/`\r` turn into single spaces instead of gluing adjacent tokens), strip remaining
/// control chars, trim, and cap length at `max_chars`.
pub(super) fn sanitize_audit_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars));
    let mut prev_ws = true;
    let mut count = 0_usize;

    for ch in raw.chars() {
        if is_bidi_or_format_char(ch) {
            continue;
        }
        // Check whitespace BEFORE `is_control()` because `\t`, `\n`, `\r`, `\x0B`, `\x0C` match both.
        if ch.is_whitespace() {
            if !prev_ws && count < max_chars {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }

    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Apply [`sanitize_audit_text`] to every display field on a [`HealthAuditItem`].
pub(super) fn sanitize_audit_item(mut item: HealthAuditItem) -> HealthAuditItem {
    item.layer_zh = sanitize_audit_text(&item.layer_zh, MAX_AUDIT_TEXT_CHARS);
    item.layer_en = sanitize_audit_text(&item.layer_en, MAX_AUDIT_TEXT_CHARS);
    item.title_zh = sanitize_audit_text(&item.title_zh, MAX_AUDIT_TEXT_CHARS);
    item.title_en = sanitize_audit_text(&item.title_en, MAX_AUDIT_TEXT_CHARS);
    item.detail_zh = sanitize_audit_text(&item.detail_zh, MAX_AUDIT_TEXT_CHARS);
    item.detail_en = sanitize_audit_text(&item.detail_en, MAX_AUDIT_TEXT_CHARS);
    item.hint_zh = sanitize_audit_text(&item.hint_zh, MAX_AUDIT_TEXT_CHARS);
    item.hint_en = sanitize_audit_text(&item.hint_en, MAX_AUDIT_TEXT_CHARS);
    item
}
