//! Unit tests for `disks_mounts` cache stat formatting and SMART/fstab single-language copy.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{DriveMediaKind, SmartHealthStatus};

use super::cleaner_card::format_cache_stat;
use super::smart_fstab_card::{
    drive_media_badge, format_smart_fstab_summary, smart_status_badge_spec,
};

    #[test]
    fn storage_cache_and_smart_fstab_copy_pass_single_language_audit() {
        let zero_zh = format_cache_stat(0, 0, UiLocale::ZhCn);
        let zero_en = format_cache_stat(0, 0, UiLocale::EnUs);
        assert!(zero_zh.contains("0") && zero_zh.contains("个文件"));
        assert!(zero_en.contains("0") && zero_en.contains("files"));

        for loc in UiLocale::ALL {
            let sum = format_smart_fstab_summary(4, 12, loc);
            assert_eq!(validate_single_language_copy(loc, &sum), Ok(()));

            for kind in [
                DriveMediaKind::NvmeSsd,
                DriveMediaKind::SataOrVirtualSsd,
                DriveMediaKind::Hdd,
                DriveMediaKind::Unknown,
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, drive_media_badge(kind, loc)),
                    Ok(())
                );
            }

            for st in [
                SmartHealthStatus::Healthy,
                SmartHealthStatus::Warning,
                SmartHealthStatus::Failed,
                SmartHealthStatus::PermissionRequired,
                SmartHealthStatus::ToolUnavailable,
                SmartHealthStatus::Unsupported,
            ] {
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
                tr(loc, "物理存储设备与 SMART 健康状态", "Physical Block Devices & SMART Health"),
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
