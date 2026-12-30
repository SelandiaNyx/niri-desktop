//! Unit tests for `disks_mounts` cache stat formatting, SMART/fstab badges and summaries,
//! re-exported backing-device counting, and display sanitization bounds.

use std::collections::HashSet;
use std::path::PathBuf;

use niridesk_design::{contains_cjk, tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{BlockDeviceHealthInfo, DiskTelemetry, DriveMediaKind, SmartHealthStatus};

use super::cleaner_card::format_cache_stat;
use super::mounts_card::{MAX_ERROR_DISPLAY_CHARS, count_unique_filesystems, sanitize_display_text};
use super::smart_fstab_card::{
    drive_media_badge, format_smart_fstab_summary, smart_report_summary_badge_kind,
    smart_status_badge_spec,
};
use crate::domains::BadgeKind;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-ASCII, non-control Unicode `White_Space` code points (excludes ASCII `' '`).
const ALL_18_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

type CacheStatCase = (u64, usize, &'static str);
type SmartBadgeExpect = (SmartHealthStatus, fn(BadgeKind) -> bool);

const ALL_MEDIA_KINDS: [DriveMediaKind; 4] = [
    DriveMediaKind::NvmeSsd,
    DriveMediaKind::SataOrVirtualSsd,
    DriveMediaKind::Hdd,
    DriveMediaKind::Unknown,
];

const ALL_SMART_STATUSES: [SmartHealthStatus; 8] = [
    SmartHealthStatus::NotChecked,
    SmartHealthStatus::Incomplete,
    SmartHealthStatus::Healthy,
    SmartHealthStatus::Warning,
    SmartHealthStatus::Failed,
    SmartHealthStatus::PermissionRequired,
    SmartHealthStatus::ToolUnavailable,
    SmartHealthStatus::Unsupported,
];

fn disk_fixture(mount_point: &str, device: &str, fs_type: &str) -> DiskTelemetry {
    DiskTelemetry {
        mount_point: PathBuf::from(mount_point),
        device: device.to_string(),
        fs_type: fs_type.to_string(),
        total_bytes: 1024,
        available_bytes: 512,
        used_bytes: 512,
        usage_percent: 50.0,
    }
}

fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || ALL_17_BIDI_CHARS.contains(&c))
}

#[test]
fn max_error_display_chars_constant_is_bounded() {
    const {
        assert!(MAX_ERROR_DISPLAY_CHARS >= 64);
        assert!(MAX_ERROR_DISPLAY_CHARS <= 512);
    }
}

#[test]
fn storage_cache_and_smart_fstab_copy_pass_single_language_audit() {
    let zero_zh = format_cache_stat(0, 0, UiLocale::ZhCn);
    let zero_en = format_cache_stat(0, 0, UiLocale::EnUs);
    assert!(zero_zh.contains('0') && zero_zh.contains("个文件"));
    assert!(zero_en.contains('0') && zero_en.contains("files"));

    for loc in UiLocale::ALL {
        let sum = format_smart_fstab_summary(4, 12, loc);
        assert_eq!(validate_single_language_copy(loc, &sum), Ok(()));

        for kind in ALL_MEDIA_KINDS {
            assert_eq!(
                validate_single_language_copy(loc, drive_media_badge(kind, loc)),
                Ok(())
            );
        }

        for st in ALL_SMART_STATUSES {
            let (_, lbl, tip) = smart_status_badge_spec(st, loc);
            assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
            assert_eq!(validate_single_language_copy(loc, tip), Ok(()));
        }

        for s in [
            tr(
                loc,
                "物理硬盘健康、SMART 与 fstab 挂载表",
                "Physical Drive Health, SMART & Read-Only fstab",
            ),
            tr(
                loc,
                "默认仅列出磁盘和挂载记录。选择一块磁盘并确认后，才会读取温度和健康状态。",
                "Lists drives and mounts. Select a drive and confirm to read its temperature and health.",
            ),
            tr(
                loc,
                "物理存储设备与 SMART 健康状态",
                "Physical Block Devices & SMART Health",
            ),
            tr(loc, "/etc/fstab 静态挂载表（只读）", "Read-Only /etc/fstab Mount Table"),
            tr(loc, "只读安全核查", "Read-Only"),
            tr(loc, "实时已挂载", "Mounted"),
            tr(loc, "未挂载", "Not Mounted"),
            tr(
                loc,
                "为防止误配导致系统无法引导，/etc/fstab 仅提供只读核查；只读硬件检测从不自动调用提权。",
                "To prevent boot failures, /etc/fstab is strictly read-only; SMART probes never auto-elevate privileges.",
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
fn format_cache_stat_handles_rounding_promotions_extremes_and_singular_plural() {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * 1024;
    const GIB: u64 = MIB * 1024;
    const TIB: u64 = GIB * 1024;
    const PROMOTE_MIB: u64 = 1023 * KIB + KIB / 2;
    const PROMOTE_GIB: u64 = (20_479 * MIB).div_ceil(20);
    const PROMOTE_TIB: u64 = (204_799 * GIB).div_ceil(200);

    let cases: [CacheStatCase; 15] = [
        (0, 0, "0B"),
        (1, 1, "1B"),
        (1023, 2, "1023B"),
        (KIB, 3, "1KiB"),
        (PROMOTE_MIB - 1, 4, "1023KiB"),
        (PROMOTE_MIB, 5, "1.0MiB"),
        (MIB, 10, "1.0MiB"),
        (PROMOTE_GIB - 1, 11, "1023.9MiB"),
        (PROMOTE_GIB, 12, "1.00GiB"),
        (GIB, 25, "1.00GiB"),
        (PROMOTE_TIB - 1, 26, "1023.99GiB"),
        (PROMOTE_TIB, 27, "1.00TiB"),
        (TIB, 100, "1.00TiB"),
        (u64::MAX - 1, 1000, "16777216.00TiB"),
        (u64::MAX, usize::MAX, "16777216.00TiB"),
    ];

    for (bytes, files, expected_unit) in cases {
        for loc in UiLocale::ALL {
            let text = format_cache_stat(bytes, files, loc);
            assert!(text.contains(expected_unit), "missing {expected_unit} in {text:?}");
            assert!(text.contains(&files.to_string()), "missing count {files} in {text:?}");
            assert!(!text.contains("1024KiB") && !text.contains("1024.0MiB") && !text.contains("1024.00GiB"));
            assert!(!text.contains("NaN") && !text.contains("inf"));
            assert!(!has_control_or_bidi(&text));
            assert_eq!(validate_single_language_copy(loc, &text), Ok(()));
            match loc {
                UiLocale::ZhCn => {
                    assert!(text.starts_with("当前占用："));
                    assert!(text.contains("个文件"));
                    assert!(contains_cjk(&text));
                }
                UiLocale::EnUs => {
                    assert!(text.starts_with("Size: "));
                    let expected_suffix = if files == 1 { "(1 file)" } else { "files)" };
                    assert!(text.ends_with(expected_suffix), "unexpected noun in {text:?}");
                    assert!(!contains_cjk(&text));
                }
            }
        }
    }

    assert_eq!(format_cache_stat(0, 0, UiLocale::EnUs), "Size: 0B (0 files)");
    assert_eq!(format_cache_stat(1, 1, UiLocale::EnUs), "Size: 1B (1 file)");
    assert_eq!(format_cache_stat(1023, 2, UiLocale::EnUs), "Size: 1023B (2 files)");
    assert_eq!(format_cache_stat(0, 1, UiLocale::ZhCn), "当前占用：0B（共 1 个文件）");
}

#[test]
fn format_smart_fstab_summary_covers_edge_counts_and_locales() {
    let counts = [(0, 0), (1, 0), (0, 1), (1, 1), (4, 12), (usize::MAX, usize::MAX)];
    for (drives, entries) in counts {
        let zh = format_smart_fstab_summary(drives, entries, UiLocale::ZhCn);
        assert_eq!(zh, format!("{drives} 块硬盘 · {entries} 项挂载"));
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &zh), Ok(()));
        assert!(contains_cjk(&zh));
        assert!(!has_control_or_bidi(&zh));

        let en = format_smart_fstab_summary(drives, entries, UiLocale::EnUs);
        let expected_noun = if drives == 1 { "Drive" } else { "Drives" };
        assert_eq!(en, format!("{drives} {expected_noun} · {entries} fstab"));
        assert_eq!(validate_single_language_copy(UiLocale::EnUs, &en), Ok(()));
        assert!(!contains_cjk(&en));
        assert!(!has_control_or_bidi(&en));
    }
    assert_eq!(format_smart_fstab_summary(1, 3, UiLocale::EnUs), "1 Drive · 3 fstab");
    assert_eq!(format_smart_fstab_summary(0, 3, UiLocale::EnUs), "0 Drives · 3 fstab");
    assert_eq!(format_smart_fstab_summary(2, 3, UiLocale::EnUs), "2 Drives · 3 fstab");
}

#[test]
fn drive_media_badge_returns_exact_distinct_labels_per_locale() {
    assert_eq!(drive_media_badge(DriveMediaKind::NvmeSsd, UiLocale::ZhCn), "NVMe SSD");
    assert_eq!(
        drive_media_badge(DriveMediaKind::SataOrVirtualSsd, UiLocale::ZhCn),
        "非旋转介质"
    );
    assert_eq!(drive_media_badge(DriveMediaKind::Hdd, UiLocale::ZhCn), "机械硬盘 HDD");
    assert_eq!(drive_media_badge(DriveMediaKind::Unknown, UiLocale::ZhCn), "未知介质");

    assert_eq!(drive_media_badge(DriveMediaKind::NvmeSsd, UiLocale::EnUs), "NVMe SSD");
    assert_eq!(
        drive_media_badge(DriveMediaKind::SataOrVirtualSsd, UiLocale::EnUs),
        "Non-rotating"
    );
    assert_eq!(drive_media_badge(DriveMediaKind::Hdd, UiLocale::EnUs), "HDD");
    assert_eq!(drive_media_badge(DriveMediaKind::Unknown, UiLocale::EnUs), "Unknown");

    for loc in UiLocale::ALL {
        let unique: HashSet<&str> = ALL_MEDIA_KINDS
            .iter()
            .map(|&k| drive_media_badge(k, loc))
            .collect();
        assert_eq!(unique.len(), ALL_MEDIA_KINDS.len());
        assert!(unique.iter().all(|s| {
            !s.is_empty() && s.trim() == *s && !has_control_or_bidi(s)
        }));
        if matches!(loc, UiLocale::EnUs) {
            assert!(unique.iter().all(|s| !contains_cjk(s)));
        }
    }
    assert!(contains_cjk(drive_media_badge(DriveMediaKind::Hdd, UiLocale::ZhCn)));
    assert!(contains_cjk(drive_media_badge(DriveMediaKind::Unknown, UiLocale::ZhCn)));
}

#[test]
fn smart_status_badge_spec_maps_severity_and_distinct_pure_copy() {
    let expectations: [SmartBadgeExpect; 8] = [
        (SmartHealthStatus::NotChecked, |k| matches!(k, BadgeKind::Neutral)),
        (SmartHealthStatus::Incomplete, |k| matches!(k, BadgeKind::Warn)),
        (SmartHealthStatus::Healthy, |k| matches!(k, BadgeKind::Ok)),
        (SmartHealthStatus::Warning, |k| matches!(k, BadgeKind::Warn)),
        (SmartHealthStatus::Failed, |k| matches!(k, BadgeKind::Err)),
        (SmartHealthStatus::PermissionRequired, |k| {
            matches!(k, BadgeKind::Neutral)
        }),
        (SmartHealthStatus::ToolUnavailable, |k| {
            matches!(k, BadgeKind::Neutral)
        }),
        (SmartHealthStatus::Unsupported, |k| {
            matches!(k, BadgeKind::Neutral)
        }),
    ];

    for loc in UiLocale::ALL {
        let mut labels = HashSet::new();
        let mut tips = HashSet::new();
        for (status, check_kind) in expectations {
            let (kind, label, tip) = smart_status_badge_spec(status, loc);
            assert!(check_kind(kind), "unexpected BadgeKind for {status:?}");
            assert!(!label.is_empty() && !tip.is_empty());
            assert_eq!(label.trim(), label);
            assert_eq!(tip.trim(), tip);
            assert!(!label.contains("  ") && !tip.contains("  "));
            assert!(!has_control_or_bidi(label) && !has_control_or_bidi(tip));
            assert_eq!(validate_single_language_copy(loc, label), Ok(()));
            assert_eq!(validate_single_language_copy(loc, tip), Ok(()));
            match loc {
                UiLocale::ZhCn => assert!(contains_cjk(label) && contains_cjk(tip)),
                UiLocale::EnUs => assert!(!contains_cjk(label) && !contains_cjk(tip)),
            }
            labels.insert(label);
            tips.insert(tip);
        }
        assert_eq!(labels.len(), expectations.len());
        assert_eq!(tips.len(), expectations.len());
    }
}

#[test]
fn count_unique_filesystems_deduplicates_devices_whitespace_and_edge_cases() {
    assert_eq!(count_unique_filesystems(&[]), 0);

    let trimmed_dupes = [
        disk_fixture("/", "/dev/nvme0n1p2", "btrfs"),
        disk_fixture("/home", "  /dev/nvme0n1p2  ", "btrfs"),
        disk_fixture("/var", "\t/dev/nvme0n1p2\n", "btrfs"),
        disk_fixture("/srv", "\x0B/dev/nvme0n1p2\x0C", "btrfs"),
        disk_fixture("/opt", "\u{0085}/dev/nvme0n1p2\u{3000}", "btrfs"),
    ];
    assert_eq!(count_unique_filesystems(&trimmed_dupes), 1);

    let blank_dev_mounts = [
        disk_fixture("/mnt/ram", "", "tmpfs"),
        disk_fixture("/mnt/ram", "   ", "tmpfs"),
        disk_fixture("/mnt/other", "", "tmpfs"),
    ];
    assert_eq!(count_unique_filesystems(&blank_dev_mounts), 2);

    // All 18 non-control Unicode whitespace chars trim to empty and fall back to mountpoint.
    let unicode_blank_devs: Vec<DiskTelemetry> = ALL_18_UNICODE_WS
        .iter()
        .enumerate()
        .map(|(i, ch)| disk_fixture(&format!("/mnt/u{i}"), &ch.to_string(), "tmpfs"))
        .collect();
    assert_eq!(count_unique_filesystems(&unicode_blank_devs), ALL_18_UNICODE_WS.len());

    // Empty device + empty mountpoint entries collapse to one key.
    assert_eq!(
        count_unique_filesystems(&[disk_fixture("", "", "tmpfs"), disk_fixture("", "  ", "tmpfs")]),
        1
    );

    // Same device with different `fs_type` still counts once; 64 subvolumes collapse to 1.
    let many_subvols: Vec<DiskTelemetry> = (0..64)
        .map(|i| disk_fixture(&format!("/.snapshots/{i}"), "/dev/nvme0n1p2", "btrfs"))
        .collect();
    assert_eq!(count_unique_filesystems(&many_subvols), 1);
    assert_eq!(
        count_unique_filesystems(&[
            disk_fixture("/a", "/dev/sda1", "ext4"),
            disk_fixture("/b", "/dev/sda1", "btrfs"),
        ]),
        1
    );

    // Extreme / non-finite numeric fields must not affect deduplication.
    let mut extreme_a = disk_fixture("/", "/dev/sda2", "ext4");
    extreme_a.total_bytes = u64::MAX;
    extreme_a.available_bytes = 0;
    extreme_a.used_bytes = u64::MAX;
    extreme_a.usage_percent = f32::NAN;
    let mut extreme_b = disk_fixture("/bind", "/dev/sda2", "ext4");
    extreme_b.total_bytes = 0;
    extreme_b.usage_percent = f32::INFINITY;
    assert_eq!(count_unique_filesystems(&[extreme_a, extreme_b]), 1);

    let mixed = [
        disk_fixture("/", "/dev/nvme0n1p2", "btrfs"),
        disk_fixture("/.snapshots", "/dev/nvme0n1p2", "btrfs"),
        disk_fixture("/boot", "/dev/nvme0n1p1", "vfat"),
        disk_fixture("/tmp", "tmpfs", "tmpfs"),
        disk_fixture("/run/custom", "  ", "tmpfs"),
        disk_fixture("/mnt/my disk's \"vol\"", "overlay", "overlay"),
    ];
    assert_eq!(count_unique_filesystems(&mixed), 5);

    // `mounts_card::grouping::group_mounts_by_device` treats Bidi/invisible-format and control-only
    // device names as blank (falling back to distinct `mount_point`s).
    assert_eq!(
        count_unique_filesystems(&[
            disk_fixture("/mnt/a", "\u{200B}", "tmpfs"),
            disk_fixture("/mnt/b", "\u{200B}", "tmpfs"),
        ]),
        2
    );
    assert_eq!(
        count_unique_filesystems(&[
            disk_fixture("/mnt/a", "/dev/sda1", "ext4"),
            disk_fixture("/mnt/b", "/dev/sda1\u{200B}", "ext4"),
        ]),
        2
    );
    // Whitespace controls and non-whitespace controls both fall back to mountpoint.
    let ws_ctrl_devs = [
        disk_fixture("/mnt/c0", "\t", "tmpfs"),
        disk_fixture("/mnt/c1", "\n", "tmpfs"),
        disk_fixture("/mnt/c2", "\x0B", "tmpfs"),
        disk_fixture("/mnt/c3", "\x0C", "tmpfs"),
        disk_fixture("/mnt/c4", "\r", "tmpfs"),
        disk_fixture("/mnt/c5", "\u{0085}", "tmpfs"),
    ];
    assert_eq!(count_unique_filesystems(&ws_ctrl_devs), 6);
    assert_eq!(
        count_unique_filesystems(&[
            disk_fixture("/mnt/x", "\x07", "tmpfs"),
            disk_fixture("/mnt/y", "\x07", "tmpfs"),
        ]),
        2
    );
}

#[test]
fn reexported_sanitize_display_text_handles_bidi_controls_unicode_ws_exhaustively() {
    let mut bidi_only = String::new();
    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(sanitize_display_text(&format!("a{ch}b"), 16), "ab", "bidi {ch:?}");
        assert_eq!(sanitize_display_text(&ch.to_string(), 16), "", "bidi alone {ch:?}");
        bidi_only.push(ch);
    }
    assert_eq!(sanitize_display_text(&bidi_only, MAX_ERROR_DISPLAY_CHARS), "");

    for safe in ['\u{061B}', '\u{061D}', '\u{2010}', '\u{2061}', '\u{2065}', '\u{206A}', '\u{FEFE}', '\u{FFFD}'] {
        let expected = format!("a{safe}b");
        assert_eq!(sanitize_display_text(&expected, 16), expected, "safe {safe:?}");
    }

    let mut ctrl_count = 0_usize;
    let mut ws_ctrl_count = 0_usize;
    for ch in all_65_controls() {
        ctrl_count += 1;
        let is_ws = matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}');
        if is_ws {
            ws_ctrl_count += 1;
        }
        let expected = if is_ws { "a b" } else { "ab" };
        assert_eq!(sanitize_display_text(&format!("a{ch}b"), 16), expected, "ctrl {ch:?}");
        assert_eq!(sanitize_display_text(&ch.to_string(), 16), "", "ctrl alone {ch:?}");
    }
    assert_eq!(ctrl_count, 65);
    assert_eq!(ws_ctrl_count, 6);

    let mut ws_count = 0_usize;
    for ch in ALL_18_UNICODE_WS {
        ws_count += 1;
        assert!(ch.is_whitespace() && !ch.is_control());
        assert_eq!(sanitize_display_text(&ch.to_string(), 16), "", "ws alone {ch:?}");
        assert_eq!(sanitize_display_text(&format!("a{ch}b"), 16), "a b", "ws wrap {ch:?}");
        assert_eq!(sanitize_display_text(&format!("a{ch}{ch}b"), 16), "a b", "ws dup {ch:?}");
        assert_eq!(sanitize_display_text(&format!("{ch}ok{ch}"), 16), "ok", "ws edge {ch:?}");
    }
    assert_eq!(ws_count, 18);
}

#[test]
fn reexported_sanitize_display_text_enforces_truncation_ellipsis_and_idempotence() {
    assert_eq!(
        sanitize_display_text("disk\x0Bwarn\x0Cfull\u{0085}now", 64),
        "disk warn full now"
    );

    let exact = "e".repeat(MAX_ERROR_DISPLAY_CHARS);
    assert_eq!(sanitize_display_text(&exact, MAX_ERROR_DISPLAY_CHARS), exact);

    let over = format!("{exact}tail");
    let truncated = sanitize_display_text(&over, MAX_ERROR_DISPLAY_CHARS);
    assert_eq!(truncated.chars().count(), MAX_ERROR_DISPLAY_CHARS);
    assert!(truncated.ends_with('…'));
    assert!(!has_control_or_bidi(&truncated));

    // Trailing noise after an exact-length fit must not spuriously emit an ellipsis.
    assert_eq!(sanitize_display_text("alpha \x07", 5), "alpha");
    assert_eq!(sanitize_display_text("alpha\u{200B}", 5), "alpha");
    assert_eq!(sanitize_display_text("a\u{200B}", 1), "a");
    assert_eq!(sanitize_display_text("a\u{200B}b", 1), "…");

    // Trailing space before the cut point is stripped before appending `'…'`.
    assert_eq!(sanitize_display_text("a b", 2), "a…");
    assert_eq!(sanitize_display_text("alpha beta", 6), "alpha…");
    assert_eq!(sanitize_display_text("alpha beta", 7), "alpha…");
    assert_eq!(sanitize_display_text("anything", 0), "");
    assert_eq!(sanitize_display_text("ab", 1), "…");
    assert_eq!(sanitize_display_text("🦀", 1), "🦀");
    assert_eq!(sanitize_display_text("🦀a", 1), "…");
    assert_eq!(sanitize_display_text("存储故障测试", 4), "存储故…");
    assert_eq!(sanitize_display_text("x", usize::MAX - 1), "x");
    assert_eq!(sanitize_display_text("x", usize::MAX), "x");

    let mut hostile = String::from("  \u{202E}err\r\n存储\u{2066}🦀\t\u{3000}");
    hostile.extend(ALL_17_BIDI_CHARS);
    hostile.extend(ALL_18_UNICODE_WS);
    hostile.extend(all_65_controls());
    hostile.push_str("tail  ");
    for limit in [0, 1, 2, 4, 8, 16, 64, MAX_ERROR_DISPLAY_CHARS] {
        let once = sanitize_display_text(&hostile, limit);
        assert!(once.chars().count() <= limit);
        assert!(!once.starts_with(' ') && !once.ends_with(' '));
        assert!(!once.contains("  "));
        assert!(!has_control_or_bidi(&once));
        assert_eq!(sanitize_display_text(&once, limit), once);
    }
}

#[test]
fn smart_report_summary_badge_kind_follows_worst_drive_health() {
    let mk_dev = |smart_status| BlockDeviceHealthInfo {
        name: "nvme0n1".into(),
        dev_path: "/dev/nvme0n1".into(),
        model: "Model".into(),
        serial: None,
        firmware_rev: None,
        transport: "nvme".into(),
        media_kind: DriveMediaKind::NvmeSsd,
        rotational: false,
        size_bytes: 1024,
        temp_c: None,
        temp_crit_c: None,
        nvme_wear_percent_used: None,
        nvme_available_spare_percent: None,
        power_on_hours: None,
        media_errors: None,
        pcie_link_speed: None,
        nvme_state: None,
        smart_status,
        smart_detail: None,
    };

    assert_eq!(smart_report_summary_badge_kind(&[]), BadgeKind::Neutral);
    assert_eq!(
        smart_report_summary_badge_kind(&[
            mk_dev(SmartHealthStatus::PermissionRequired),
            mk_dev(SmartHealthStatus::ToolUnavailable),
            mk_dev(SmartHealthStatus::Unsupported),
        ]),
        BadgeKind::Neutral
    );
    assert_eq!(
        smart_report_summary_badge_kind(&[
            mk_dev(SmartHealthStatus::Healthy),
            mk_dev(SmartHealthStatus::PermissionRequired),
        ]),
        BadgeKind::Neutral
    );
    assert_eq!(
        smart_report_summary_badge_kind(&[
            mk_dev(SmartHealthStatus::Healthy),
            mk_dev(SmartHealthStatus::NotChecked),
        ]),
        BadgeKind::Neutral
    );
    assert_eq!(
        smart_report_summary_badge_kind(&[mk_dev(SmartHealthStatus::Healthy)]),
        BadgeKind::Ok
    );
    assert_eq!(
        smart_report_summary_badge_kind(&[
            mk_dev(SmartHealthStatus::Healthy),
            mk_dev(SmartHealthStatus::Warning),
        ]),
        BadgeKind::Warn
    );
    assert_eq!(
        smart_report_summary_badge_kind(&[
            mk_dev(SmartHealthStatus::Healthy),
            mk_dev(SmartHealthStatus::Warning),
            mk_dev(SmartHealthStatus::Failed),
        ]),
        BadgeKind::Err
    );
}
