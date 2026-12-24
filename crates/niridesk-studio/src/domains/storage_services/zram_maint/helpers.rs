//! Preset tables, dynamic `/proc/swaps` ZRAM device discovery, config normalizers, and
//! two-line pill button builder for `storage-zram-maint`.

use std::fs;
use std::path::Path;

use gtk4::prelude::*;

use crate::domains::set_pointer;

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

/// Dynamically discover active `/dev/zram*` swap devices from `/proc/swaps` instead of
/// hardcoding `/dev/zram0` (Rule 1: handles multi-zram or custom device numbering).
pub(super) fn detect_active_zram_devices_from_swaps(raw: &str) -> Vec<String> {
    raw.lines()
        .skip(1)
        .filter_map(|line| {
            let dev = line.split_whitespace().next()?;
            if dev.starts_with("/dev/zram") {
                Some(dev.to_string())
            } else {
                None
            }
        })
        .collect()
}

pub(super) fn probe_active_zram_devices() -> Vec<String> {
    fs::read_to_string("/proc/swaps")
        .map(|s| detect_active_zram_devices_from_swaps(&s))
        .unwrap_or_default()
}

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
