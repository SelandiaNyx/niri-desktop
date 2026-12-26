//! Preset tables, dynamic `/proc/swaps` ZRAM device discovery, config normalizers, and
//! two-line pill button builder for `storage-zram-maint`.
//!
//! - **What this file owns**: Static ZRAM size/algorithm presets, bounded `O_NONBLOCK`
//!   `/proc/swaps` reading, strict `/dev/zram[0-9]+` token parsing (rejecting Bidi/format and
//!   non-tab control characters), `zram-generator` presence checks, config normalizers, and the
//!   shared two-line pill button helper.
//! - **Explicitly does NOT touch**: Polkit writes (`zram_actions.rs`) or GTK card layout (`card/`).
//! - **Safety & degradation boundaries**: Passes `reject_symlink = false` to
//!   `read_string_bounded_strict` so `/proc/*` kernel symlinks resolve safely without `O_NOFOLLOW`
//!   while enforcing `O_NONBLOCK`, `fstat` regular-file checks, and a 128 KiB read ceiling.

use std::io;
use std::path::Path;

use gtk4::prelude::*;
use niridesk_sys::fs_safe::read_string_bounded_strict;

use crate::domains::set_pointer;

const PROC_SWAPS_PATH: &str = "/proc/swaps";
pub(super) const MAX_PROC_SWAPS_BYTES: usize = 128 * 1024;
const MAX_PROC_SWAPS_LINES: usize = 4096;
const MAX_ZRAM_INDEX_DIGITS: usize = 10;

pub(super) const ZRAM_SIZE_PRESETS: &[(&str, &str, &str)] = &[
    ("min(ram / 2, 4096)", "轻量化 (上限 4GiB)", "Balanced (max 4 GiB)"),
    ("min(ram / 2, 8192)", "标准上限 (上限 8GiB)", "Standard (max 8 GiB)"),
    ("ram / 2", "半数内存 (50%)", "Half RAM (50%)"),
    ("ram", "全量内存 (100%)", "Full RAM (100%)"),
];

pub(super) const ZRAM_ALGO_PRESETS: &[(&str, &str, &str)] = &[
    ("zstd", "高压缩比均衡", "High compression"),
    ("lz4", "极速低延迟", "Low latency"),
    ("lzo-rle", "轻量低开销", "Low overhead"),
];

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

/// Strictly accept only canonical `/dev/zram[0-9]+` tokens (1..=10 ASCII digits).
fn is_valid_zram_device_token(token: &str) -> bool {
    let Some(suffix) = token.strip_prefix("/dev/zram") else {
        return false;
    };
    !suffix.is_empty()
        && suffix.len() <= MAX_ZRAM_INDEX_DIGITS
        && suffix.bytes().all(|b| b.is_ascii_digit())
}

/// Dynamically discover active `/dev/zram[0-9]+` swap devices from `/proc/swaps` instead of
/// hardcoding `/dev/zram0` (Rule 1: handles multi-zram or custom device numbering).
///
/// Rejects malformed lines carrying non-tab control characters or Unicode Bidi/format marks and
/// splits strictly on ASCII whitespace so spoofed tokens (e.g. `/dev/zram\u{202E}0` or
/// `/dev/zram0\u{00A0}foo`) are never surfaced in UI labels.
pub(super) fn detect_active_zram_devices_from_swaps(raw: &str) -> Vec<String> {
    raw.lines()
        .skip(1)
        .filter_map(|line| {
            if line
                .chars()
                .any(|c| (c.is_control() && c != '\t') || is_bidi_or_format_char(c))
            {
                return None;
            }
            let dev = line.split_ascii_whitespace().next()?;
            is_valid_zram_device_token(dev).then(|| dev.to_string())
        })
        .take(MAX_PROC_SWAPS_LINES)
        .collect()
}

/// Read `/proc/swaps` (or a test fixture path) with `O_NONBLOCK` and an explicit byte ceiling.
///
/// Intentionally passes `reject_symlink = false` so `O_NOFOLLOW` is NEVER applied to `/proc/*`
/// kernel pseudo-files; `fstat` regular-file and byte-cap checks still apply inside `fs_safe`.
pub(super) fn read_proc_swaps_bounded(path: &Path, max_bytes: usize) -> io::Result<String> {
    read_string_bounded_strict(path, max_bytes, false)
}

/// Probe active `/dev/zram*` devices from `/proc/swaps`. Callers must invoke this on a blocking
/// worker thread (e.g. `tokio::task::spawn_blocking`), never on the GTK main thread.
pub(super) fn probe_active_zram_devices() -> Vec<String> {
    read_proc_swaps_bounded(Path::new(PROC_SWAPS_PATH), MAX_PROC_SWAPS_BYTES)
        .map(|s| detect_active_zram_devices_from_swaps(&s))
        .unwrap_or_default()
}

/// Check whether `zram-generator` is installed on the host. Callers must invoke this on a
/// blocking worker thread (e.g. `tokio::task::spawn_blocking`), never on the GTK main thread.
pub(super) fn is_zram_generator_installed() -> bool {
    [
        "/usr/lib/systemd/system-generators/zram-generator",
        "/lib/systemd/system-generators/zram-generator",
        "/usr/local/lib/systemd/system-generators/zram-generator",
        "/usr/lib/systemd/system/systemd-zram-setup@.service",
    ]
    .iter()
    .any(|p| Path::new(p).exists())
}

pub(super) fn normalize_zram_size_preset(raw: &str) -> &'static str {
    let compact: String = raw
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    match compact.as_str() {
        "min(ram/2,4096)" => "min(ram / 2, 4096)",
        "min(ram/2,8192)" => "min(ram / 2, 8192)",
        "ram/2" => "ram / 2",
        "ram" => "ram",
        _ => "min(ram / 2, 4096)",
    }
}

pub(super) fn normalize_zram_algo(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "lz4" => "lz4",
        "lzo-rle" => "lzo-rle",
        _ => "zstd",
    }
}

pub(super) fn make_two_line_pill(
    top_txt: &str,
    sub_txt: &str,
    top_user_content: bool,
    sub_user_content: bool,
    active: bool,
) -> gtk4::Button {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.set_halign(gtk4::Align::Start);

    let top = gtk4::Label::new(Some(top_txt));
    top.add_css_class("nd-row-title");
    if top_user_content {
        top.add_css_class("nd-user-content");
    }
    top.set_halign(gtk4::Align::Start);

    let sub = gtk4::Label::new(Some(sub_txt));
    sub.add_css_class("nd-caption");
    if sub_user_content {
        sub.add_css_class("nd-user-content");
    }
    sub.set_halign(gtk4::Align::Start);

    col.append(&top);
    col.append(&sub);

    let btn = gtk4::Button::builder().child(&col).build();
    btn.add_css_class("nd-pill-btn");
    if active {
        btn.add_css_class("active");
    }
    set_pointer(&btn);
    btn
}
