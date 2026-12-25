//! Validation, Bidi/control-safe text sanitization, and bounded non-blocking sysfs readers
//! for `timers_smart::smart_nvme`.
//!
//! - **Owns**: Physical block device name and `/dev/<name>` path validation, NVMe controller
//!   derivation, single-line Bidi/control sanitizer (collapsing whitespace before `is_control()`),
//!   vendor/model composition, and bounded `O_NONBLOCK` sysfs attribute readers.
//! - **Does NOT own**: Directory enumeration (`sysfs_probe.rs`), JSON parsing or `smartctl`
//!   process invocation (`smartctl_lsblk.rs`).
//! - **Safety & degradation boundaries**: Sysfs reads deliberately pass `reject_symlink = false`
//!   to `fs_safe::read_string_bounded_strict` so `/sys/class/*` and `/sys/block/*/device`
//!   kernel symlinks resolve cleanly while keeping `O_NONBLOCK`, `fstat` regular-file verification,
//!   and the `MAX_SYSFS_ATTR_BYTES` cap.

use std::path::Path;

use crate::fs_safe::read_string_bounded_strict;

/// Upper bound on a single sysfs attribute read (`64 KiB` covers both 4 KiB and 64 KiB page kernels).
pub(super) const MAX_SYSFS_ATTR_BYTES: usize = 64 * 1024;
/// Upper bound on a Linux block device node name (kernel `DISK_NAME_LEN` is 32 bytes).
const MAX_BLOCK_NAME_LEN: usize = 64;

pub(super) const MAX_MODEL_CHARS: usize = 128;
pub(super) const MAX_SERIAL_CHARS: usize = 128;
pub(super) const MAX_FIRMWARE_CHARS: usize = 64;
pub(super) const MAX_TRANSPORT_CHARS: usize = 32;
pub(super) const MAX_STATE_CHARS: usize = 32;
pub(super) const MAX_PCIE_LINK_CHARS: usize = 64;
pub(super) const MAX_DETAIL_CHARS: usize = 512;

/// Return `true` if a `/sys/block/<name>` entry is a physical disk (`nvme*`, `sd*`, `vd*`)
/// and not a virtual loop, zram, optical, or device-mapper block node.
pub fn is_physical_block_device_name(name: &str) -> bool {
    if name.is_empty()
        || name.len() > MAX_BLOCK_NAME_LEN
        || name.contains('/')
        || name.contains("..")
    {
        return false;
    }
    if let Some(rest) = name.strip_prefix("nvme") {
        // Match `nvme<ctrl>n<ns>` (e.g. `nvme0n1`) while excluding multipath char/sub-nodes (`nvme0c0n1`)
        // and partition suffixes (`nvme0n1p1`).
        let Some((ctrl, ns)) = rest.split_once('n') else {
            return false;
        };
        return !ctrl.is_empty()
            && ctrl.bytes().all(|b| b.is_ascii_digit())
            && !ns.is_empty()
            && ns.bytes().all(|b| b.is_ascii_digit());
    }
    if let Some(rest) = name.strip_prefix("sd") {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_lowercase());
    }
    if let Some(rest) = name.strip_prefix("vd") {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_lowercase());
    }
    false
}

/// Validate that a device path passed to `smartctl` is strictly `/dev/<physical-block-name>`.
pub(super) fn is_valid_block_dev_path(dev_path: &str) -> bool {
    dev_path
        .strip_prefix("/dev/")
        .is_some_and(is_physical_block_device_name)
}

/// Derive the parent NVMe controller directory name (e.g. `nvme0`) from a namespace block name.
pub(super) fn nvme_controller_from_block_name(name: &str) -> Option<String> {
    let rest = name.strip_prefix("nvme")?;
    let (ctrl, ns) = rest.split_once('n')?;
    if !ctrl.is_empty()
        && ctrl.bytes().all(|b| b.is_ascii_digit())
        && !ns.is_empty()
        && ns.bytes().all(|b| b.is_ascii_digit())
    {
        Some(format!("nvme{ctrl}"))
    } else {
        None
    }
}

/// Return `true` for Unicode Bidi control/isolate marks and invisible zero-width format chars
/// (`U+061C`, `U+200B..=U+200F`, `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`).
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
/// length to `max_chars`. Returns `None` if nothing remains.
pub(super) fn sanitize_single_line(raw: &str, max_chars: usize) -> Option<String> {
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

/// Combine sanitized vendor and model strings, dropping redundant `ATA` or duplicate prefixes.
pub(super) fn compose_vendor_model(
    vendor: Option<String>,
    model: Option<String>,
    fallback_name: &str,
) -> String {
    let clean_v = vendor.and_then(|s| sanitize_single_line(&s, MAX_MODEL_CHARS));
    let clean_m = model.and_then(|s| sanitize_single_line(&s, MAX_MODEL_CHARS));
    let combined = match (clean_v, clean_m) {
        (Some(v), Some(m)) => {
            if v.eq_ignore_ascii_case("ATA")
                || m.to_ascii_lowercase().starts_with(&v.to_ascii_lowercase())
            {
                m
            } else {
                format!("{v} {m}")
            }
        }
        (None, Some(m)) => m,
        (Some(v), None) => v,
        (None, None) => return fallback_name.to_string(),
    };
    sanitize_single_line(&combined, MAX_MODEL_CHARS)
        .unwrap_or_else(|| fallback_name.to_string())
}

/// Read a sysfs attribute file via `O_NONBLOCK` bounded I/O without `O_NOFOLLOW` so
/// `/sys/class/*` and `/sys/block/*/device` symlinks resolve cleanly.
pub(super) fn read_sysfs_trimmed(path: &Path) -> Option<String> {
    let raw = read_string_bounded_strict(path, MAX_SYSFS_ATTR_BYTES, false).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Read a sanitized single-line string from a sysfs attribute file.
pub(super) fn read_sysfs_sanitized(path: &Path, max_chars: usize) -> Option<String> {
    let raw = read_sysfs_trimmed(path)?;
    sanitize_single_line(&raw, max_chars)
}

/// Parse an unsigned 64-bit integer from a bounded non-blocking sysfs attribute file.
pub(super) fn read_sysfs_u64(path: &Path) -> Option<u64> {
    read_sysfs_trimmed(path)?.parse::<u64>().ok()
}

/// Parse a signed 64-bit integer from a bounded non-blocking sysfs attribute file.
pub(super) fn read_sysfs_i64(path: &Path) -> Option<i64> {
    read_sysfs_trimmed(path)?.parse::<i64>().ok()
}
