//! Unit tests for `disks_mounts` cache stat formatting, SMART/fstab badges and summaries,
//! re-exported backing-device counting, and display sanitization bounds.

use std::collections::HashSet;
use std::path::PathBuf;

use niridesk_design::{contains_cjk, tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{DiskTelemetry, DriveMediaKind, SmartHealthStatus};

use super::cleaner_card::format_cache_stat;
use super::mounts_card::{MAX_ERROR_DISPLAY_CHARS, count_unique_filesystems, sanitize_display_text};
use super::smart_fstab_card::{
    drive_media_badge, format_smart_fstab_summary, smart_status_badge_spec,
};
use crate::domains::BadgeKind;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

type CacheStatCase = (u64, usize, &'static str);
type SmartBadgeExpect = (SmartHealthStatus, fn(BadgeKind) -> bool);

const ALL_MEDIA_KINDS: [DriveMediaKind; 4] = [
    DriveMediaKind::NvmeSsd,
    DriveMediaKind::SataOrVirtualSsd,
    DriveMediaKind::Hdd,
    DriveMediaKind::Unknown,
];

const ALL_SMART_STATUSES: [SmartHealthStatus; 6] = [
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
                "只读核查物理磁盘型号、容量、NVMe 温度损耗与 SMART 健康状态，并对照检查 /etc/fstab 静态挂载配置。",
                "Inspect physical drive models, capacities, NVMe thermals, and unprivileged SMART health alongside read-only /etc/fstab mount entries.",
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
fn format_cache_stat_handles_unit_boundaries_extremes_and_singular_plural() {
    let cases: [CacheStatCase; 8] = [
        (0, 0, "0B"),
        (1, 1, "1B"),
        (1023, 2, "1023B"),
        (1024, 3, "1KiB"),
        (1024 * 1024, 10, "1.0MiB"),
        (1024 * 1024 * 1024, 25, "1.00GiB"),
        (1024_u64.pow(4), 100, "1.00TiB"),
        (u64::MAX, usize::MAX, "TiB"),
    ];

    for (bytes, files, expected_unit) in cases {
        for loc in UiLocale::ALL {
            let text = format_cache_stat(bytes, files, loc);
            assert!(text.contains(expected_unit), "missing {expected_unit} in {text:?}");
            assert!(text.contains(&files.to_string()), "missing count {files} in {text:?}");
            assert!(!has_control_or_bidi(&text));
            assert_eq!(validate_single_language_copy(loc, &text), Ok(()));
            match loc {
                UiLocale::ZhCn => {
                    assert!(text.starts_with("当前占用："));
                    assert!(text.contains("个文件"));
                }
                UiLocale::EnUs => {
                    assert!(text.starts_with("Size: "));
                    let expected_suffix = if files == 1 { "(1 file)" } else { "files)" };
                    assert!(text.ends_with(expected_suffix), "unexpected noun in {text:?}");
                }
            }
        }
    }

    assert_eq!(format_cache_stat(0, 0, UiLocale::EnUs), "Size: 0B (0 files)");
    assert_eq!(format_cache_stat(1, 1, UiLocale::EnUs), "Size: 1B (1 file)");
    assert_eq!(format_cache_stat(1023, 2, UiLocale::EnUs), "Size: 1023B (2 files)");
}

#[test]
fn format_smart_fstab_summary_covers_edge_counts_and_locales() {
    let counts = [(0, 0), (1, 0), (0, 1), (1, 1), (4, 12), (usize::MAX, usize::MAX)];
    for (drives, entries) in counts {
        let zh = format_smart_fstab_summary(drives, entries, UiLocale::ZhCn);
        assert_eq!(zh, format!("{drives} 块硬盘 · {entries} 项挂载"));
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &zh), Ok(()));
        assert!(contains_cjk(&zh));

        let en = format_smart_fstab_summary(drives, entries, UiLocale::EnUs);
        assert_eq!(en, format!("{drives} Drives · {entries} fstab"));
        assert_eq!(validate_single_language_copy(UiLocale::EnUs, &en), Ok(()));
        assert!(!contains_cjk(&en));
    }
}

#[test]
fn drive_media_badge_returns_exact_distinct_labels_per_locale() {
    assert_eq!(drive_media_badge(DriveMediaKind::NvmeSsd, UiLocale::ZhCn), "NVMe SSD");
    assert_eq!(
        drive_media_badge(DriveMediaKind::SataOrVirtualSsd, UiLocale::ZhCn),
        "SATA SSD"
    );
    assert_eq!(drive_media_badge(DriveMediaKind::Hdd, UiLocale::ZhCn), "机械硬盘 HDD");
    assert_eq!(drive_media_badge(DriveMediaKind::Unknown, UiLocale::ZhCn), "未知介质");

    assert_eq!(drive_media_badge(DriveMediaKind::NvmeSsd, UiLocale::EnUs), "NVMe SSD");
    assert_eq!(
        drive_media_badge(DriveMediaKind::SataOrVirtualSsd, UiLocale::EnUs),
        "SATA SSD"
    );
    assert_eq!(drive_media_badge(DriveMediaKind::Hdd, UiLocale::EnUs), "HDD");
    assert_eq!(drive_media_badge(DriveMediaKind::Unknown, UiLocale::EnUs), "Unknown");

    for loc in UiLocale::ALL {
        let unique: HashSet<&str> = ALL_MEDIA_KINDS
            .iter()
            .map(|&k| drive_media_badge(k, loc))
            .collect();
        assert_eq!(unique.len(), ALL_MEDIA_KINDS.len());
        assert!(unique.iter().all(|s| !s.is_empty() && !has_control_or_bidi(s)));
    }
}

#[test]
fn smart_status_badge_spec_maps_severity_and_distinct_copy() {
    let expectations: [SmartBadgeExpect; 6] = [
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
            assert!(!has_control_or_bidi(label) && !has_control_or_bidi(tip));
            assert_eq!(validate_single_language_copy(loc, label), Ok(()));
            assert_eq!(validate_single_language_copy(loc, tip), Ok(()));
            labels.insert(label);
            tips.insert(tip);
        }
        assert_eq!(labels.len(), expectations.len());
        assert_eq!(tips.len(), expectations.len());
    }
}

#[test]
fn count_unique_filesystems_deduplicates_trimmed_devices_and_blank_mountpoints() {
    assert_eq!(count_unique_filesystems(&[]), 0);

    let trimmed_dupes = [
        disk_fixture("/", "/dev/nvme0n1p2", "btrfs"),
        disk_fixture("/home", "  /dev/nvme0n1p2  ", "btrfs"),
        disk_fixture("/var", "\t/dev/nvme0n1p2\n", "btrfs"),
    ];
    assert_eq!(count_unique_filesystems(&trimmed_dupes), 1);

    let blank_dev_mounts = [
        disk_fixture("/mnt/ram", "", "tmpfs"),
        disk_fixture("/mnt/ram", "   ", "tmpfs"),
        disk_fixture("/mnt/other", "", "tmpfs"),
    ];
    assert_eq!(count_unique_filesystems(&blank_dev_mounts), 2);

    let mixed = [
        disk_fixture("/", "/dev/nvme0n1p2", "btrfs"),
        disk_fixture("/.snapshots", "/dev/nvme0n1p2", "btrfs"),
        disk_fixture("/boot", "/dev/nvme0n1p1", "vfat"),
        disk_fixture("/tmp", "tmpfs", "tmpfs"),
        disk_fixture("/run/custom", "  ", "tmpfs"),
        disk_fixture("/sys/fs/overlay", "overlay", "overlay"),
    ];
    assert_eq!(count_unique_filesystems(&mixed), 5);
}

#[test]
fn reexported_sanitize_display_text_collapses_vt_ff_nel_and_enforces_error_bound() {
    // Re-export delegates to canonical `niridesk_sys::text_sanitize::sanitize_single_line`,
    // which checks `is_whitespace()` before `is_control()` so VT/FF/NEL separate tokens cleanly.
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

    let mut bidi_only = String::new();
    for ch in ALL_17_BIDI_CHARS {
        bidi_only.push(ch);
    }
    assert_eq!(sanitize_display_text(&bidi_only, MAX_ERROR_DISPLAY_CHARS), "");
    assert_eq!(sanitize_display_text("anything", 0), "");
    assert_eq!(sanitize_display_text("ab", 1), "…");
    assert_eq!(sanitize_display_text("存储故障测试", 4), "存储故…");
    assert_eq!(sanitize_display_text("x", usize::MAX), "x");
}
