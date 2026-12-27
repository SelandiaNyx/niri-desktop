//! Unit tests for `mounts_card` backing-device grouping, badge/subtitle formatting,
//! removable drive display names, and single-language UI copy hygiene.

use std::path::PathBuf;

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::DiskTelemetry;

use super::grouping::{
    MAX_DISPLAY_FIELD_CHARS, MAX_DISPLAY_PATH_CHARS, MAX_ERROR_DISPLAY_CHARS,
    count_unique_filesystems, format_hero_badge, format_mount_subtitle, format_nvme_temp_pill,
    format_removable_display_name, format_sensor_tooltip, group_mounts_by_device,
    sanitize_display_text, sanitize_usage_percent,
};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-ASCII, non-control Unicode `White_Space` code points (excludes ASCII `' '`).
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

fn disk(mount_point: &str, device: &str, fs_type: &str) -> DiskTelemetry {
    DiskTelemetry {
        mount_point: PathBuf::from(mount_point),
        device: device.to_string(),
        fs_type: fs_type.to_string(),
        total_bytes: 1000,
        available_bytes: 400,
        used_bytes: 600,
        usage_percent: 60.0,
    }
}

#[test]
fn group_mounts_empty_returns_empty() {
    assert!(group_mounts_by_device(&[]).is_empty());
    assert_eq!(count_unique_filesystems(&[]), 0);
}

#[test]
fn group_mounts_deduplicates_btrfs_subvolumes_and_prefers_root() {
    let mounts = vec![
        disk("/home", "/dev/nvme0n1p2", "btrfs"),
        disk("/.snapshots", "/dev/nvme0n1p2", "btrfs"),
        disk("/", "/dev/nvme0n1p2", "btrfs"),
        disk("/home", "/dev/nvme0n1p2", "btrfs"),
        disk("/boot", "/dev/nvme0n1p1", "vfat"),
    ];

    let grouped = group_mounts_by_device(&mounts);
    assert_eq!(grouped.len(), 2);
    assert_eq!(count_unique_filesystems(&mounts), 2);
    assert_eq!(grouped[0].primary.mount_point, PathBuf::from("/"));
    assert_eq!(
        grouped[0].sub_mounts,
        vec!["/", "/.snapshots", "/home"]
    );
    assert_eq!(grouped[1].primary.mount_point, PathBuf::from("/boot"));
    assert_eq!(grouped[1].sub_mounts, vec!["/boot"]);
}

#[test]
fn group_mounts_prefers_shorter_path_then_lexicographical_when_non_root() {
    let mounts = vec![
        disk("/mnt/data/archive", "/dev/sdb1", "ext4"),
        disk("/mnt/b", "/dev/sdb1", "ext4"),
        disk("/mnt/a", "/dev/sdb1", "ext4"),
    ];

    let grouped = group_mounts_by_device(&mounts);
    assert_eq!(grouped.len(), 1);
    assert_eq!(grouped[0].primary.mount_point, PathBuf::from("/mnt/a"));
    assert_eq!(
        grouped[0].sub_mounts,
        vec!["/mnt/a", "/mnt/b", "/mnt/data/archive"]
    );
}

#[test]
fn group_mounts_falls_back_to_mount_point_when_device_is_blank() {
    let mounts = vec![
        disk("/mnt/alpha", "   ", "tmpfs"),
        disk("/mnt/beta", "", "tmpfs"),
    ];

    let grouped = group_mounts_by_device(&mounts);
    assert_eq!(grouped.len(), 2);
    assert_eq!(grouped[0].primary.mount_point, PathBuf::from("/mnt/alpha"));
    assert_eq!(grouped[1].primary.mount_point, PathBuf::from("/mnt/beta"));
}

#[test]
fn format_hero_badge_preserves_units_suffix_in_both_locales() {
    let mounts = vec![
        disk("/", "/dev/nvme0n1p2", "btrfs"),
        disk("/home", "/dev/nvme0n1p2", "btrfs"),
        disk("/boot", "/dev/nvme0n1p1", "vfat"),
    ];

    assert_eq!(
        format_hero_badge("5 个文件系统 · 12 个服务", &mounts, UiLocale::ZhCn),
        "2 个文件系统 · 12 个服务"
    );
    assert_eq!(
        format_hero_badge("5 Disks · 12 Units", &mounts, UiLocale::EnUs),
        "2 Disks · 12 Units"
    );
    assert_eq!(
        format_hero_badge("5 Disks", &mounts, UiLocale::EnUs),
        "2 Disks"
    );
}

#[test]
fn format_mount_subtitle_handles_dev_prefix_and_subvolumes() {
    let d = disk("/", "/dev/nvme0n1p2", "btrfs");
    assert_eq!(
        format_mount_subtitle(&d, 3, UiLocale::ZhCn).as_deref(),
        Some("btrfs · nvme0n1p2 · 3 个子卷挂载点")
    );
    assert_eq!(
        format_mount_subtitle(&d, 3, UiLocale::EnUs).as_deref(),
        Some("btrfs · nvme0n1p2 · 3 subvolume mounts")
    );
    assert_eq!(
        format_mount_subtitle(&d, 1, UiLocale::EnUs).as_deref(),
        Some("btrfs · nvme0n1p2")
    );
    assert_eq!(
        format_mount_subtitle(&disk("/tmp", "", ""), 1, UiLocale::EnUs),
        None
    );
}

#[test]
fn format_removable_display_name_handles_blank_and_named_labels() {
    assert_eq!(
        format_removable_display_name("   ", "/dev/sda1"),
        "/dev/sda1"
    );
    assert_eq!(
        format_removable_display_name(" MyUSB ", "/dev/sda1"),
        "MyUSB (/dev/sda1)"
    );
}

#[test]
fn mounts_card_copy_passes_single_language_audit() {
    let mounts = vec![disk("/", "/dev/nvme0n1p2", "btrfs")];
    for loc in UiLocale::ALL {
        let badge = format_hero_badge("1", &mounts, loc);
        assert_eq!(validate_single_language_copy(loc, &badge), Ok(()));

        for s in [
            tr(
                loc,
                "磁盘分区、NVMe 温度与移动存储",
                "Disk Partitions, NVMe Thermals & Removable Drives",
            ),
            tr(
                loc,
                "实时监控各文件系统空间使用率与固态硬盘温度，安全挂载或弹出 UDisks2 外接设备。",
                "Track partition capacity and NVMe temperatures, and mount or eject removable USB/NVMe media via UDisks2.",
            ),
            tr(loc, "刷新磁盘", "Refresh"),
            tr(
                loc,
                "系统核心分区受写保护，仅移动设备支持卸载弹出。",
                "System partitions are protected; only removable media can be unmounted.",
            ),
            tr(
                loc,
                "暂无已挂载的本地文件系统分区（可点击右上角刷新重试）。",
                "No active local filesystem mount points detected (click Refresh to retry).",
            ),
            tr(loc, "展开全部子卷与共享挂载点", "All Subvolume & Shared Mount Points"),
            tr(
                loc,
                "当前未插入可移动 USB 或外置存储设备（插入后支持 UDisks2 一键挂载与安全弹出）。",
                "No removable USB or external drives detected (UDisks2 mount and eject appear automatically when connected).",
            ),
            tr(loc, "安全弹出", "Eject"),
            tr(loc, "挂载设备", "Mount"),
            tr(loc, "只读预览模式", "Read-only preview"),
            tr(
                loc,
                "安全卸载并弹出此可移动存储设备",
                "Safely unmount and eject this removable drive",
            ),
            tr(
                loc,
                "挂载此可移动存储设备以供文件访问",
                "Mount this removable drive for file access",
            ),
            tr(loc, "已安全卸载移动设备。", "Device ejected safely."),
            tr(loc, "未命名挂载点", "Unnamed mount"),
            tr(loc, "未知移动设备", "Unknown removable drive"),
            tr(loc, "已挂载移动设备。", "Removable drive mounted."),
            tr(loc, "移动设备操作失败。", "Removable drive action failed."),
            tr(
                loc,
                "请确认没有正在进行的文件拷贝或打开的文件，卸载后即可安全拔出设备。是否继续？",
                "Make sure no files are actively being written to this drive before unmounting. Continue?",
            ),
        ] {
            assert_eq!(
                validate_single_language_copy(loc, s),
                Ok(()),
                "copy violation for {loc:?}: {s:?}"
            );
        }
    }
}

#[test]
fn sanitize_display_text_strips_all_17_bidi_and_controls_after_whitespace() {
    let all_17 = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\
                  \u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\
                  \u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    assert_eq!(
        sanitize_display_text(&format!("{all_17}\r\n\t\x00\x07\x1b\x7f"), 64),
        ""
    );
    assert_eq!(
        sanitize_display_text("  /mnt/a\t\n\u{202E}\u{2060}\x1b\x00b\r\n\u{FEFF}  ", 64),
        "/mnt/a b"
    );
    assert_eq!(sanitize_display_text("alpha beta", 7), "alpha…");
    assert_eq!(sanitize_display_text("abcdef", 4), "abc…");
    assert_eq!(sanitize_display_text("abcdef", 1), "…");
    assert_eq!(sanitize_display_text("abcdef", 0), "");
    assert_eq!(sanitize_display_text("你好世界", 3), "你好…");
}

#[test]
fn non_finite_floats_are_clamped_and_formatted_safely() {
    assert_eq!(sanitize_usage_percent(f32::NAN), 0.0);
    assert_eq!(sanitize_usage_percent(f32::INFINITY), 0.0);
    assert_eq!(sanitize_usage_percent(f32::NEG_INFINITY), 0.0);
    assert_eq!(sanitize_usage_percent(-5.0), 0.0);
    assert_eq!(sanitize_usage_percent(-0.0).to_bits(), 0.0_f32.to_bits());
    assert_eq!(sanitize_usage_percent(142.5), 100.0);
    assert_eq!(sanitize_usage_percent(67.5), 67.5);

    assert_eq!(format_nvme_temp_pill(f32::NAN), "NVMe --°C");
    assert_eq!(format_nvme_temp_pill(f32::INFINITY), "NVMe --°C");
    assert_eq!(format_nvme_temp_pill(f32::NEG_INFINITY), "NVMe --°C");
    assert_eq!(format_nvme_temp_pill(-0.0), "NVMe 0°C");
    assert_eq!(format_nvme_temp_pill(42.4), "NVMe 42°C");
}

#[test]
fn formatters_sanitize_hostile_device_label_sensor_and_badge_text() {
    let hostile = disk("/mnt/x", "\u{202E}/dev/nvme0n1p2\x07", "btrfs\u{2060}\n\x1b");
    assert_eq!(
        format_mount_subtitle(&hostile, 1, UiLocale::EnUs).as_deref(),
        Some("btrfs · nvme0n1p2")
    );
    assert_eq!(
        format_removable_display_name("\u{202E}\t\x00", "/dev/sdb1\u{2066}\x1b"),
        "/dev/sdb1"
    );
    assert_eq!(
        format_removable_display_name("My\nUSB\u{FEFF}", "/dev/sdb1\u{2060}"),
        "My USB (/dev/sdb1)"
    );
    assert_eq!(
        format_sensor_tooltip("nvme\u{202E}", "Composite\n\x07"),
        Some("nvme · Composite".to_string())
    );
    assert_eq!(format_sensor_tooltip("\u{202E}", " \t\x00"), None);
    let mounts = vec![disk("/", "/dev/nvme0n1p2", "btrfs")];
    assert_eq!(
        format_hero_badge("1 Disks · \u{202E}\x07\n", &mounts, UiLocale::EnUs),
        "1 Disks"
    );
    assert_eq!(
        format_hero_badge("1 Disks · \u{202E}12\tUnits\x07", &mounts, UiLocale::EnUs),
        "1 Disks · 12 Units"
    );
}

#[test]
fn unicode_matrix_17_bidi_65_controls_18_ws_across_formatters() {
    let mut ctrl_count = 0_usize;
    for ch in all_65_controls() {
        ctrl_count += 1;
        let wrapped = format!("a{ch}b");
        let expected_single = if matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        ) {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(
            sanitize_display_text(&wrapped, 32),
            expected_single,
            "control U+{:04X}",
            ch as u32
        );
        assert_eq!(
            format_sensor_tooltip(&ch.to_string(), &ch.to_string()),
            None,
            "tooltip only control U+{:04X}",
            ch as u32
        );
        assert_eq!(
            format_removable_display_name(&ch.to_string(), "/dev/sdc1"),
            "/dev/sdc1",
            "removable label control U+{:04X}",
            ch as u32
        );
    }
    assert_eq!(ctrl_count, 65);

    for ch in ALL_17_BIDI {
        let s = format!("x{ch}y");
        assert_eq!(sanitize_display_text(&s, 32), "xy", "bidi U+{:04X}", ch as u32);
        assert_eq!(
            format_sensor_tooltip(&ch.to_string(), "lbl"),
            Some("lbl".to_string()),
            "tooltip bidi U+{:04X}",
            ch as u32
        );
        assert_eq!(
            format_removable_display_name(&ch.to_string(), &format!("{ch}/dev/sdd1")),
            "/dev/sdd1",
            "removable bidi U+{:04X}",
            ch as u32
        );
    }

    assert_eq!(UNICODE_WS_18.len(), 18);
    for ch in UNICODE_WS_18 {
        assert!(
            ch.is_whitespace() && !ch.is_control(),
            "not non-control ws U+{:04X}",
            ch as u32
        );
        assert_eq!(
            sanitize_display_text(&format!("{ch}a{ch}b{ch}"), 32),
            "a b",
            "ws U+{:04X}",
            ch as u32
        );
        assert_eq!(
            format_removable_display_name(&ch.to_string(), "/dev/sde1"),
            "/dev/sde1",
            "removable ws U+{:04X}",
            ch as u32
        );
        assert_eq!(
            format_sensor_tooltip(&ch.to_string(), &ch.to_string()),
            None,
            "tooltip ws U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn group_mounts_edge_cases_whitespace_trim_unicode_paths_and_blank_dedup() {
    let mounts = vec![
        disk("/mnt/dup", "", "tmpfs"),
        disk("/mnt/dup", "   ", "tmpfs"),
        disk("/mnt/trimmed", "  /dev/sdc1\t", "ext4"),
        disk("/mnt/c", "/dev/sdc1", "ext4"),
        // NOTE: group_mounts_by_device trims ASCII/Unicode whitespace only, so a device string
        // containing only Bidi/control chars is not treated as blank and forms its own group.
        disk("/mnt/bidi", "\u{202E}\x07", "tmpfs"),
    ];

    let grouped = group_mounts_by_device(&mounts);
    assert_eq!(grouped.len(), 3);
    assert_eq!(count_unique_filesystems(&mounts), 3);

    assert_eq!(grouped[0].primary.mount_point, PathBuf::from("/mnt/dup"));
    assert_eq!(grouped[0].sub_mounts, vec!["/mnt/dup"]);

    assert_eq!(grouped[1].primary.mount_point, PathBuf::from("/mnt/c"));
    assert_eq!(grouped[1].sub_mounts, vec!["/mnt/c", "/mnt/trimmed"]);

    assert_eq!(grouped[2].primary.mount_point, PathBuf::from("/mnt/bidi"));
    assert_eq!(grouped[2].sub_mounts, vec!["/mnt/bidi"]);

    // Tie-break compares byte length before lexicographical order (`"é"` is 2 bytes).
    let utf8_mounts = vec![
        disk("/é", "/dev/sdd1", "ext4"),
        disk("/ab", "/dev/sdd1", "ext4"),
    ];
    let utf8_grouped = group_mounts_by_device(&utf8_mounts);
    assert_eq!(utf8_grouped.len(), 1);
    assert_eq!(utf8_grouped[0].primary.mount_point, PathBuf::from("/ab"));
    assert_eq!(utf8_grouped[0].sub_mounts, vec!["/ab", "/é"]);
}

#[test]
fn format_hero_badge_handles_empty_multiple_separators_and_long_suffix() {
    let mounts: Vec<DiskTelemetry> = vec![];
    assert_eq!(format_hero_badge("", &mounts, UiLocale::EnUs), "0 Disks");
    assert_eq!(format_hero_badge("", &mounts, UiLocale::ZhCn), "0 个文件系统");
    assert_eq!(
        format_hero_badge("3 Disks · ", &mounts, UiLocale::EnUs),
        "0 Disks"
    );
    // NOTE: format_hero_badge uses `.split(" · ").nth(1)`, so any segment after a second
    // `" · "` separator is dropped instead of preserved.
    assert_eq!(
        format_hero_badge("3 Disks · 7 Units · Extra", &mounts, UiLocale::EnUs),
        "0 Disks · 7 Units"
    );
    let long_suffix = format!("3 Disks · {}", "U".repeat(MAX_DISPLAY_FIELD_CHARS + 20));
    let badge = format_hero_badge(&long_suffix, &mounts, UiLocale::EnUs);
    let suffix_part = badge.split(" · ").nth(1).unwrap_or("");
    assert_eq!(suffix_part.chars().count(), MAX_DISPLAY_FIELD_CHARS);
    assert!(suffix_part.ends_with('…'));
}

#[test]
fn format_mount_subtitle_and_removable_name_boundaries_and_truncation() {
    // Only "/dev/" prefix left after sanitization omits the empty short_dev segment.
    let dev_only = disk("/", "/dev/\u{202E}\x07 ", "btrfs");
    assert_eq!(
        format_mount_subtitle(&dev_only, 1, UiLocale::EnUs).as_deref(),
        Some("btrfs")
    );
    // Non-/dev/ backing device (e.g. tmpfs / remote share) is kept intact.
    let tmpfs = disk("/run", "tmpfs", "tmpfs");
    assert_eq!(
        format_mount_subtitle(&tmpfs, 0, UiLocale::EnUs).as_deref(),
        Some("tmpfs · tmpfs")
    );
    // Blank device and fs_type with multiple subvolumes still surfaces the count.
    let blank = disk("/mnt/x", " ", "");
    assert_eq!(
        format_mount_subtitle(&blank, 2, UiLocale::ZhCn).as_deref(),
        Some("2 个子卷挂载点")
    );
    assert_eq!(
        format_mount_subtitle(&blank, usize::MAX, UiLocale::EnUs).as_deref(),
        Some(format!("{} subvolume mounts", usize::MAX).as_str())
    );
    assert_eq!(
        validate_single_language_copy(
            UiLocale::ZhCn,
            format_mount_subtitle(&disk("/", "/dev/nvme0n1p2", "btrfs"), 2, UiLocale::ZhCn)
                .as_deref()
                .unwrap_or("")
        ),
        Ok(())
    );
    assert_eq!(
        validate_single_language_copy(
            UiLocale::EnUs,
            format_mount_subtitle(&disk("/", "/dev/nvme0n1p2", "btrfs"), 2, UiLocale::EnUs)
                .as_deref()
                .unwrap_or("")
        ),
        Ok(())
    );

    // Removable display name empty/one-sided/max-length truncation.
    assert_eq!(format_removable_display_name("", ""), "");
    assert_eq!(format_removable_display_name("Archive", "\u{202E}\x00"), "Archive");
    let long_label = "L".repeat(MAX_DISPLAY_FIELD_CHARS + 10);
    let long_dev = format!("/dev/{}", "d".repeat(MAX_DISPLAY_PATH_CHARS + 10));
    let combined = format_removable_display_name(&long_label, &long_dev);
    let (lbl_part, dev_part) = combined
        .split_once(" (")
        .map(|(l, r)| (l, r.trim_end_matches(')')))
        .expect("expected label (dev) format");
    assert_eq!(lbl_part.chars().count(), MAX_DISPLAY_FIELD_CHARS);
    assert!(lbl_part.ends_with('…'));
    assert_eq!(dev_part.chars().count(), MAX_DISPLAY_PATH_CHARS);
    assert!(dev_part.ends_with('…'));

    // Sensor tooltip one-sided and truncation boundaries.
    assert_eq!(
        format_sensor_tooltip("nvme", "\u{200B}"),
        Some("nvme".to_string())
    );
    assert_eq!(
        format_sensor_tooltip("", "Composite"),
        Some("Composite".to_string())
    );
    let long_sub = "S".repeat(MAX_DISPLAY_FIELD_CHARS + 5);
    let tip = format_sensor_tooltip(&long_sub, "").expect("non-empty tooltip");
    assert_eq!(tip.chars().count(), MAX_DISPLAY_FIELD_CHARS);
    assert!(tip.ends_with('…'));
    const { assert!(MAX_ERROR_DISPLAY_CHARS >= MAX_DISPLAY_FIELD_CHARS) };
}

#[test]
fn float_helpers_handle_subnormals_extremes_and_rounding() {
    assert_eq!(sanitize_usage_percent(f32::MIN), 0.0);
    assert_eq!(sanitize_usage_percent(f32::MAX), 100.0);
    assert_eq!(sanitize_usage_percent(f32::MIN_POSITIVE), f32::MIN_POSITIVE);
    assert_eq!(sanitize_usage_percent(100.0001), 100.0);
    assert_eq!(sanitize_usage_percent(0.0).to_bits(), 0.0_f32.to_bits());
    assert_eq!(sanitize_usage_percent(100.0), 100.0);

    assert_eq!(format_nvme_temp_pill(0.0), "NVMe 0°C");
    assert_eq!(format_nvme_temp_pill(-12.6), "NVMe -13°C");
    assert_eq!(format_nvme_temp_pill(42.5), "NVMe 42°C");
    assert_eq!(format_nvme_temp_pill(43.5), "NVMe 44°C");
    assert_eq!(format_nvme_temp_pill(42.6), "NVMe 43°C");
    assert!(format_nvme_temp_pill(f32::MAX).starts_with("NVMe "));
    assert!(format_nvme_temp_pill(f32::MIN).starts_with("NVMe -"));
}
