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
use niridesk_sys::{PowerHardwareStatus, probe_power_hardware_status, probe_zram0_runtime};

use crate::domains::set_pointer;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

const PROC_SWAPS_PATH: &str = "/proc/swaps";
pub(super) const MAX_PROC_SWAPS_BYTES: usize = 128 * 1024;
const MAX_PROC_SWAPS_LINES: usize = 4096;
const MAX_ZRAM_INDEX_DIGITS: usize = 10;

pub(super) const ZRAM_SIZE_PRESETS: &[(&str, &str, &str)] = &[
    (
        "min(ram / 2, 4096)",
        "轻量化 (上限 4GiB)",
        "Balanced (max 4 GiB)",
    ),
    (
        "min(ram / 2, 8192)",
        "标准上限 (上限 8GiB)",
        "Standard (max 8 GiB)",
    ),
    ("ram / 2", "半数内存 (50%)", "Half RAM (50%)"),
    ("ram", "全量内存 (100%)", "Full RAM (100%)"),
];

pub(super) const ZRAM_ALGO_PRESETS: &[(&str, &str, &str)] = &[
    ("zstd", "高压缩比均衡", "High compression"),
    ("lz4", "极速低延迟", "Low latency"),
    ("lzo-rle", "轻量低开销", "Low overhead"),
];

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
    if !has_swap_header(raw) {
        return Vec::new();
    }
    let mut seen = std::collections::HashSet::new();
    raw.lines()
        .skip(1)
        .filter_map(|line| {
            if line
                .chars()
                .any(|c| (c.is_control() && c != '\t') || is_bidi_or_invisible_format(c))
            {
                return None;
            }
            let mut columns = line.split_ascii_whitespace();
            let dev = columns.next()?;
            if !is_valid_zram_device_token(dev) || columns.next()? != "partition" {
                return None;
            }
            let size = columns.next()?.parse::<u64>().ok()?;
            let used = columns.next()?.parse::<u64>().ok()?;
            columns.next()?.parse::<i32>().ok()?;
            (size > 0 && used <= size && columns.next().is_none() && seen.insert(dev))
                .then(|| dev.to_owned())
        })
        .take(MAX_PROC_SWAPS_LINES)
        .collect()
}

// Linux mm/swapfile.c emits this five-column header. A failed or
// malformed read must not become a false "inactive" indication.
fn has_swap_header(raw: &str) -> bool {
    raw.lines().next().is_some_and(|header| {
        header
            .split_ascii_whitespace()
            .eq(["Filename", "Type", "Size", "Used", "Priority"])
    })
}

/// Read `/proc/swaps` (or a test fixture path) with `O_NONBLOCK` and an explicit byte ceiling.
///
/// Intentionally passes `reject_symlink = false` so `O_NOFOLLOW` is NEVER applied to `/proc/*`
/// kernel pseudo-files; `fstat` regular-file and byte-cap checks still apply inside `fs_safe`.
pub(super) fn read_proc_swaps_bounded(path: &Path, max_bytes: usize) -> io::Result<String> {
    read_string_bounded_strict(path, max_bytes, false)
}

/// Readout is live data. The editable boot fragment has its own asynchronous
/// path so a status refresh cannot replace an unsaved size or algorithm.
pub(super) struct RuntimeStatus {
    pub power: PowerHardwareStatus,
    pub generator: bool,
    pub devices: Option<Vec<String>>,
}

pub(super) fn probe_runtime() -> RuntimeStatus {
    let devices = read_proc_swaps_bounded(Path::new(PROC_SWAPS_PATH), MAX_PROC_SWAPS_BYTES)
        .ok()
        .filter(|raw| has_swap_header(raw))
        .map(|raw| detect_active_zram_devices_from_swaps(&raw));
    let (bytes, algorithm) = probe_zram0_runtime();
    let mut power = probe_power_hardware_status();
    // The general power snapshot accepts config fallbacks, even a default
    // algorithm. Only present the selected zram0 sysfs values as measurements.
    power.zram_active = devices.as_ref().is_some_and(|list| !list.is_empty());
    power.zram_algo = algorithm.unwrap_or_else(|| "—".into());
    power.zram_size_expr = bytes
        .map(|value| format!("{} MiB", value / 1_048_576))
        .unwrap_or_else(|| "—".into());
    RuntimeStatus {
        power,
        generator: is_zram_generator_installed(),
        devices,
    }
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

/// An unrecognized or inherited value must leave every preset unselected.
/// Match only spacing variants of validated expressions, not hidden controls.
pub(super) fn normalize_zram_size_preset(raw: &str) -> Option<&'static str> {
    let compact = |v: &str| v.replace([' ', '\t'], "");
    let key = compact(raw);
    ZRAM_SIZE_PRESETS
        .iter()
        .find(|(value, _, _)| compact(value) == key)
        .map(|p| p.0)
}

pub(super) fn normalize_zram_algo(raw: &str) -> Option<&'static str> {
    ZRAM_ALGO_PRESETS
        .iter()
        .find(|(value, _, _)| *value == raw.trim_matches([' ', '\t']))
        .map(|p| p.0)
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
