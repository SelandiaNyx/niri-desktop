//! Bounded `hwdata` (`pci.ids`/`usb.ids`) readers and canonical 17-char Bidi/control sanitizers
//! for `device_tree`.
//!
//! - **What this file owns**: Line/byte/scan safety caps, non-blocking regular-file `hwdata`
//!   reader opening (`O_NONBLOCK` + `fstat` regular check), reusable-buffer line iteration with
//!   oversized-line skipping, and Bidi/control sanitization for hardware names and reports.
//! - **Explicitly does NOT touch**: Never spawns subprocesses or follows FIFOs/device nodes.
//! - **Symlink policy**: Passes no `O_NOFOLLOW` when opening `/usr/share/hwdata/*.ids` so
//!   distribution symlinks resolve cleanly while `fstat` (`meta.is_file()`) rejects FIFOs/devices.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Take};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use super::MAX_HWDATA_IDS_BYTES;

/// Hard line cap for `pci.ids` / `usb.ids` parsing (Arch ships ~44K PCI and ~26K USB lines).
pub(super) const MAX_HWDATA_IDS_LINES: usize = 250_000;
/// Maximum single line length accepted from `pci.ids` / `usb.ids` before skipping it safely.
pub(super) const MAX_HWDATA_LINE_BYTES: usize = 4096;
/// Maximum directory entries scanned under `/sys/bus/pci/devices` or `/sys/bus/usb/devices`.
pub(super) const MAX_SYSFS_SCAN_ENTRIES: usize = 4096;
/// Maximum child USB interface entries scanned inside a single USB device directory.
pub(super) const MAX_USB_CHILD_SCAN: usize = 256;
/// Byte ceiling for a single sysfs attribute read (covers 4 KiB and 64 KiB page kernels).
pub(super) const MAX_SYSFS_ATTR_BYTES: usize = 64 * 1024;
/// Character cap for single-line hardware identifiers and descriptions.
pub(super) const MAX_HW_TEXT_CHARS: usize = 256;

/// Canonical 17-char Unicode Bidi control/isolate and invisible zero-width format predicate.
pub(super) fn is_bidi_or_format_char(c: char) -> bool {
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

/// Strip canonical 17-char Bidi/format chars, collapse whitespace BEFORE `is_control()`, strip
/// remaining control chars, trim, and cap to `max_chars`.
pub(super) fn sanitize_hw_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut prev_ws = true;
    let mut count = 0_usize;

    for ch in raw.chars() {
        if is_bidi_or_format_char(ch) {
            continue;
        }
        // Check whitespace BEFORE `is_control()` so `\t`/`\n`/`\r` collapse to spaces.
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

/// Strip canonical 17-char Bidi/format chars and control characters except `\n` and `\t` so
/// multiline Markdown diagnostic reports stay cleanly formatted and Trojan-Source-free.
pub(super) fn strip_bidi_and_non_layout_controls(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if is_bidi_or_format_char(ch) {
            continue;
        }
        if ch.is_control() && ch != '\n' && ch != '\t' {
            continue;
        }
        out.push(ch);
    }
    out
}

/// Open a `hwdata` ID table with `O_NONBLOCK`, `fstat` regular-file verification, and a hard
/// `MAX_HWDATA_IDS_BYTES` read cap (allowing distro symlinks while rejecting FIFOs/devices).
pub(super) fn open_hwdata_ids_reader(path: &Path) -> Option<BufReader<Take<File>>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    Some(BufReader::new(file.take(MAX_HWDATA_IDS_BYTES)))
}

/// Iterate lines from `reader` using a single reusable byte buffer, enforcing
/// `MAX_HWDATA_IDS_LINES` and skipping lines exceeding `MAX_HWDATA_LINE_BYTES` or invalid UTF-8.
/// Stops early when `on_line` returns `false`.
pub(super) fn for_each_hwdata_line<R: BufRead>(mut reader: R, mut on_line: impl FnMut(&str) -> bool) {
    let mut buf = Vec::with_capacity(256);
    for _ in 0..MAX_HWDATA_IDS_LINES {
        buf.clear();
        let read = match reader.read_until(b'\n', &mut buf) {
            Ok(n) => n,
            Err(_) => break,
        };
        if read == 0 {
            break;
        }
        if buf.len() > MAX_HWDATA_LINE_BYTES {
            continue;
        }
        let Ok(line) = std::str::from_utf8(&buf) else {
            continue;
        };
        let trimmed_end = line.trim_end_matches(['\r', '\n']);
        if !on_line(trimmed_end) {
            break;
        }
    }
}
