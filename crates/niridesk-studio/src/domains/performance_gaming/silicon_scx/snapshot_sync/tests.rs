//! Unit tests for `silicon_scx::snapshot_sync` sysfs sanitization, clock badge formatting,
//! scheduler/governor/EPP fallbacks, PCIe/ReBAR summaries, and Polkit error copy.
//!
//! - **What this file owns**: Pure-Rust edge-case verification for Bidi/control stripping,
//!   bounded CJK truncation, zero/partial/extreme CPU clocks, missing/empty hardware fallback
//!   states, and error formatting without requiring GTK, Polkit, or live sysfs nodes.

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{CpuSiliconStatus, GpuHardwareDepthInfo, ScxSchedulerChoice, SystemOpsError};

use super::super::formatters::{
    MAX_SYSFS_DISPLAY_CHARS, MAX_TOAST_ERR_CHARS, effective_epp_for_ui, format_pcie_link_summary,
    format_polkit_outcome_err, format_rebar_badge, format_scx_ops_short, localized_epp_label,
    localized_governor_label, localized_governor_label_for, pcie_speed_to_gen,
    sanitize_display_text_bounded, sanitize_sysfs_display_token, scx_full_tooltip, scx_pill_label,
    scx_short_label,
};
use super::weak_widgets::format_cpu_freq_badge;
use crate::domains::BadgeKind;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-ASCII, non-control Unicode whitespace scalar values (`char::is_whitespace() && !is_control() && != ' '`).
const ALL_18_NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

#[test]
fn sysfs_display_token_sanitizes_all_canonical_bidi_and_control_chars() {
    let dirty = "  lavd\u{202E}\u{0007}\n\t1.2.3\u{2066}   x86_64\u{061C}\u{200B}\u{200C}\u{200D}\u{2060}\u{FEFF}  ";
    assert_eq!(sanitize_sysfs_display_token(dirty), "lavd 1.2.3 x86_64");

    let all_17 = "\r\n\t\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}\u{0000}\u{0007}\u{001B}\u{007F}";
    assert_eq!(sanitize_sysfs_display_token(all_17), "");

    let long: String = "x".repeat(MAX_SYSFS_DISPLAY_CHARS + 24);
    let capped = sanitize_sysfs_display_token(&long);
    assert_eq!(capped.chars().count(), MAX_SYSFS_DISPLAY_CHARS);
    assert!(capped.ends_with('…'));

    assert_eq!(sanitize_display_text_bounded("a bc", 3), "a…");
    assert_eq!(sanitize_display_text_bounded("hello\u{200B}", 5), "hello");
}

#[test]
fn sysfs_display_sanitizer_handles_unicode_whitespace_cjk_truncation_and_zero_cap() {
    assert_eq!(sanitize_sysfs_display_token(""), "");
    assert_eq!(sanitize_sysfs_display_token("   \r\n\t\u{00A0}\u{3000}  "), "");
    assert_eq!(
        sanitize_sysfs_display_token("cpu\r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}\u{3000}pstate"),
        "cpu pstate"
    );

    assert_eq!(sanitize_display_text_bounded("lavd", 0), "");
    assert_eq!(sanitize_display_text_bounded("a", 1), "a");
    assert_eq!(sanitize_display_text_bounded("ab", 1), "…");
    assert_eq!(sanitize_display_text_bounded("处理器调频驱动", 4), "处理器…");
    assert_eq!(sanitize_display_text_bounded("🦀é你a", 3), "🦀é…");

    let exact_with_bidi = format!("{}\u{202E}\u{200B}", "x".repeat(MAX_SYSFS_DISPLAY_CHARS));
    let clean_exact = sanitize_sysfs_display_token(&exact_with_bidi);
    assert_eq!(clean_exact.chars().count(), MAX_SYSFS_DISPLAY_CHARS);
    assert!(!clean_exact.ends_with('…'));

    let over_by_one = "x".repeat(MAX_SYSFS_DISPLAY_CHARS + 1);
    let clean_over = sanitize_sysfs_display_token(&over_by_one);
    assert_eq!(clean_over.chars().count(), MAX_SYSFS_DISPLAY_CHARS);
    assert!(clean_over.ends_with('…'));
}

#[test]
fn cpu_freq_badge_formats_valid_and_zero_max_clocks() {
    assert_eq!(
        format_cpu_freq_badge(3600, 800, 5200, UiLocale::EnUs),
        "3600 MHz (800–5200 MHz)"
    );
    assert_eq!(
        format_cpu_freq_badge(0, 0, 0, UiLocale::ZhCn),
        "频率未知"
    );
    assert_eq!(
        format_cpu_freq_badge(0, 0, 0, UiLocale::EnUs),
        "Clock N/A"
    );
}

#[test]
fn cpu_freq_badge_handles_partial_unknown_min_and_extreme_clocks() {
    assert_eq!(
        format_cpu_freq_badge(3600, 800, 5200, UiLocale::ZhCn),
        "3600 MHz (800–5200 MHz)"
    );
    assert_eq!(
        format_cpu_freq_badge(0, 0, 4800, UiLocale::EnUs),
        "0 MHz (0–4800 MHz)"
    );
    assert_eq!(
        format_cpu_freq_badge(3200, 800, 0, UiLocale::ZhCn),
        "频率未知"
    );
    assert_eq!(
        format_cpu_freq_badge(3200, 800, 0, UiLocale::EnUs),
        "Clock N/A"
    );
    assert_eq!(
        format_cpu_freq_badge(1200, 1200, 1200, UiLocale::ZhCn),
        "1200 MHz (1200–1200 MHz)"
    );
    assert_eq!(
        format_cpu_freq_badge(u32::MAX, 0, u32::MAX, UiLocale::EnUs),
        "4294967295 MHz (0–4294967295 MHz)"
    );
}

#[test]
fn scx_ops_short_and_labels_handle_edge_tokens_and_all_choices() {
    assert_eq!(format_scx_ops_short(""), "");
    assert_eq!(format_scx_ops_short("  \u{202E}\u{200B}\x07\t "), "");
    assert_eq!(
        format_scx_ops_short("lavd_1.1.5_x86_64_unknown_linux_gnu"),
        "scx_lavd 1.1.5"
    );
    assert_eq!(format_scx_ops_short("scxlavd_2.0.1_x86_64"), "scx_scxlavd 2.0.1");
    assert_eq!(
        format_scx_ops_short("scx_bpfland_1.0.9_x86_64"),
        "scx_bpfland_1.0.9_x86_64"
    );
    assert_eq!(format_scx_ops_short("custom_ops_name"), "custom_ops_name");
    assert_eq!(format_scx_ops_short("single"), "single");
    assert_eq!(format_scx_ops_short("_1.2.3"), "scx_ 1.2.3");

    let expected_short = ["EEVDF", "scx_lavd", "scx_bpfland", "scx_rusty", "scx_flash"];
    for (choice, short) in ScxSchedulerChoice::ALL.into_iter().zip(expected_short) {
        assert_eq!(scx_short_label(choice), short);
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let tip = scx_full_tooltip(choice, loc);
            assert!(tip.starts_with(scx_pill_label(choice, loc)));
            assert!(tip.contains(" — "));
            assert!(tip.ends_with(choice.desc(loc.is_zh())));
        }
    }
}

#[test]
fn governor_and_epp_helpers_handle_case_whitespace_unknown_and_perf_lock() {
    assert_eq!(
        localized_governor_label_for("  POWERSAVE \t", true, UiLocale::ZhCn),
        Some("动态调频")
    );
    assert_eq!(
        localized_governor_label_for("  POWERSAVE \t", true, UiLocale::EnUs),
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
        localized_governor_label("powersave", UiLocale::ZhCn),
        Some("节能模式")
    );

    for unknown_gov in ["", "   ", "custom_gov", "performance\u{202E}"] {
        assert_eq!(localized_governor_label_for(unknown_gov, true, UiLocale::EnUs), None);
    }

    assert_eq!(
        localized_epp_label("  Balance_Performance  ", UiLocale::EnUs),
        Some("Balance Perf")
    );
    assert_eq!(
        localized_epp_label("  BALANCE_POWER\n", UiLocale::ZhCn),
        Some("均衡偏节能")
    );
    for unknown_epp in ["", "   ", "turbo_max", "power\u{200B}"] {
        assert_eq!(localized_epp_label(unknown_epp, UiLocale::ZhCn), None);
    }

    let default_cpu = CpuSiliconStatus::default();
    assert_eq!(effective_epp_for_ui(&default_cpu), None);

    let locked_default = CpuSiliconStatus {
        epp: Some("default".into()),
        available_epps: vec!["default".into(), "performance".into()],
        epp_locked_by_performance_governor: true,
        ..CpuSiliconStatus::default()
    };
    assert_eq!(effective_epp_for_ui(&locked_default), Some("performance"));

    let locked_none = CpuSiliconStatus {
        epp: None,
        available_epps: vec!["performance".into()],
        epp_locked_by_performance_governor: true,
        ..CpuSiliconStatus::default()
    };
    assert_eq!(effective_epp_for_ui(&locked_none), Some("performance"));

    let locked_missing_perf = CpuSiliconStatus {
        epp: Some("default".into()),
        available_epps: vec!["default".into(), "balance_power".into()],
        epp_locked_by_performance_governor: true,
        ..CpuSiliconStatus::default()
    };
    assert_eq!(effective_epp_for_ui(&locked_missing_perf), Some("default"));

    let locked_explicit_other = CpuSiliconStatus {
        epp: Some("balance_power".into()),
        available_epps: vec!["performance".into(), "balance_power".into()],
        epp_locked_by_performance_governor: true,
        ..CpuSiliconStatus::default()
    };
    assert_eq!(effective_epp_for_ui(&locked_explicit_other), Some("balance_power"));

    let unlocked = CpuSiliconStatus {
        epp: Some("default".into()),
        available_epps: vec!["default".into(), "performance".into()],
        epp_locked_by_performance_governor: false,
        ..CpuSiliconStatus::default()
    };
    assert_eq!(effective_epp_for_ui(&unlocked), Some("default"));
}

#[test]
fn pcie_link_and_rebar_handle_all_gens_idle_width_only_and_disabled_fallback() {
    for (raw, expected) in [
        ("2.5 GT/s PCIe", "Gen1"),
        ("5.0 GT/s PCIe", "Gen2"),
        (" 8.0 GT/s PCIe ", "Gen3"),
        ("16.0 GT/s PCIe", "Gen4"),
        ("32.0 GT/s PCIe", "Gen5"),
        ("64.0 GT/s PCIe", "Gen6"),
        ("", ""),
        ("\u{202E}\u{200B}\x07", ""),
    ] {
        assert_eq!(pcie_speed_to_gen(raw), expected, "speed={raw:?}");
    }

    let empty_gpu = GpuHardwareDepthInfo {
        pci_bdf: "0000:00:02.0".into(),
        model_name: String::new(),
        driver: String::new(),
        pcie_current_speed: None,
        pcie_current_width: None,
        pcie_max_speed: None,
        pcie_max_width: None,
        vram_total_bytes: None,
        rebar_likely_active: false,
        vulkan_icds: Vec::new(),
        vaapi_drivers: Vec::new(),
    };
    assert_eq!(
        format_pcie_link_summary(&empty_gpu, UiLocale::EnUs),
        ("Integrated Root".into(), false)
    );
    assert_eq!(
        format_pcie_link_summary(&empty_gpu, UiLocale::ZhCn),
        ("核显直连总线".into(), false)
    );
    assert_eq!(
        format_rebar_badge(&empty_gpu, UiLocale::EnUs),
        (BadgeKind::Neutral, "ReBAR: Unavailable")
    );

    let downgraded = GpuHardwareDepthInfo {
        pcie_current_speed: Some("5.0 GT/s PCIe".into()),
        pcie_current_width: Some(4),
        pcie_max_speed: Some("16.0 GT/s PCIe".into()),
        pcie_max_width: Some(16),
        ..empty_gpu.clone()
    };
    assert_eq!(
        format_pcie_link_summary(&downgraded, UiLocale::ZhCn),
        ("Gen2 x4（上限 Gen4 x16）".into(), true)
    );
    assert_eq!(
        format_pcie_link_summary(&downgraded, UiLocale::EnUs),
        ("Gen2 x4 (Max Gen4 x16)".into(), true)
    );
    assert_eq!(
        format_rebar_badge(&downgraded, UiLocale::ZhCn),
        (BadgeKind::Warn, "ReBAR：未开启")
    );

    let idle_dgpu = GpuHardwareDepthInfo {
        pcie_max_speed: Some("16.0 GT/s PCIe".into()),
        pcie_max_width: Some(8),
        ..empty_gpu.clone()
    };
    assert_eq!(
        format_pcie_link_summary(&idle_dgpu, UiLocale::ZhCn),
        ("休眠（上限 Gen4 x8）".into(), true)
    );
    assert_eq!(
        format_pcie_link_summary(&idle_dgpu, UiLocale::EnUs),
        ("Idle (Max Gen4 x8)".into(), true)
    );
    assert_eq!(
        format_rebar_badge(&idle_dgpu, UiLocale::EnUs),
        (BadgeKind::Warn, "ReBAR: Disabled")
    );

    let speed_only = GpuHardwareDepthInfo {
        pcie_current_speed: Some("32.0 GT/s PCIe".into()),
        rebar_likely_active: true,
        ..empty_gpu.clone()
    };
    assert_eq!(
        format_pcie_link_summary(&speed_only, UiLocale::EnUs),
        ("Gen5".into(), true)
    );
    assert_eq!(
        format_rebar_badge(&speed_only, UiLocale::ZhCn),
        (BadgeKind::Ok, "ReBAR：已开启")
    );

    let width_only = GpuHardwareDepthInfo {
        pcie_current_width: Some(16),
        ..empty_gpu
    };
    assert_eq!(
        format_pcie_link_summary(&width_only, UiLocale::EnUs),
        ("x16".into(), true)
    );
    assert_eq!(
        format_rebar_badge(&width_only, UiLocale::EnUs),
        (BadgeKind::Warn, "ReBAR: Disabled")
    );
}

#[test]
fn polkit_outcome_err_distinguishes_cancel_validation_and_empty_messages() {
    let cancelled = SystemOpsError::PermissionDenied("user cancelled\u{202E}".into());
    assert_eq!(
        format_polkit_outcome_err(&cancelled, "已取消", "Cancelled", "失败", "Failed", UiLocale::ZhCn),
        "已取消"
    );
    assert_eq!(
        format_polkit_outcome_err(&cancelled, "已取消", "Cancelled", "失败", "Failed", UiLocale::EnUs),
        "Cancelled"
    );

    let invalid = SystemOpsError::Validation("bad\n\tgov\u{202E}\x07".into());
    assert_eq!(
        format_polkit_outcome_err(&invalid, "已取消", "Cancelled", "失败", "Failed", UiLocale::ZhCn),
        "失败：validation error: bad gov"
    );
    assert_eq!(
        format_polkit_outcome_err(&invalid, "已取消", "Cancelled", "失败", "Failed", UiLocale::EnUs),
        "Failed: validation error: bad gov"
    );

    let empty_cmd = SystemOpsError::CommandFailed(String::new());
    assert_eq!(
        format_polkit_outcome_err(&empty_cmd, "已取消", "Cancelled", "失败", "Failed", UiLocale::EnUs),
        "Failed: command failed:"
    );
}

#[test]
fn sysfs_sanitizer_exhaustively_covers_17_bidi_65_controls_18_ws_and_saturation() {
    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(sanitize_sysfs_display_token(&format!("a{ch}b")), "ab", "bidi {ch:?}");
        assert_eq!(sanitize_sysfs_display_token(&ch.to_string()), "", "bidi solo {ch:?}");
    }

    let mut ctrl_count = 0_usize;
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        ctrl_count += 1;
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(sanitize_sysfs_display_token(&format!("a{ch}b")), expected, "ctrl {ch:?}");
    }
    assert_eq!(ctrl_count, 65);

    for ws in ALL_18_NON_CONTROL_UNICODE_WS {
        assert!(ws.is_whitespace() && !ws.is_control(), "ws {ws:?}");
        assert_eq!(sanitize_sysfs_display_token(&format!("a{ws}b")), "a b", "ws {ws:?}");
        assert_eq!(sanitize_sysfs_display_token(&format!("{ws}a{ws}")), "a", "ws trim {ws:?}");
    }

    // `max_chars = usize::MAX` must not panic or overflow in capacity/length saturation math.
    assert_eq!(sanitize_display_text_bounded("ok\u{202E}!", usize::MAX), "ok!");

    // Error toast boundary: exactly `MAX_TOAST_ERR_CHARS` vs `+1`.
    let exact_err = "e".repeat(MAX_TOAST_ERR_CHARS);
    assert_eq!(sanitize_display_text_bounded(&exact_err, MAX_TOAST_ERR_CHARS), exact_err);
    let over_err = "e".repeat(MAX_TOAST_ERR_CHARS + 1);
    let capped_err = sanitize_display_text_bounded(&over_err, MAX_TOAST_ERR_CHARS);
    assert_eq!(capped_err.chars().count(), MAX_TOAST_ERR_CHARS);
    assert!(capped_err.ends_with('…'));
}

#[test]
fn cpu_freq_badge_and_scx_ops_short_cover_anomalous_and_truncated_inputs() {
    // `max_mhz == 1` is treated as valid; `cur > max` or `min > max` pass through unchanged.
    assert_eq!(format_cpu_freq_badge(1, 1, 1, UiLocale::EnUs), "1 MHz (1–1 MHz)");
    assert_eq!(format_cpu_freq_badge(5500, 1200, 5000, UiLocale::EnUs), "5500 MHz (1200–5000 MHz)");
    assert_eq!(format_cpu_freq_badge(3000, 4000, 2000, UiLocale::ZhCn), "3000 MHz (4000–2000 MHz)");

    // Non-ASCII digits do not trigger the compact `scx_<name> <ver>` rewrite.
    assert_eq!(format_scx_ops_short("lavd_١.٢.٣"), "lavd_١.٢.٣");
    // `"scx"` requires an underscore/end boundary so `"scxlavd"` gets prefixed.
    assert_eq!(format_scx_ops_short("scxlavd_2.0.1_x86_64"), "scx_scxlavd 2.0.1");
    // NOTE: `format_scx_ops_short` still formats an empty `parts[0]` (`"_1.2.3_x86_64"`) as
    // `"scx_ 1.2.3"` with an empty scheduler suffix.
    assert_eq!(format_scx_ops_short("_1.2.3_x86_64"), "scx_ 1.2.3");
    assert_eq!(format_scx_ops_short("scx_1.2.3"), "scx 1.2.3");

    // Truncation happens before splitting on `_`, so an oversized `ops` token keeps `…`.
    let oversized_ops = format!("lavd_{}", "9".repeat(MAX_SYSFS_DISPLAY_CHARS + 16));
    let short_oversized = format_scx_ops_short(&oversized_ops);
    assert!(short_oversized.starts_with("scx_lavd "));
    assert!(short_oversized.ends_with('…'));
    assert!(short_oversized.chars().count() <= MAX_SYSFS_DISPLAY_CHARS + 4);
}

#[test]
fn all_governors_epps_and_fallbacks_pass_single_language_purity_checks() {
    let governors = [
        "performance",
        "powersave",
        "schedutil",
        "ondemand",
        "conservative",
        "userspace",
    ];
    let epps = [
        "default",
        "performance",
        "balance_performance",
        "balance_power",
        "power",
    ];
    let empty_gpu = GpuHardwareDepthInfo {
        pci_bdf: "0000:00:02.0".into(),
        model_name: String::new(),
        driver: String::new(),
        pcie_current_speed: None,
        pcie_current_width: None,
        pcie_max_speed: None,
        pcie_max_width: None,
        vram_total_bytes: None,
        rebar_likely_active: false,
        vulkan_icds: Vec::new(),
        vaapi_drivers: Vec::new(),
    };

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        for gov in governors {
            for has_epp in [false, true] {
                let lbl = localized_governor_label_for(gov, has_epp, loc)
                    .expect("known governor must resolve");
                assert_eq!(validate_single_language_copy(d_loc, lbl), Ok(()), "{gov} {loc:?}");
            }
        }
        for epp in epps {
            let lbl = localized_epp_label(epp, loc).expect("known epp must resolve");
            assert_eq!(validate_single_language_copy(d_loc, lbl), Ok(()), "{epp} {loc:?}");
        }
        assert_eq!(
            validate_single_language_copy(d_loc, &format_cpu_freq_badge(0, 0, 0, loc)),
            Ok(())
        );
        let (igpu_txt, is_discrete) = format_pcie_link_summary(&empty_gpu, loc);
        assert!(!is_discrete);
        assert_eq!(validate_single_language_copy(d_loc, &igpu_txt), Ok(()));
    }
}

#[test]
fn pcie_rebar_and_polkit_err_cover_equality_width_extremes_and_truncation() {
    let base = GpuHardwareDepthInfo {
        pci_bdf: "0000:03:00.0".into(),
        model_name: String::new(),
        driver: String::new(),
        pcie_current_speed: Some("16.0 GT/s PCIe".into()),
        pcie_current_width: Some(16),
        pcie_max_speed: Some("16.0 GT/s PCIe".into()),
        pcie_max_width: Some(16),
        vram_total_bytes: None,
        rebar_likely_active: false,
        vulkan_icds: Vec::new(),
        vaapi_drivers: Vec::new(),
    };
    // When current and max match, no redundant `(Max ...)` suffix is emitted.
    assert_eq!(format_pcie_link_summary(&base, UiLocale::EnUs), ("Gen4 x16".into(), true));
    assert_eq!(format_pcie_link_summary(&base, UiLocale::ZhCn), ("Gen4 x16".into(), true));

    // Extreme lane width values (0 and u8::MAX) format without panicking.
    let extreme_width = GpuHardwareDepthInfo {
        pcie_current_speed: None,
        pcie_current_width: Some(0),
        pcie_max_speed: None,
        pcie_max_width: Some(u8::MAX),
        ..base.clone()
    };
    assert_eq!(
        format_pcie_link_summary(&extreme_width, UiLocale::EnUs),
        ("x0 (Max x255)".into(), true)
    );

    // Unknown speed string is sanitized and capped at `MAX_SYSFS_DISPLAY_CHARS`.
    let dirty_speed = format!("  99.9\u{202E}\x07\tGT/s  {}", "z".repeat(MAX_SYSFS_DISPLAY_CHARS));
    let cleaned_gen = pcie_speed_to_gen(&dirty_speed);
    assert_eq!(cleaned_gen.chars().count(), MAX_SYSFS_DISPLAY_CHARS);
    assert!(cleaned_gen.starts_with("99.9 GT/s "));
    assert!(cleaned_gen.ends_with('…'));

    // Speed-only without width and `rebar_likely_active == false` reports `Neutral` (Unavailable),
    // while `rebar_likely_active == true` without any PCIe fields still reports `Ok` (Enabled).
    let speed_only_disabled = GpuHardwareDepthInfo {
        pcie_current_speed: Some("32.0 GT/s PCIe".into()),
        pcie_current_width: None,
        pcie_max_speed: None,
        pcie_max_width: None,
        rebar_likely_active: false,
        ..base.clone()
    };
    assert_eq!(
        format_rebar_badge(&speed_only_disabled, UiLocale::EnUs),
        (BadgeKind::Neutral, "ReBAR: Unavailable")
    );
    let active_no_pcie = GpuHardwareDepthInfo {
        pcie_current_speed: None,
        pcie_current_width: None,
        pcie_max_speed: None,
        pcie_max_width: None,
        rebar_likely_active: true,
        ..base
    };
    assert_eq!(
        format_rebar_badge(&active_no_pcie, UiLocale::EnUs),
        (BadgeKind::Ok, "ReBAR: Enabled")
    );

    // Polkit error detail exceeding `MAX_TOAST_ERR_CHARS` is sanitized and capped with `…`.
    let long_err = SystemOpsError::CommandFailed(format!(
        "boom\u{202E}\x07\n\u{0085}{}",
        "x".repeat(MAX_TOAST_ERR_CHARS + 50)
    ));
    let formatted_zh =
        format_polkit_outcome_err(&long_err, "已取消", "Cancelled", "失败", "Failed", UiLocale::ZhCn);
    assert!(formatted_zh.starts_with("失败：command failed: boom "));
    assert!(formatted_zh.ends_with('…'));
    let detail_part = formatted_zh.strip_prefix("失败：").expect("zh prefix");
    assert_eq!(detail_part.chars().count(), MAX_TOAST_ERR_CHARS);

    let cancelled_bidi = SystemOpsError::PermissionDenied("\u{202E}\x00\u{3000}".into());
    assert_eq!(
        format_polkit_outcome_err(&cancelled_bidi, "已取消", "Cancelled", "失败", "Failed", UiLocale::ZhCn),
        "已取消"
    );
}
