//! Unit tests for `silicon_scx` single-language copy auditing, canonical Bidi/control/whitespace
//! sanitization, governor/EPP helpers, PCIe Gen / ReBAR formatters, and Polkit error formatting.
//!
//! - **Isolation**: Pure in-memory unit tests; zero GTK display, zero `env::set_var`, zero host paths.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{CpuSiliconStatus, GpuHardwareDepthInfo, ScxSchedulerChoice, SystemOpsError};

use super::formatters::{
    MAX_SYSFS_DISPLAY_CHARS, MAX_TOAST_ERR_CHARS, effective_epp_for_ui, format_pcie_link_summary,
    format_polkit_outcome_err, format_rebar_badge, format_scx_ops_short, localized_epp_label,
    localized_governor_label, localized_governor_label_for, pcie_speed_to_gen,
    sanitize_display_text_bounded, sanitize_sysfs_display_token, scx_full_tooltip, scx_pill_label,
    scx_short_label,
};
use crate::domains::BadgeKind;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-ASCII Unicode `White_Space` code points (plus ASCII `\t\n\x0B\x0C\r` and `' '`).
const UNICODE_WS_18: [char; 18] = [
    '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{205F}',
];

fn sample_gpu() -> GpuHardwareDepthInfo {
    GpuHardwareDepthInfo {
        pci_bdf: "0000:03:00.0".into(),
        model_name: "Test dGPU".into(),
        driver: "xe".into(),
        pcie_current_speed: Some("16.0 GT/s PCIe".into()),
        pcie_current_width: Some(8),
        pcie_max_speed: Some("16.0 GT/s PCIe".into()),
        pcie_max_width: Some(8),
        vram_total_bytes: Some(12 * 1024 * 1024 * 1024),
        rebar_likely_active: true,
        vulkan_icds: vec!["libvulkan_intel.so (1.4.363)".into()],
        vaapi_drivers: vec!["iHD_drv_video.so".into()],
    }
}

fn sample_cpu() -> CpuSiliconStatus {
    CpuSiliconStatus {
        governor: "powersave".into(),
        available_governors: vec!["performance".into(), "powersave".into()],
        epp: Some("default".into()),
        available_epps: vec![
            "default".into(),
            "performance".into(),
            "balance_performance".into(),
            "balance_power".into(),
            "power".into(),
        ],
        epp_locked_by_performance_governor: false,
        turbo_enabled: Some(true),
        ..CpuSiliconStatus::default()
    }
}

fn all_65_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

#[test]
fn scx_and_silicon_copy_passes_strict_single_language_audit() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for choice in ScxSchedulerChoice::ALL {
            let pill = scx_pill_label(choice, loc);
            assert_eq!(validate_single_language_copy(loc, pill), Ok(()));
            let desc = choice.desc(loc.is_zh());
            assert_eq!(validate_single_language_copy(loc, desc), Ok(()));
            let tooltip = scx_full_tooltip(choice, loc);
            assert_eq!(tooltip, format!("{pill} — {desc}"));
            assert_eq!(validate_single_language_copy(loc, &tooltip), Ok(()));
            assert!(!scx_short_label(choice).is_empty());
        }
        for gov in [
            "performance",
            "powersave",
            "schedutil",
            "ondemand",
            "conservative",
            "userspace",
        ] {
            for has_epp in [false, true] {
                let lbl = localized_governor_label_for(gov, has_epp, loc).unwrap();
                assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
            }
            assert_eq!(
                localized_governor_label(gov, loc),
                localized_governor_label_for(gov, false, loc)
            );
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
fn sanitizer_strips_all_17_bidi_65_controls_and_collapses_unicode_ws() {
    for ch in ALL_17_BIDI {
        assert_eq!(
            sanitize_display_text_bounded(&format!("a{ch}b"), 16),
            "ab",
            "bidi {ch:?}"
        );
        assert_eq!(sanitize_sysfs_display_token(&ch.to_string()), "");
    }

    let mut ctrl_count = 0_usize;
    for ch in all_65_controls() {
        ctrl_count += 1;
        let expected = if matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        ) {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(
            sanitize_display_text_bounded(&format!("a{ch}b"), 16),
            expected,
            "control {ch:?}"
        );
    }
    assert_eq!(ctrl_count, 65);

    for ws in UNICODE_WS_18
        .into_iter()
        .chain(['\u{3000}', '\t', '\n', '\u{000B}', '\u{000C}', '\r', ' '])
    {
        assert_eq!(
            sanitize_display_text_bounded(&format!("{ws}left{ws}right{ws}"), 16),
            "left right",
            "ws {ws:?}"
        );
    }

    assert_eq!(sanitize_display_text_bounded("abc", 0), "");
    assert_eq!(sanitize_display_text_bounded("abc", 1), "…");
    assert_eq!(sanitize_display_text_bounded("a", 1), "a");
    assert_eq!(sanitize_display_text_bounded("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_display_text_bounded("a b c", 3), "a…");

    let over = "x".repeat(MAX_SYSFS_DISPLAY_CHARS + 20);
    let bounded = sanitize_sysfs_display_token(&over);
    assert_eq!(bounded.chars().count(), MAX_SYSFS_DISPLAY_CHARS);
    assert!(bounded.ends_with('…'));

    let exact = "y".repeat(MAX_SYSFS_DISPLAY_CHARS);
    assert_eq!(sanitize_sysfs_display_token(&exact), exact);
}

#[test]
fn governor_and_epp_labels_handle_epp_mode_case_and_unknown_tokens() {
    assert_eq!(
        localized_governor_label_for("  POWERSAVE\t\n", true, UiLocale::ZhCn),
        Some("动态调频")
    );
    assert_eq!(
        localized_governor_label_for("powersave", true, UiLocale::EnUs),
        Some("Dynamic (Powersave)")
    );
    assert_eq!(
        localized_governor_label_for("powersave", false, UiLocale::ZhCn),
        Some("节能模式")
    );
    assert_eq!(
        localized_governor_label_for("powersave", false, UiLocale::EnUs),
        Some("Powersave")
    );
    assert_eq!(
        localized_governor_label_for("PERFORMANCE", true, UiLocale::EnUs),
        Some("Performance")
    );
    assert_eq!(
        localized_governor_label_for("unknown_gov", true, UiLocale::ZhCn),
        None
    );
    // Bidi-prefixed tokens do not match known labels and fall back to caller raw sanitization.
    assert_eq!(
        localized_governor_label_for("\u{200B}performance", false, UiLocale::EnUs),
        None
    );

    assert_eq!(
        localized_epp_label("  BALANCE_PERFORMANCE \r\n", UiLocale::EnUs),
        Some("Balance Perf")
    );
    assert_eq!(
        localized_epp_label("Balance_Power", UiLocale::ZhCn),
        Some("均衡偏节能")
    );
    assert_eq!(localized_epp_label("custom_epp", UiLocale::EnUs), None);
    assert_eq!(
        localized_epp_label("\u{FEFF}performance", UiLocale::EnUs),
        None
    );
}

#[test]
fn effective_epp_for_ui_resolves_performance_governor_lock_safely() {
    let mut cpu = sample_cpu();
    assert_eq!(effective_epp_for_ui(&cpu), Some("default"));

    cpu.epp_locked_by_performance_governor = true;
    assert_eq!(effective_epp_for_ui(&cpu), Some("performance"));

    cpu.epp = None;
    assert_eq!(effective_epp_for_ui(&cpu), Some("performance"));

    cpu.epp = Some("performance".into());
    assert_eq!(effective_epp_for_ui(&cpu), Some("performance"));

    // Unexpected non-default/non-performance readback is preserved instead of masked.
    cpu.epp = Some("power".into());
    assert_eq!(effective_epp_for_ui(&cpu), Some("power"));

    // Without "performance" in available_epps, fall back to raw sysfs readback.
    cpu.epp = Some("default".into());
    cpu.available_epps = vec!["default".into(), "power".into()];
    assert_eq!(effective_epp_for_ui(&cpu), Some("default"));

    cpu.epp = None;
    assert_eq!(effective_epp_for_ui(&cpu), None);
}

#[test]
fn format_scx_ops_short_handles_versions_prefixes_and_hostile_input() {
    assert_eq!(
        format_scx_ops_short("lavd_1.2.3\u{2066}\u{0007}\u{200B}_x86_64"),
        "scx_lavd 1.2.3"
    );
    // NOTE: Splitting on '_' makes "scx_rusty_1.0.2_..." yield parts = ["scx", "rusty", "1.0.2", ...],
    // so parts[1] is "rusty" (not a digit) and the starts_with("scx") branch is bypassed for real
    // "scx_<name>_<ver>" strings; it only hits names like "scxfoo_1.0.2".
    assert_eq!(
        format_scx_ops_short("scx_rusty_1.0.2_x86_64_unknown_linux_gnu"),
        "scx_rusty_1.0.2_x86_64_unknown_linux_gnu"
    );
    assert_eq!(format_scx_ops_short("scxfoo_1.0.2_x86_64"), "scxfoo 1.0.2");
    assert_eq!(format_scx_ops_short("bpfland_git_abc"), "bpfland_git_abc");
    assert_eq!(format_scx_ops_short("custom"), "custom");
    assert_eq!(format_scx_ops_short(""), "");
    assert_eq!(format_scx_ops_short("\u{202E}\u{200B}\x07\r\n"), "");
    // NOTE: Leading underscore before a digit produces "scx_ 1.2.3" because parts[0] is empty
    // and format_scx_ops_short unconditionally prefixes "scx_" when !parts[0].starts_with("scx").
    assert_eq!(format_scx_ops_short("_1.2.3"), "scx_ 1.2.3");

    let long_ops = format!("lavd_1.0_{}", "a".repeat(MAX_SYSFS_DISPLAY_CHARS + 10));
    assert_eq!(format_scx_ops_short(&long_ops), "scx_lavd 1.0");
    let long_single = "z".repeat(MAX_SYSFS_DISPLAY_CHARS + 10);
    assert_eq!(
        format_scx_ops_short(&long_single).chars().count(),
        MAX_SYSFS_DISPLAY_CHARS
    );
}

#[test]
fn gpu_pcie_gen_and_rebar_helpers_handle_all_gens_mixed_fields_and_locales() {
    for (raw, expected) in [
        ("2.5 GT/s PCIe", "Gen1"),
        ("  5.0 GT/s PCIe\n", "Gen2"),
        ("8.0 GT/s PCIe", "Gen3"),
        ("16.0 GT/s PCIe", "Gen4"),
        ("32.0 GT/s PCIe", "Gen5"),
        ("64.0 GT/s PCIe", "Gen6"),
    ] {
        assert_eq!(pcie_speed_to_gen(raw), expected, "speed={raw:?}");
    }
    // NOTE: pcie_speed_to_gen calls speed.trim() before starts_with(), so leading Bidi/BOM chars
    // bypass GenX classification and fall through to sanitize_sysfs_display_token.
    assert_eq!(pcie_speed_to_gen("\u{FEFF}16.0 GT/s PCIe"), "16.0 GT/s PCIe");
    assert_eq!(pcie_speed_to_gen("\u{202E}32.0 GT/s PCIe"), "32.0 GT/s PCIe");

    let dgpu = sample_gpu();
    assert_eq!(
        format_pcie_link_summary(&dgpu, UiLocale::ZhCn),
        ("Gen4 x8".into(), true)
    );
    assert_eq!(
        format_pcie_link_summary(&dgpu, UiLocale::EnUs),
        ("Gen4 x8".into(), true)
    );
    assert_eq!(format_rebar_badge(&dgpu, UiLocale::ZhCn).0, BadgeKind::Ok);
    assert_eq!(format_rebar_badge(&dgpu, UiLocale::EnUs).0, BadgeKind::Ok);

    let mut downgraded = sample_gpu();
    downgraded.pcie_current_speed = Some("8.0 GT/s PCIe".into());
    downgraded.pcie_current_width = Some(4);
    assert_eq!(
        format_pcie_link_summary(&downgraded, UiLocale::ZhCn),
        ("Gen3 x4（上限 Gen4 x8）".into(), true)
    );
    assert_eq!(
        format_pcie_link_summary(&downgraded, UiLocale::EnUs),
        ("Gen3 x4 (Max Gen4 x8)".into(), true)
    );

    let mut idle_gpu = sample_gpu();
    idle_gpu.pcie_current_speed = None;
    idle_gpu.pcie_current_width = None;
    idle_gpu.rebar_likely_active = false;
    assert_eq!(
        format_pcie_link_summary(&idle_gpu, UiLocale::ZhCn),
        ("休眠（上限 Gen4 x8）".into(), true)
    );
    assert_eq!(
        format_pcie_link_summary(&idle_gpu, UiLocale::EnUs),
        ("Idle (Max Gen4 x8)".into(), true)
    );
    assert_eq!(
        format_rebar_badge(&idle_gpu, UiLocale::EnUs).0,
        BadgeKind::Warn
    );

    let mut speed_only = sample_gpu();
    speed_only.pcie_current_width = None;
    speed_only.pcie_max_speed = None;
    speed_only.pcie_max_width = None;
    speed_only.rebar_likely_active = false;
    assert_eq!(
        format_pcie_link_summary(&speed_only, UiLocale::EnUs),
        ("Gen4".into(), true)
    );
    assert_eq!(
        format_rebar_badge(&speed_only, UiLocale::ZhCn).0,
        BadgeKind::Neutral
    );

    let mut igpu = sample_gpu();
    igpu.pcie_current_speed = None;
    igpu.pcie_current_width = None;
    igpu.pcie_max_speed = None;
    igpu.pcie_max_width = None;
    igpu.vram_total_bytes = None;
    igpu.rebar_likely_active = false;
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let (link, is_raw) = format_pcie_link_summary(&igpu, loc);
        assert!(!is_raw);
        assert_eq!(validate_single_language_copy(loc, &link), Ok(()));
        let (kind, badge_text) = format_rebar_badge(&igpu, loc);
        assert_eq!(kind, BadgeKind::Neutral);
        assert_eq!(validate_single_language_copy(loc, badge_text), Ok(()));
    }
    let mut rebar_warn = igpu.clone();
    rebar_warn.pcie_current_width = Some(1);
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let (kind, badge_text) = format_rebar_badge(&rebar_warn, loc);
        assert_eq!(kind, BadgeKind::Warn);
        assert_eq!(validate_single_language_copy(loc, badge_text), Ok(()));
    }
    rebar_warn.rebar_likely_active = true;
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let (kind, badge_text) = format_rebar_badge(&rebar_warn, loc);
        assert_eq!(kind, BadgeKind::Ok);
        assert_eq!(validate_single_language_copy(loc, badge_text), Ok(()));
    }
}

#[test]
fn pcie_ops_and_polkit_error_helpers_strip_bidi_and_bound_length() {
    assert_eq!(
        pcie_speed_to_gen("Unknown\u{202E}\u{200B}\n\tSpeed\u{FEFF}"),
        "Unknown Speed"
    );

    let mut dirty_gpu = sample_gpu();
    dirty_gpu.pcie_current_speed = Some("\u{202E}\u{200B}\u{FEFF}\u{0007}".into());
    dirty_gpu.pcie_max_speed = None;
    dirty_gpu.pcie_max_width = None;
    dirty_gpu.rebar_likely_active = false;
    assert_eq!(
        format_pcie_link_summary(&dirty_gpu, UiLocale::EnUs),
        ("x8".into(), true)
    );

    let denied = SystemOpsError::PermissionDenied("secret\u{202E}\x07detail".into());
    assert_eq!(
        format_polkit_outcome_err(&denied, "已取消", "Canceled", "失败", "Failed", UiLocale::ZhCn),
        "已取消"
    );
    assert_eq!(
        format_polkit_outcome_err(&denied, "已取消", "Canceled", "失败", "Failed", UiLocale::EnUs),
        "Canceled"
    );

    let mut hostile = String::from("pkexec");
    hostile.extend(ALL_17_BIDI);
    hostile.extend(['\r', '\n', '\x00', '\x07', '\x1b', '\x7f']);
    hostile.push_str("boom");
    let dirty_err = SystemOpsError::CommandFailed(hostile);
    assert_eq!(
        format_polkit_outcome_err(
            &dirty_err,
            "取消",
            "Cancel",
            "失败",
            "Failed",
            UiLocale::EnUs
        ),
        "Failed: command failed: pkexec boom"
    );
    let empty_err = SystemOpsError::CommandFailed("\u{202E}\u{200B}\u{FEFF}\x07".into());
    assert_eq!(
        format_polkit_outcome_err(
            &empty_err,
            "取消",
            "Cancel",
            "失败",
            "Failed",
            UiLocale::ZhCn
        ),
        "失败：command failed:"
    );
    let long_err = SystemOpsError::CommandFailed("错".repeat(MAX_TOAST_ERR_CHARS + 50));
    let formatted =
        format_polkit_outcome_err(&long_err, "取消", "Cancel", "失败", "Failed", UiLocale::EnUs);
    assert!(formatted.ends_with('…'));
    assert_eq!(
        formatted.strip_prefix("Failed: ").unwrap().chars().count(),
        MAX_TOAST_ERR_CHARS
    );
}
