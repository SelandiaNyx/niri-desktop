//! Focused unit tests for `zram_maint::card` Bidi/control/whitespace sanitization,
//! scalar truncation boundaries, localized status formatters, and single-language copy.
//!
//! - **What this file owns**: Pure host-independent tests exercising `format.rs` helpers without
//!   initializing GTK or touching host `/proc` or Polkit.
//! - **Safety & degradation boundaries**: Covers all 17 Trojan-Source Bidi/invisible scalars,
//!   all 65 Unicode control code points, all 18 non-ASCII Unicode whitespace scalars, UTF-8
//!   scalar truncation boundaries, `usize::MAX` overflow safety, empty fallbacks, and both locales.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{PowerHardwareStatus, PowerKeyAction};

use crate::domains::BadgeKind;

use super::format::{
    MAX_ERROR_DISPLAY_CHARS, MAX_ZRAM_FIELD_CHARS, format_maint_badge, format_probe_error_msg,
    format_zram_algo_text, format_zram_badge, format_zram_device_text, format_zram_expr_text,
    sanitize_display_text,
};

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const ALL_18_NON_ASCII_WHITESPACE: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_control_chars() -> Vec<char> {
    (0x00u32..=0x1Fu32)
        .chain(0x7Fu32..=0x9Fu32)
        .filter_map(char::from_u32)
        .collect()
}

fn sample_status() -> PowerHardwareStatus {
    PowerHardwareStatus {
        battery_name: None,
        battery_percent: None,
        battery_status: None,
        charge_threshold_supported: false,
        charge_threshold_end: None,
        handle_power_key: PowerKeyAction::Poweroff,
        handle_lid_switch: PowerKeyAction::Poweroff,
        zram_size_expr: String::new(),
        zram_algo: String::new(),
        zram_active: false,
        oomd_active: false,
        fstrim_timer_active: false,
    }
}

#[test]
fn sanitize_display_text_strips_all_17_bidi_and_all_65_controls() {
    let controls = all_65_control_chars();
    assert_eq!(controls.len(), 65);

    // Every canonical 17 Bidi/invisible char is stripped completely.
    let mut bidi_payload = String::from("a");
    for ch in ALL_17_BIDI_CHARS {
        bidi_payload.push(ch);
    }
    bidi_payload.push('b');
    assert_eq!(sanitize_display_text(&bidi_payload, 64), "ab");

    // Non-whitespace controls are dropped; the 6 whitespace controls (\t \n \x0B \x0C \r NEL)
    // act as word separators so adjacent tokens never fuse.
    let mut non_ws_ctrl = String::from("left");
    for ch in &controls {
        if !ch.is_whitespace() {
            non_ws_ctrl.push(*ch);
        }
    }
    non_ws_ctrl.push_str("right");
    assert_eq!(sanitize_display_text(&non_ws_ctrl, 64), "leftright");

    let ws_ctrl = "t\t\n\u{000B}\u{000C}\r\u{0085}u";
    assert_eq!(sanitize_display_text(ws_ctrl, 64), "t u");

    // Invisible/control-only input collapses to empty string.
    let mut junk = String::new();
    for ch in ALL_17_BIDI_CHARS {
        junk.push(ch);
    }
    for ch in controls {
        junk.push(ch);
    }
    assert_eq!(sanitize_display_text(&junk, 64), "");
}

#[test]
fn sanitize_display_text_collapses_all_18_non_ascii_whitespace_and_handles_caps() {
    for ws in ALL_18_NON_ASCII_WHITESPACE {
        assert!(
            ws.is_whitespace(),
            "expected whitespace for U+{:04X}",
            ws as u32
        );
        let input = format!("{ws}zstd{ws}{ws}lz4{ws}");
        assert_eq!(sanitize_display_text(&input, 64), "zstd lz4");
        assert_eq!(sanitize_display_text(&ws.to_string(), 64), "");
    }

    // Scalar truncation boundaries and usize::MAX overflow safety.
    assert_eq!(sanitize_display_text("", 64), "");
    assert_eq!(sanitize_display_text("alpha beta", 7), "alpha…");
    assert_eq!(sanitize_display_text("abcdef", 6), "abcdef");
    assert_eq!(sanitize_display_text("abcdef", 5), "abcd…");
    assert_eq!(sanitize_display_text("abcdef", 1), "…");
    assert_eq!(sanitize_display_text("a", 1), "a");
    assert_eq!(sanitize_display_text("abcdef", 0), "");
    assert_eq!(sanitize_display_text("你好世界", 3), "你好…");
    assert_eq!(sanitize_display_text("🔥🚀✨🌟", 3), "🔥🚀…");
    assert_eq!(sanitize_display_text("ok", usize::MAX), "ok");
    assert_eq!(sanitize_display_text("alpha \x07", 5), "alpha");
}

#[test]
fn format_zram_badge_handles_missing_generator_and_active_states() {
    let mut st = sample_status();
    for loc in UiLocale::ALL {
        let (kind, lbl) = format_zram_badge(&st, false, loc);
        assert_eq!(kind, BadgeKind::Warn);
        assert_eq!(lbl, tr(loc, "未安装生成器", "Generator Missing"));
        assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));

        let (kind, lbl) = format_zram_badge(&st, true, loc);
        assert_eq!(kind, BadgeKind::Neutral);
        assert_eq!(lbl, tr(loc, "未激活", "Inactive"));
        assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));

        st.zram_active = true;
        let (kind, lbl) = format_zram_badge(&st, false, loc);
        assert_eq!(kind, BadgeKind::Ok);
        assert_eq!(lbl, tr(loc, "已激活", "Active"));
        assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));

        let (kind, lbl) = format_zram_badge(&st, true, loc);
        assert_eq!(kind, BadgeKind::Ok);
        assert_eq!(lbl, tr(loc, "已激活", "Active"));
        assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
        st.zram_active = false;
    }
}

#[test]
fn format_zram_device_text_sanitizes_filters_and_truncates_devices() {
    let mut st = sample_status();
    for loc in UiLocale::ALL {
        let inactive = format_zram_device_text(&st, &["/dev/zram0".to_string()], loc);
        assert_eq!(validate_single_language_copy(loc, &inactive), Ok(()));
        assert_eq!(inactive, tr(loc, "未运行", "Inactive"));
    }

    st.zram_active = true;
    let overlong_dev = format!("/dev/zram{}", "9".repeat(MAX_ZRAM_FIELD_CHARS + 10));
    for loc in UiLocale::ALL {
        let empty = format_zram_device_text(&st, &[], loc);
        assert_eq!(empty, tr(loc, "已激活压缩交换", "Active (ZRAM swap)"));
        assert_eq!(validate_single_language_copy(loc, &empty), Ok(()));

        let only_bidi = format_zram_device_text(&st, &["\u{202E}\n\x00\u{3000}".to_string()], loc);
        assert_eq!(only_bidi, empty);

        // Blank/invisible entries are dropped cleanly without leaving stray commas.
        let dirty = vec![
            "\u{2066}\x07".to_string(),
            "/dev/zram0\u{202E}".to_string(),
            "  \u{00A0}  ".to_string(),
            "  /dev/zram1\t\x1b ".to_string(),
        ];
        let rendered = format_zram_device_text(&st, &dirty, loc);
        let expected = match loc {
            UiLocale::ZhCn => "已挂载 /dev/zram0, /dev/zram1",
            UiLocale::EnUs => "Active (/dev/zram0, /dev/zram1)",
        };
        assert_eq!(rendered, expected);
        assert!(!rendered.contains('\u{202E}'));
        assert!(!rendered.contains('\x1b'));

        let truncated = format_zram_device_text(&st, std::slice::from_ref(&overlong_dev), loc);
        assert!(truncated.contains('…'));
        assert!(!truncated.contains(&overlong_dev));
    }
}

#[test]
fn format_zram_expr_and_algo_enforce_exact_field_cap_and_fallbacks() {
    let mut st = PowerHardwareStatus {
        zram_size_expr: " \u{202E}\t\n\u{00A0} ".to_string(),
        zram_algo: "\u{2066}\x00\u{3000}".to_string(),
        ..sample_status()
    };
    for loc in UiLocale::ALL {
        let expr_fallback = format_zram_expr_text(&st, loc);
        let algo_fallback = format_zram_algo_text(&st, loc);
        assert_eq!(expr_fallback, tr(loc, "未配置", "Not configured"));
        assert_eq!(algo_fallback, tr(loc, "未配置", "Not configured"));
        assert_eq!(validate_single_language_copy(loc, &expr_fallback), Ok(()));
        assert_eq!(validate_single_language_copy(loc, &algo_fallback), Ok(()));
    }

    st.zram_size_expr = "min(ram\n/\t2,\u{202E}\u{0085}4096)".to_string();
    st.zram_algo = "zstd\u{200B}\x07".to_string();
    assert_eq!(
        format_zram_expr_text(&st, UiLocale::EnUs),
        "min(ram / 2, 4096)"
    );
    assert_eq!(format_zram_algo_text(&st, UiLocale::ZhCn), "zstd");

    // Exact MAX_ZRAM_FIELD_CHARS boundary: at cap stays intact, cap+1 truncates with '…'.
    let at_cap = "a".repeat(MAX_ZRAM_FIELD_CHARS);
    let over_cap = "a".repeat(MAX_ZRAM_FIELD_CHARS + 1);
    st.zram_size_expr = at_cap.clone();
    st.zram_algo = at_cap.clone();
    assert_eq!(format_zram_expr_text(&st, UiLocale::EnUs), at_cap);
    assert_eq!(format_zram_algo_text(&st, UiLocale::EnUs), at_cap);

    st.zram_size_expr = over_cap.clone();
    st.zram_algo = over_cap;
    let trunc_expr = format_zram_expr_text(&st, UiLocale::EnUs);
    let trunc_algo = format_zram_algo_text(&st, UiLocale::EnUs);
    assert_eq!(trunc_expr.chars().count(), MAX_ZRAM_FIELD_CHARS);
    assert!(trunc_expr.ends_with('…'));
    assert_eq!(trunc_algo.chars().count(), MAX_ZRAM_FIELD_CHARS);
    assert!(trunc_algo.ends_with('…'));
}

#[test]
fn format_maint_badge_and_probe_error_boundaries() {
    let all_bidi_str: String = ALL_17_BIDI_CHARS.into_iter().collect();
    for loc in UiLocale::ALL {
        let (ok_kind, ok_oomd) = format_maint_badge(true, "运行中", "Active", loc);
        let (off_kind, off_oomd) = format_maint_badge(false, "运行中", "Active", loc);
        assert_eq!(ok_kind, BadgeKind::Ok);
        assert_eq!(off_kind, BadgeKind::Neutral);
        assert_eq!(ok_oomd, tr(loc, "运行中", "Active"));
        assert_eq!(off_oomd, tr(loc, "未启用", "Inactive"));
        assert_eq!(validate_single_language_copy(loc, ok_oomd), Ok(()));
        assert_eq!(validate_single_language_copy(loc, off_oomd), Ok(()));

        let (ok_trim_kind, ok_trim) = format_maint_badge(true, "已启用", "Active", loc);
        assert_eq!(ok_trim_kind, BadgeKind::Ok);
        assert_eq!(validate_single_language_copy(loc, ok_trim), Ok(()));

        let blank_err = format_probe_error_msg(&format!(" \r\n{all_bidi_str}\x00\u{3000} "), loc);
        assert_eq!(
            blank_err,
            tr(
                loc,
                "探测 ZRAM 与维护服务状态失败。",
                "Failed probing ZRAM & maintenance status.",
            )
        );
        assert_eq!(validate_single_language_copy(loc, &blank_err), Ok(()));

        // Exact MAX_ERROR_DISPLAY_CHARS stays untruncated; +1 appends ellipsis.
        let exact_raw = "e".repeat(MAX_ERROR_DISPLAY_CHARS);
        let exact_msg = format_probe_error_msg(&exact_raw, loc);
        assert!(exact_msg.ends_with(&exact_raw));
        assert!(!exact_msg.ends_with('…'));

        let over_raw = format!("err\u{202E}\n{}", "x".repeat(MAX_ERROR_DISPLAY_CHARS + 50));
        let clean_err = format_probe_error_msg(&over_raw, loc);
        assert!(!clean_err.contains('\u{202E}'));
        assert!(!clean_err.contains('\n'));
        assert!(clean_err.ends_with('…'));

        let long_raw = "错误 ".repeat(60);
        let msg = format_probe_error_msg(&long_raw, loc);
        assert!(msg.ends_with('…'));
        assert!(!msg.ends_with(" …"));
    }
}

#[test]
fn sanitize_display_text_handles_extreme_caps_and_trailing_space_before_ellipsis() {
    assert_eq!(sanitize_display_text("alpha beta", 6), "alpha…");
    assert_eq!(sanitize_display_text("a b", 2), "a…");
    assert_eq!(sanitize_display_text("ab c", 3), "ab…");
    assert_eq!(
        sanitize_display_text("   spaced   out   ", 10),
        "spaced out"
    );
    assert_eq!(sanitize_display_text("   spaced   out   ", 9), "spaced o…");
    assert_eq!(sanitize_display_text("ok", usize::MAX - 1), "ok");
    assert_eq!(sanitize_display_text("ok", u16::MAX as usize), "ok");
    assert_eq!(
        sanitize_display_text(" \t\r\n\u{000B}\u{000C}\u{0085} ", 1),
        ""
    );
}

#[test]
fn formatters_strip_every_individual_bidi_control_and_non_ascii_ws_scalar() {
    let controls = all_65_control_chars();
    let mut st = sample_status();
    st.zram_active = true;

    for ch in ALL_17_BIDI_CHARS {
        let expr = format!("min(ram{ch}/{ch}2)");
        st.zram_size_expr = expr;
        st.zram_algo = format!("zs{ch}td");
        assert_eq!(
            format_zram_expr_text(&st, UiLocale::EnUs),
            "min(ram/2)",
            "bidi leak in expr U+{:04X}",
            ch as u32
        );
        assert_eq!(
            format_zram_algo_text(&st, UiLocale::ZhCn),
            "zstd",
            "bidi leak in algo U+{:04X}",
            ch as u32
        );
        let dev = format!("/dev/{ch}zram0");
        assert_eq!(
            format_zram_device_text(&st, &[dev], UiLocale::EnUs),
            "Active (/dev/zram0)",
            "bidi leak in device U+{:04X}",
            ch as u32
        );
        let err = format_probe_error_msg(&format!("bad{ch}io"), UiLocale::EnUs);
        assert!(
            err.ends_with("badio") && !err.contains(ch),
            "bidi leak in probe error U+{:04X}",
            ch as u32
        );
    }

    for ch in controls {
        let expected_pair = if ch.is_whitespace() { "a b" } else { "ab" };
        st.zram_size_expr = format!("a{ch}b");
        st.zram_algo = format!("a{ch}b");
        assert_eq!(
            format_zram_expr_text(&st, UiLocale::EnUs),
            expected_pair,
            "control leak in expr U+{:04X}",
            ch as u32
        );
        assert_eq!(
            format_zram_algo_text(&st, UiLocale::EnUs),
            expected_pair,
            "control leak in algo U+{:04X}",
            ch as u32
        );
        let err = format_probe_error_msg(&format!("a{ch}b"), UiLocale::EnUs);
        assert!(
            err.ends_with(expected_pair) && !err.contains(ch),
            "control leak in probe error U+{:04X}",
            ch as u32
        );
    }

    for ws in ALL_18_NON_ASCII_WHITESPACE {
        st.zram_size_expr = format!("{ws}ram{ws}{ws}/{ws}2{ws}");
        assert_eq!(
            format_zram_expr_text(&st, UiLocale::EnUs),
            "ram / 2",
            "non-ASCII ws leak in expr U+{:04X}",
            ws as u32
        );
        let dev = format!("{ws}/dev/zram0{ws}");
        assert_eq!(
            format_zram_device_text(&st, &[dev], UiLocale::ZhCn),
            "已挂载 /dev/zram0",
            "non-ASCII ws leak in device U+{:04X}",
            ws as u32
        );
        let err = format_probe_error_msg(&format!("{ws}fail{ws}now{ws}"), UiLocale::EnUs);
        assert!(
            err.ends_with("fail now"),
            "non-ASCII ws leak in probe error U+{:04X}",
            ws as u32
        );
    }
}

#[test]
fn formatters_truncate_multibyte_cjk_and_emoji_at_exact_scalar_boundaries() {
    let mut st = sample_status();
    st.zram_active = true;

    for ch in ['缩', '🚀'] {
        let exact = std::iter::repeat_n(ch, MAX_ZRAM_FIELD_CHARS).collect::<String>();
        let over = std::iter::repeat_n(ch, MAX_ZRAM_FIELD_CHARS + 1).collect::<String>();
        let below = std::iter::repeat_n(ch, MAX_ZRAM_FIELD_CHARS - 1).collect::<String>();

        st.zram_size_expr = below.clone();
        st.zram_algo = below.clone();
        assert_eq!(format_zram_expr_text(&st, UiLocale::EnUs), below);
        assert_eq!(format_zram_algo_text(&st, UiLocale::EnUs), below);

        st.zram_size_expr = exact.clone();
        st.zram_algo = exact.clone();
        assert_eq!(format_zram_expr_text(&st, UiLocale::EnUs), exact);
        assert_eq!(format_zram_algo_text(&st, UiLocale::EnUs), exact);

        st.zram_size_expr = over.clone();
        st.zram_algo = over.clone();
        let te = format_zram_expr_text(&st, UiLocale::EnUs);
        let ta = format_zram_algo_text(&st, UiLocale::EnUs);
        assert_eq!(te.chars().count(), MAX_ZRAM_FIELD_CHARS);
        assert!(te.ends_with('…'));
        assert_eq!(ta.chars().count(), MAX_ZRAM_FIELD_CHARS);
        assert!(ta.ends_with('…'));

        let td = format_zram_device_text(&st, &[over], UiLocale::ZhCn);
        assert!(td.starts_with("已挂载 "));
        assert!(td.ends_with('…'));
        assert_eq!(
            td.strip_prefix("已挂载 ").expect("prefix").chars().count(),
            MAX_ZRAM_FIELD_CHARS
        );

        let err_below = std::iter::repeat_n(ch, MAX_ERROR_DISPLAY_CHARS - 1).collect::<String>();
        let err_exact = std::iter::repeat_n(ch, MAX_ERROR_DISPLAY_CHARS).collect::<String>();
        let err_over = std::iter::repeat_n(ch, MAX_ERROR_DISPLAY_CHARS + 1).collect::<String>();
        let m_below = format_probe_error_msg(&err_below, UiLocale::ZhCn);
        let m_exact = format_probe_error_msg(&err_exact, UiLocale::ZhCn);
        let m_over = format_probe_error_msg(&err_over, UiLocale::ZhCn);
        assert!(m_below.ends_with(&err_below));
        assert!(m_exact.ends_with(&err_exact) && !m_exact.ends_with('…'));
        assert!(m_over.ends_with('…'));
        let payload = m_over
            .strip_prefix("探测 ZRAM 与维护服务状态失败：")
            .expect("zh err prefix");
        assert_eq!(payload.chars().count(), MAX_ERROR_DISPLAY_CHARS);
    }
}

#[test]
fn format_zram_device_text_handles_inactive_dirty_and_many_devices() {
    let mut st = sample_status();
    let dirty_inactive = vec!["\u{202E}/dev/zram0\x00".repeat(20)];
    for loc in UiLocale::ALL {
        assert_eq!(
            format_zram_device_text(&st, &dirty_inactive, loc),
            tr(loc, "未运行", "Inactive")
        );
    }

    st.zram_active = true;
    let many: Vec<String> = (0..8).map(|i| format!("/dev/zram{i}")).collect();
    let zh = format_zram_device_text(&st, &many, UiLocale::ZhCn);
    let en = format_zram_device_text(&st, &many, UiLocale::EnUs);
    assert_eq!(
        zh,
        "已挂载 /dev/zram0, /dev/zram1, /dev/zram2, /dev/zram3, /dev/zram4, /dev/zram5, /dev/zram6, /dev/zram7"
    );
    assert_eq!(
        en,
        "Active (/dev/zram0, /dev/zram1, /dev/zram2, /dev/zram3, /dev/zram4, /dev/zram5, /dev/zram6, /dev/zram7)"
    );

    // Internal line breaks inside a device string collapse to spaces rather than injecting newlines.
    let newline_dev = vec!["\r\n/dev/zram0\u{0085}(swap)\t\n".to_string()];
    let rendered = format_zram_device_text(&st, &newline_dev, UiLocale::EnUs);
    assert_eq!(rendered, "Active (/dev/zram0 (swap))");
    assert!(!rendered.contains('\n') && !rendered.contains('\r'));
}

#[test]
fn card_ui_copy_passes_single_language_audit() {
    for loc in UiLocale::ALL {
        for s in [
            tr(loc, "检测中…", "Probing..."),
            tr(loc, "刷新状态", "Refresh"),
            tr(loc, "当前 ZRAM 状态", "ZRAM Device Status"),
            tr(loc, "ZRAM 0 当前容量", "zram0 capacity"),
            tr(loc, "ZRAM 0 当前算法", "zram0 algorithm"),
            tr(loc, "未安装组件", "Not Installed"),
            tr(loc, "前往安装", "Find Package"),
            tr(loc, "ZRAM 容量上限预设", "ZRAM Capacity Preset"),
            tr(loc, "压缩算法选择", "Compression Algorithm"),
            tr(loc, "预览修改", "Review changes"),
            tr(loc, "只读预览模式", "Read-only preview"),
            tr(
                loc,
                "系统后台维护与防卡死保护",
                "Background Maintenance Guards",
            ),
            tr(loc, "内存溢出防卡死保护", "OOM Freeze Protection"),
            tr(loc, "固态硬盘每周自动 TRIM", "Weekly SSD TRIM"),
            tr(loc, "检测中", "Probing"),
            tr(loc, "探测失败", "Probe Failed"),
            tr(
                loc,
                "ZRAM 内存压缩与后台维护保护",
                "ZRAM Memory Compression & Maintenance Guards",
            ),
            tr(
                loc,
                "修改尚未保存。预览后可授权保存，当前交换区保持运行。",
                "Review these edits before saving. Active swap stays in use.",
            ),
            tr(
                loc,
                "通过 Polkit 立即启用或停用该系统守护单元并设置开机自启",
                "Enable or disable this system maintenance unit immediately via Polkit",
            ),
            tr(
                loc,
                "修改 ZRAM 配置或切换后台维护服务将弹出 Polkit 管理员鉴权窗口。",
                "Applying ZRAM config or toggling maintenance guards requests Polkit authentication.",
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
