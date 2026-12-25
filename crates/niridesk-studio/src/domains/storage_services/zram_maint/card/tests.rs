//! Focused unit tests for `zram_maint::card` Bidi/control sanitization,
//! localized status formatters, and single-language copy compliance.
//!
//! - **What this file owns**: Pure host-independent tests exercising `format.rs` helpers without
//!   initializing GTK or touching host `/proc` or Polkit.
//! - **Safety & degradation boundaries**: Covers Trojan-Source Bidi overrides, ANSI/control bytes,
//!   UTF-8 scalar truncation boundaries, empty fallbacks, and both locales.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{PowerHardwareStatus, PowerKeyAction};

use crate::domains::BadgeKind;

use super::format::{
    MAX_ERROR_DISPLAY_CHARS, format_maint_badge, format_probe_error_msg, format_zram_algo_text,
    format_zram_badge, format_zram_device_text, format_zram_expr_text, sanitize_display_text,
};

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
fn sanitize_display_text_strips_bidi_controls_and_collapses_whitespace_first() {
    let dirty = "  zstd\t\n\u{202E}\u{2066}\x1b\x00\u{200B}fast\r\n\u{FEFF}  ";
    assert_eq!(sanitize_display_text(dirty, 64), "zstd fast");
    assert_eq!(
        sanitize_display_text("\r\n\t\u{061C}\u{202A}\u{2069}\x07\x7f\u{200F}", 64),
        ""
    );
    assert_eq!(sanitize_display_text("alpha beta", 7), "alpha…");
    assert_eq!(sanitize_display_text("abcdef", 4), "abc…");
    assert_eq!(sanitize_display_text("abcdef", 1), "…");
    assert_eq!(sanitize_display_text("abcdef", 0), "");
    assert_eq!(sanitize_display_text("你好世界", 3), "你好…");
}

#[test]
fn format_zram_badge_handles_missing_generator_and_active_states() {
    let mut st = sample_status();
    for loc in UiLocale::ALL {
        let (kind, lbl) = format_zram_badge(&st, false, loc);
        assert_eq!(kind, BadgeKind::Warn);
        assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));

        let (kind, lbl) = format_zram_badge(&st, true, loc);
        assert_eq!(kind, BadgeKind::Neutral);
        assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));

        st.zram_active = true;
        let (kind, lbl) = format_zram_badge(&st, false, loc);
        assert_eq!(kind, BadgeKind::Ok);
        assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));

        let (kind, lbl) = format_zram_badge(&st, true, loc);
        assert_eq!(kind, BadgeKind::Ok);
        assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
        st.zram_active = false;
    }
}

#[test]
fn format_zram_device_text_sanitizes_devices_and_falls_back_cleanly() {
    let mut st = sample_status();
    for loc in UiLocale::ALL {
        let inactive = format_zram_device_text(&st, &["/dev/zram0".to_string()], loc);
        assert_eq!(validate_single_language_copy(loc, &inactive), Ok(()));
        assert_eq!(inactive, tr(loc, "未运行", "Inactive"));
    }

    st.zram_active = true;
    for loc in UiLocale::ALL {
        let empty = format_zram_device_text(&st, &[], loc);
        assert_eq!(validate_single_language_copy(loc, &empty), Ok(()));

        let only_bidi = format_zram_device_text(&st, &["\u{202E}\n\x00".to_string()], loc);
        assert_eq!(only_bidi, empty);

        let dirty = vec![
            "/dev/zram0\u{202E}".to_string(),
            "  /dev/zram1\t\x1b ".to_string(),
        ];
        let rendered = format_zram_device_text(&st, &dirty, loc);
        assert!(rendered.contains("/dev/zram0, /dev/zram1"));
        assert!(!rendered.contains('\u{202E}'));
        assert!(!rendered.contains('\x1b'));
    }
}

#[test]
fn format_zram_expr_and_algo_sanitize_and_fallback_on_blank_input() {
    let mut st = PowerHardwareStatus {
        zram_size_expr: " \u{202E}\t\n ".to_string(),
        zram_algo: "\u{2066}\x00".to_string(),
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

    st.zram_size_expr = "min(ram\n/\t2,\u{202E} 4096)".to_string();
    st.zram_algo = "zstd\u{200B}\x07".to_string();
    assert_eq!(
        format_zram_expr_text(&st, UiLocale::EnUs),
        "min(ram / 2, 4096)"
    );
    assert_eq!(format_zram_algo_text(&st, UiLocale::ZhCn), "zstd");
}

#[test]
fn format_maint_badge_and_probe_error_preserve_single_language_copy() {
    for loc in UiLocale::ALL {
        let (ok_kind, ok_oomd) = format_maint_badge(true, "运行中", "Active", loc);
        let (off_kind, off_oomd) = format_maint_badge(false, "运行中", "Active", loc);
        assert_eq!(ok_kind, BadgeKind::Ok);
        assert_eq!(off_kind, BadgeKind::Neutral);
        assert_eq!(validate_single_language_copy(loc, ok_oomd), Ok(()));
        assert_eq!(validate_single_language_copy(loc, off_oomd), Ok(()));

        let (ok_trim_kind, ok_trim) = format_maint_badge(true, "已启用", "Active", loc);
        assert_eq!(ok_trim_kind, BadgeKind::Ok);
        assert_eq!(validate_single_language_copy(loc, ok_trim), Ok(()));

        let blank_err = format_probe_error_msg(" \r\n\u{202E}\x00 ", loc);
        assert_eq!(validate_single_language_copy(loc, &blank_err), Ok(()));

        let long_raw = format!("err\u{202E}\n{}", "x".repeat(MAX_ERROR_DISPLAY_CHARS + 50));
        let clean_err = format_probe_error_msg(&long_raw, loc);
        assert!(!clean_err.contains('\u{202E}'));
        assert!(!clean_err.contains('\n'));
        assert!(clean_err.ends_with('…'));
    }
}

#[test]
fn card_ui_copy_passes_single_language_audit() {
    for loc in UiLocale::ALL {
        for s in [
            tr(loc, "检测中…", "Probing..."),
            tr(loc, "刷新状态", "Refresh"),
            tr(loc, "当前 ZRAM 状态", "ZRAM Device Status"),
            tr(loc, "当前容量规则", "Current Size Rule"),
            tr(loc, "当前压缩算法", "Compression Algorithm"),
            tr(loc, "未安装组件", "Not Installed"),
            tr(loc, "前往安装", "Find Package"),
            tr(loc, "ZRAM 容量上限预设", "ZRAM Capacity Preset"),
            tr(loc, "压缩算法选择", "Compression Algorithm"),
            tr(loc, "只读预览模式", "Read-only preview"),
            tr(loc, "系统后台维护与防卡死保护", "Background Maintenance Guards"),
            tr(loc, "检测中", "Probing"),
            tr(loc, "探测失败", "Probe Failed"),
            tr(
                loc,
                "通过 Polkit 将配置写入 /etc/systemd/zram-generator.conf 并尝试立即重载",
                "Write /etc/systemd/zram-generator.conf via Polkit and reload systemd ZRAM setup",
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
