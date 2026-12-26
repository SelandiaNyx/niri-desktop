//! Unit tests for `silicon_scx` single-language copy auditing and PCIe Gen / ReBAR formatters.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{GpuHardwareDepthInfo, ScxSchedulerChoice, SystemOpsError};

use super::formatters::{
    MAX_TOAST_ERR_CHARS, format_pcie_link_summary, format_polkit_outcome_err, format_rebar_badge,
    format_scx_ops_short, localized_epp_label, localized_governor_label, pcie_speed_to_gen,
    scx_pill_label,
};
use crate::domains::BadgeKind;

#[test]
fn scx_and_silicon_copy_passes_strict_single_language_audit() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for choice in ScxSchedulerChoice::ALL {
            let pill = scx_pill_label(choice, loc);
            assert_eq!(validate_single_language_copy(loc, pill), Ok(()));
            let desc = choice.desc(loc.is_zh());
            assert_eq!(validate_single_language_copy(loc, desc), Ok(()));
        }
        for gov in [
            "performance",
            "powersave",
            "schedutil",
            "ondemand",
            "conservative",
            "userspace",
        ] {
            let lbl = localized_governor_label(gov, loc).unwrap();
            assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
        }
        for epp in [
            "default",
            "performance",
            "balance_performance",
            "balance_power",
            "power",
        ] {
            let lbl = localized_epp_label(epp, loc).unwrap();
            assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
        }

        let static_strings = [
            tr(
                loc,
                "sched_ext 内核调度与处理器硅基调控",
                "sched_ext Kernel Scheduler & CPU Silicon Control",
            ),
            tr(
                loc,
                "实时切换 Linux sched_ext 调度器，并统一调节处理器调速器、EPP 能效偏好与睿频开关。",
                "Switch live Linux sched_ext BPF schedulers and tune CPU scaling governor, EPP, and Turbo Boost via Polkit.",
            ),
            tr(
                loc,
                "sched_ext 内核调度器切换",
                "Live sched_ext (scx) Kernel Scheduler",
            ),
            tr(loc, "scx.service 已自启", "scx.service Enabled"),
            tr(loc, "scx.service 未自启", "scx.service Inactive"),
            tr(
                loc,
                "处理器调速器、EPP 与睿频加速",
                "CPU Silicon Governor, EPP & Turbo Boost",
            ),
            tr(loc, "处理器与调频驱动：", "Processor & Driver:"),
            tr(loc, "调频策略：", "Governor:"),
            tr(loc, "EPP 能效：", "EPP Policy:"),
            tr(loc, "睿频加速：", "Turbo Boost:"),
            tr(
                loc,
                "显卡总线、ReBAR 与硬件加速深度",
                "GPU Silicon, PCIe Link & Acceleration Depth",
            ),
            tr(loc, "PCIe 链路：", "PCIe Link:"),
            tr(loc, "Vulkan 驱动：", "Vulkan:"),
            tr(loc, "VA-API：", "VA-API:"),
        ];
        for s in static_strings {
            assert_eq!(
                validate_single_language_copy(loc, s),
                Ok(()),
                "copy failed ({loc:?}): {s:?}"
            );
        }
    }
}

#[test]
fn gpu_pcie_gen_and_rebar_helpers_handle_dgpu_igpu_and_missing_fields() {
    assert_eq!(pcie_speed_to_gen("16.0 GT/s PCIe"), "Gen4");
    assert_eq!(pcie_speed_to_gen("32.0 GT/s PCIe"), "Gen5");
    assert_eq!(pcie_speed_to_gen("8.0 GT/s PCIe"), "Gen3");

    let dgpu = GpuHardwareDepthInfo {
        pci_bdf: "0000:03:00.0".into(),
        model_name: "Intel Arc B580".into(),
        driver: "xe".into(),
        pcie_current_speed: Some("16.0 GT/s PCIe".into()),
        pcie_current_width: Some(8),
        pcie_max_speed: Some("16.0 GT/s PCIe".into()),
        pcie_max_width: Some(8),
        vram_total_bytes: Some(12 * 1024 * 1024 * 1024),
        rebar_likely_active: true,
        vulkan_icds: vec!["libvulkan_intel.so (1.4.363)".into()],
        vaapi_drivers: vec!["iHD_drv_video.so".into()],
    };
    let (link, is_raw) = format_pcie_link_summary(&dgpu, UiLocale::ZhCn);
    assert_eq!(link, "Gen4 x8");
    assert!(is_raw);
    assert_eq!(format_rebar_badge(&dgpu, UiLocale::ZhCn).0, BadgeKind::Ok);

    let igpu = GpuHardwareDepthInfo {
        pci_bdf: "0000:00:02.0".into(),
        model_name: "AMD Radeon Graphics".into(),
        driver: "amdgpu".into(),
        pcie_current_speed: None,
        pcie_current_width: None,
        pcie_max_speed: None,
        pcie_max_width: None,
        vram_total_bytes: None,
        rebar_likely_active: false,
        vulkan_icds: Vec::new(),
        vaapi_drivers: Vec::new(),
    };
    let (igpu_link, igpu_raw) = format_pcie_link_summary(&igpu, UiLocale::ZhCn);
    assert_eq!(igpu_link, "核显直连总线");
    assert!(!igpu_raw);
    assert_eq!(
        validate_single_language_copy(UiLocale::ZhCn, &igpu_link),
        Ok(())
    );
    assert_eq!(
        format_rebar_badge(&igpu, UiLocale::ZhCn).0,
        BadgeKind::Neutral
    );
}

#[test]
fn pcie_ops_and_polkit_error_helpers_strip_bidi_and_bound_length() {
    assert_eq!(
        pcie_speed_to_gen("Unknown\u{202E}\u{200B}\n\tSpeed\u{FEFF}"),
        "Unknown Speed"
    );
    assert_eq!(
        format_scx_ops_short("lavd_1.2.3\u{2066}\u{0007}\u{200B}_x86_64"),
        "scx_lavd 1.2.3"
    );

    let dirty_gpu = GpuHardwareDepthInfo {
        pci_bdf: "0000:01:00.0".into(),
        model_name: "Test GPU".into(),
        driver: "amdgpu".into(),
        pcie_current_speed: Some("\u{202E}\u{200B}\u{FEFF}\u{0007}".into()),
        pcie_current_width: Some(8),
        pcie_max_speed: None,
        pcie_max_width: None,
        vram_total_bytes: None,
        rebar_likely_active: false,
        vulkan_icds: Vec::new(),
        vaapi_drivers: Vec::new(),
    };
    assert_eq!(
        format_pcie_link_summary(&dirty_gpu, UiLocale::EnUs),
        ("x8".into(), true)
    );

    let dirty_err =
        SystemOpsError::CommandFailed("pkexec\r\n\u{202E}\u{200B}boom\u{FEFF}\x07".into());
    assert_eq!(
        format_polkit_outcome_err(&dirty_err, "取消", "Cancel", "失败", "Failed", UiLocale::EnUs),
        "Failed: command failed: pkexec boom"
    );
    let empty_err = SystemOpsError::CommandFailed("\u{202E}\u{200B}\u{FEFF}\x07".into());
    assert_eq!(
        format_polkit_outcome_err(&empty_err, "取消", "Cancel", "失败", "Failed", UiLocale::ZhCn),
        "失败：command failed:"
    );
    let long_err = SystemOpsError::CommandFailed("e".repeat(MAX_TOAST_ERR_CHARS + 50));
    let formatted =
        format_polkit_outcome_err(&long_err, "取消", "Cancel", "失败", "Failed", UiLocale::EnUs);
    assert!(formatted.ends_with('…'));
    assert_eq!(
        formatted.strip_prefix("Failed: ").unwrap().chars().count(),
        MAX_TOAST_ERR_CHARS
    );
}
