//! Unit tests for `mounts_card` backing-device grouping, badge/subtitle formatting,
//! removable drive display names, and single-language UI copy hygiene.

use std::path::PathBuf;

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::DiskTelemetry;

use super::grouping::{
    count_unique_filesystems, format_hero_badge, format_mount_subtitle, format_nvme_temp_pill,
    format_removable_display_name, format_sensor_tooltip, group_mounts_by_device,
    sanitize_display_text, sanitize_usage_percent,
};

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
