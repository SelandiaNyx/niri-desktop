//! Bounds constants, non-blocking `/proc` & sysfs readers, Bidi-safe text sanitization,
//! entry-name validation, and saturating counter delta math for `net_disk_sampler`.
//!
//! - **What this file owns**: Read size caps, row/device caps, [`read_proc_bounded`],
//!   [`read_sysfs_trimmed`], [`read_sysfs_sanitized`], [`sanitize_single_line`],
//!   [`is_safe_sysfs_entry_name`], [`clamp_finite_non_neg`], [`delta_rate`], and
//!   [`delta_sector_bytes_rate`].
//! - **Explicitly does NOT own**: Parsing `/proc` rows (`proc_parse.rs`), sysfs device
//!   classification (`sysfs_probe.rs`), or snapshot aggregation (`sampler.rs`).
//! - **Safety & degradation boundaries**: All `/proc` and sysfs reads go through
//!   [`crate::fs_safe::read_string_bounded_strict`] with `O_NONBLOCK`, `fstat` regular-file checks,
//!   and explicit byte caps. Sysfs reads deliberately pass `reject_symlink = false` (no `O_NOFOLLOW`)
//!   so kernel `/sys/class/*` and `/sys/block/*` directory/attribute symlinks resolve cleanly.

use std::path::Path;

use crate::fs_safe::read_string_bounded_strict;

use super::super::types::{MIN_DELTA_SECS, SECTOR_BYTES};

/// Upper bound on `/proc/net/dev` read (`512 KiB` handles thousands of virtual interfaces).
pub(super) const MAX_PROC_NET_DEV_BYTES: usize = 512 * 1024;
/// Upper bound on `/proc/diskstats` read (`512 KiB` covers large multi-shelf storage hosts).
pub(super) const MAX_PROC_DISKSTATS_BYTES: usize = 512 * 1024;
/// Upper bound on a single sysfs attribute read (`64 KiB` covers 4 KiB and 64 KiB page kernels).
pub(super) const MAX_SYSFS_ATTR_BYTES: usize = 64 * 1024;

/// Maximum number of parsed network interface rows retained per sample.
pub(super) const MAX_NET_INTERFACES: usize = 256;
/// Maximum number of parsed `/proc/diskstats` rows retained per sample.
pub(super) const MAX_DISKSTATS_ROWS: usize = 512;
/// Maximum number of `/sys/block` directory entries scanned before giving up on pathological trees.
pub(super) const MAX_SYS_BLOCK_DIR_SCAN: usize = 4096;
/// Maximum number of physical whole disks retained after filtering virtual/optical/partition nodes.
pub(super) const MAX_PHYSICAL_DISKS: usize = 128;
/// Maximum number of `uevent` lines scanned when looking for `DEVTYPE=`.
pub(super) const MAX_UEVENT_LINES: usize = 256;

/// Character cap for sanitized network interface names (Linux `IFNAMSIZ` is 16 bytes).
pub(super) const MAX_IFACE_NAME_CHARS: usize = 64;
/// Character cap for sanitized block device names (Linux `DISK_NAME_LEN` is 32 bytes).
pub(super) const MAX_DISK_NAME_CHARS: usize = 64;
/// Character cap for sanitized disk firmware model strings.
pub(super) const MAX_DISK_MODEL_CHARS: usize = 128;
/// Character cap for sanitized sysfs `operstate` strings.
pub(super) const MAX_OPERSTATE_CHARS: usize = 32;

/// Read a `/proc/*` snapshot file with `O_NONBLOCK | O_NOFOLLOW`, `fstat`, and byte-cap checks.
pub(super) fn read_proc_bounded(path: &Path, max_bytes: usize) -> Option<String> {
    read_string_bounded_strict(path, max_bytes, true).ok()
}

/// Read a raw bounded sysfs attribute file via `O_NONBLOCK` without `O_NOFOLLOW` so
/// `/sys/class/*` and `/sys/block/*` symlinks resolve cleanly while rejecting FIFOs/devices.
pub(super) fn read_sysfs_bounded(path: &Path, max_bytes: usize) -> Option<String> {
    read_string_bounded_strict(path, max_bytes, false).ok()
}

/// Read a trimmed non-empty sysfs attribute using bounded non-blocking I/O without `O_NOFOLLOW`.
pub(super) fn read_sysfs_trimmed(path: &Path) -> Option<String> {
    let raw = read_sysfs_bounded(path, MAX_SYSFS_ATTR_BYTES)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Read a sysfs attribute and sanitize Bidi/control chars with whitespace collapsed first.
pub(super) fn read_sysfs_sanitized(path: &Path, max_chars: usize) -> Option<String> {
    let raw = read_sysfs_trimmed(path)?;
    sanitize_single_line(&raw, max_chars)
}

/// Return `true` for Unicode Bidi control/isolate marks and invisible zero-width format chars.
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

/// Strip Bidi/format chars, collapse whitespace BEFORE `is_control()` (so `\t`/`\n`/`\r` turn into
/// single spaces instead of gluing adjacent tokens), strip remaining control chars, trim, and cap
/// length to `max_chars`. Returns `None` if nothing visible remains.
pub(in crate::resource_io) fn sanitize_single_line(raw: &str, max_chars: usize) -> Option<String> {
    if max_chars == 0 {
        return None;
    }
    let mut out = String::new();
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
    if out.is_empty() { None } else { Some(out) }
}

/// Validate a sysfs child entry name (interface or block device) before joining onto a sysfs root.
/// Rejects empty strings, path separators, NULs, `.`/`..`, and embedded whitespace.
pub(super) fn is_safe_sysfs_entry_name(name: &str, max_chars: usize) -> bool {
    !name.is_empty()
        && name.chars().count() <= max_chars
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
        && !name.contains("..")
        && !name.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Clamp `NaN`, infinities, and negative floats cleanly to `0.0`.
pub(super) fn clamp_finite_non_neg(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

/// Compute a saturating per-second counter delta rate, returning `0.0` on counter reset/wrap,
/// zero/sub-threshold/non-finite elapsed time, or non-finite division results.
pub(super) fn delta_rate(cur: u64, prev: u64, dt_secs: f64) -> f64 {
    if !dt_secs.is_finite() || dt_secs < MIN_DELTA_SECS || dt_secs <= 0.0 {
        return 0.0;
    }
    let delta = cur.saturating_sub(prev);
    if delta == 0 {
        return 0.0;
    }
    clamp_finite_non_neg(delta as f64 / dt_secs)
}

/// Compute byte/sec throughput from raw 512-byte sector counters without pre-multiplication
/// saturation loss on high cumulative sector counts.
pub(super) fn delta_sector_bytes_rate(cur_sectors: u64, prev_sectors: u64, dt_secs: f64) -> f64 {
    if !dt_secs.is_finite() || dt_secs < MIN_DELTA_SECS || dt_secs <= 0.0 {
        return 0.0;
    }
    let delta_bytes = cur_sectors
        .saturating_sub(prev_sectors)
        .saturating_mul(SECTOR_BYTES);
    if delta_bytes == 0 {
        return 0.0;
    }
    clamp_finite_non_neg(delta_bytes as f64 / dt_secs)
}
