//! Unit tests for `boot_kernels/` single-language copy and snapshot description sanitization.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::BootloaderKind;

use super::{
    bootloader_label, default_snapshot_description, localize_snapper_type, sanitize_error_text,
    sanitize_snapshot_description,
};

#[test]
fn boot_kernels_copy_and_helpers_pass_single_language_audit() {
    for loc in UiLocale::ALL {
        for kind in [
            BootloaderKind::Grub,
            BootloaderKind::SystemdBoot,
            BootloaderKind::Unknown,
        ] {
            let lbl = bootloader_label(kind, loc);
            assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
        }
        for st in ["pre", "post", "single", "other"] {
            let s = localize_snapper_type(st, loc);
            assert_eq!(validate_single_language_copy(loc, s), Ok(()));
        }
        let def_desc = default_snapshot_description(loc);
        assert_eq!(
            validate_single_language_copy(loc, def_desc),
            Ok(()),
            "default snapshot desc violation for {loc:?}: {def_desc:?}"
        );
        for s in [
            tr(loc, "Btrfs 系统快照与一键创建", "Btrfs Snapper Snapshots"),
            tr(
                loc,
                "检索最近的系统与主目录 Btrfs 快照记录，并在变更前一键创建带描述的新快照恢复点。",
                "Browse recent Snapper Btrfs restore points across root and home subvolumes and create snapshots with one click.",
            ),
            tr(loc, "立即创建系统快照", "Create Snapshot Now"),
            tr(
                loc,
                "输入本次快照说明（留空则使用默认说明）",
                "Snapshot description (optional)",
            ),
            tr(
                loc,
                "未检测到可用的 Snapper 配置，已安全禁用快照创建。",
                "Snapper is not configured on this system; snapshot creation is disabled.",
            ),
            tr(
                loc,
                "当前未检测到可读的系统快照（非 Btrfs 分区或权限受限时将自动跳过）。",
                "No readable Snapper snapshots detected (skipped cleanly on ext4/non-Btrfs systems or restricted permissions).",
            ),
            tr(loc, "内核与开机引导项", "Bootloader & Installed Kernels"),
            tr(
                loc,
                "自动探测系统引导器（GRUB 或 systemd-boot）与全部已安装内核，支持安全切换默认开机启动内核。",
                "Detect active bootloader (GRUB or systemd-boot) and installed Arch kernels, and safely set the default boot kernel.",
            ),
            tr(loc, "引导加载器", "Bootloader"),
            tr(loc, "当前运行内核", "Running Kernel"),
            tr(loc, "默认启动内核", "Default Boot Kernel"),
            tr(loc, "当前运行", "Running"),
            tr(loc, "默认引导", "Default"),
            tr(loc, "设为默认启动内核", "Set as Default"),
            tr(loc, "更改默认启动内核？", "Change Default Boot Kernel?"),
            tr(loc, "鉴权并应用", "Authorize & Apply"),
            tr(
                loc,
                "未检测到受支持的 GRUB 或 systemd-boot 引导器，已禁用自动修改。",
                "Unsupported or undetected bootloader; default kernel switching is disabled.",
            ),
            tr(
                loc,
                "切换默认启动内核将更新引导器配置并请求 Polkit 管理员鉴权，下次重启生效。",
                "Changing the default boot kernel updates bootloader config via Polkit and takes effect on next reboot.",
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
fn sanitize_snapshot_description_strips_controls_and_falls_back() {
    assert_eq!(
        sanitize_snapshot_description("   ", UiLocale::ZhCn),
        default_snapshot_description(UiLocale::ZhCn)
    );
    assert_eq!(
        sanitize_snapshot_description("\0\r\n\x1b", UiLocale::EnUs),
        default_snapshot_description(UiLocale::EnUs)
    );
    assert_eq!(
        sanitize_snapshot_description("  pre\nupgrade\tcheck\0 ", UiLocale::EnUs),
        "preupgradecheck"
    );
    let all_17_bidi = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    assert_eq!(
        sanitize_snapshot_description(all_17_bidi, UiLocale::EnUs),
        default_snapshot_description(UiLocale::EnUs)
    );
    assert_eq!(
        sanitize_error_text(&format!("  \u{202E}boom\r\n{all_17_bidi}\x07fail  ")),
        "boom fail"
    );
}
