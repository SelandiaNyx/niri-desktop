//! Unit tests for Domain 6 (`performance_gaming`) sub-tab metadata, hero badges/descriptions,
//! Polkit error formatting, and single-language copy guards.
//!
//! - **What this file owns**: Pure deterministic unit assertions covering `subtab_labels`,
//!   `format_perf_hero_badge`, `format_perf_hero_desc`, and shared `hwmon_usb_power::format_polkit_err`
//!   across `zh_CN` and `en_US`.
//! - **Explicitly does NOT touch**: Never instantiates GTK widgets, mutates environment variables,
//!   or probes host hardware / Polkit.
//! - **Fault-isolation & safety boundaries**: Test-only module compiled under `#[cfg(test)]`.

use std::collections::HashSet;

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::{PerfMode, UiLocale};
use niridesk_sys::SystemOpsError;

use crate::i18n_helpers::perf_mode_copy;

use super::hwmon_usb_power::format_polkit_err;
use super::perf_modes_card::format_perf_apply_err;
use super::power_timers_card::format_power_timer_err;
use super::{format_perf_hero_badge, format_perf_hero_desc, subtab_labels};

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

#[test]
fn subtab_labels_and_hero_copy_pass_strict_single_language_rules() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for (slug, label, _icon) in subtab_labels(loc) {
            assert!(!slug.is_empty());
            assert_eq!(
                validate_single_language_copy(loc, label),
                Ok(()),
                "subtab label failed ({loc:?}): {label:?}"
            );
        }
        for s in [
            tr(loc, "硬件调度、传感器与进程", "KERNEL, SILICON & HARDWARE"),
            tr(loc, "性能与硬件", "Performance & Hardware"),
        ] {
            assert_eq!(validate_single_language_copy(loc, s), Ok(()));
        }
    }
}

#[test]
fn subtab_labels_have_stable_unique_slugs_symbolic_icons_and_localized_titles() {
    let zh = subtab_labels(UiLocale::ZhCn);
    let en = subtab_labels(UiLocale::EnUs);

    let expected_slugs = ["sched", "sensors", "gaming", "tasks", "power-usb"];
    let mut seen_slugs = HashSet::new();
    let mut seen_icons = HashSet::new();

    for (i, ((z_slug, z_label, z_icon), (e_slug, e_label, e_icon))) in
        zh.iter().zip(en.iter()).enumerate()
    {
        assert_eq!(*z_slug, expected_slugs[i]);
        assert_eq!(z_slug, e_slug, "slugs must match across locales");
        assert!(seen_slugs.insert(*z_slug), "duplicate slug: {z_slug}");

        assert_eq!(z_icon, e_icon, "icons must match across locales");
        assert!(
            z_icon.ends_with("-symbolic"),
            "expected symbolic icon name, got {z_icon:?}"
        );
        assert!(seen_icons.insert(*z_icon), "duplicate icon: {z_icon}");

        assert_ne!(z_label, e_label, "labels should differ between ZhCn and EnUs");
        assert_eq!(z_label.trim(), *z_label);
        assert_eq!(e_label.trim(), *e_label);
        assert!(
            !z_label
                .chars()
                .chain(e_label.chars())
                .any(|c| c.is_control() || ALL_17_BIDI_CHARS.contains(&c))
        );
    }
}

#[test]
fn format_perf_hero_badge_reflects_mode_and_auto_state_in_both_locales() {
    let zh_on = format_perf_hero_badge("游戏性能", true, UiLocale::ZhCn);
    assert_eq!(zh_on, "游戏性能 · 自动游戏：开启");
    let zh_off = format_perf_hero_badge("均衡模式", false, UiLocale::ZhCn);
    assert_eq!(zh_off, "均衡模式 · 自动游戏：关闭");

    let en_on = format_perf_hero_badge("Gaming", true, UiLocale::EnUs);
    assert_eq!(en_on, "Gaming · Auto-Gaming: On");
    let en_off = format_perf_hero_badge("Balanced", false, UiLocale::EnUs);
    assert_eq!(en_off, "Balanced · Auto-Gaming: Off");
}

#[test]
fn format_perf_hero_badge_covers_all_perf_modes_and_passes_i18n() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for mode in PerfMode::ALL {
            let (title, desc, slug) = perf_mode_copy(mode, loc);
            assert!(!slug.is_empty());
            assert_eq!(validate_single_language_copy(loc, title), Ok(()));
            assert_eq!(validate_single_language_copy(loc, desc), Ok(()));

            for auto_on in [false, true] {
                let badge = format_perf_hero_badge(title, auto_on, loc);
                assert!(badge.starts_with(title));
                assert!(badge.contains(" · "));
                assert_eq!(
                    validate_single_language_copy(loc, &badge),
                    Ok(()),
                    "hero badge failed i18n ({mode:?}, {auto_on}, {loc:?}): {badge:?}"
                );
            }
        }
    }

    // Degenerate empty mode title still yields deterministic structure without panicking.
    assert_eq!(
        format_perf_hero_badge("", true, UiLocale::EnUs),
        " · Auto-Gaming: On"
    );
    assert_eq!(
        format_perf_hero_badge("", false, UiLocale::ZhCn),
        " · 自动游戏：关闭"
    );
}

#[test]
fn perf_hero_desc_uses_dynamic_or_universal_gpu_label_and_passes_i18n() {
    for sample in [None, Some(""), Some("AMD Radeon RX 7900 XTX"), Some("Intel Arc B580")] {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let desc = format_perf_hero_desc(sample, loc);
            assert!(
                validate_single_language_copy(loc, &desc).is_ok(),
                "invalid hero desc for {sample:?} ({loc:?}): {desc}"
            );
        }
    }
    assert!(format_perf_hero_desc(None, UiLocale::ZhCn).contains("显卡设备"));
    assert!(format_perf_hero_desc(None, UiLocale::EnUs).contains("GPU"));
    assert!(
        format_perf_hero_desc(Some("AMD Radeon RX 7900 XTX"), UiLocale::EnUs)
            .contains("AMD Radeon RX 7900 XTX")
    );
}

#[test]
fn perf_hero_desc_trims_whitespace_and_rejects_mixed_or_cjk_gpu_names_per_locale() {
    // Whitespace-only falls back to generic GPU label without blank gaps.
    assert!(format_perf_hero_desc(Some("   \t\r\n  "), UiLocale::ZhCn).contains("显卡设备"));
    assert!(format_perf_hero_desc(Some("   \t\r\n  "), UiLocale::EnUs).contains("GPU"));

    // Leading/trailing whitespace around a valid model name is trimmed cleanly.
    let trimmed_en = format_perf_hero_desc(Some("  NVIDIA GeForce RTX 4080  "), UiLocale::EnUs);
    assert!(trimmed_en.contains("live NVIDIA GeForce RTX 4080 &"));
    assert!(!trimmed_en.contains("  "));

    // Pure CJK model name is excluded in EnUs but accepted in ZhCn.
    let cjk_gpu = "测试独立显卡";
    assert!(format_perf_hero_desc(Some(cjk_gpu), UiLocale::EnUs).contains("live GPU &"));
    assert!(!format_perf_hero_desc(Some(cjk_gpu), UiLocale::EnUs).contains(cjk_gpu));
    assert!(format_perf_hero_desc(Some(cjk_gpu), UiLocale::ZhCn).contains(cjk_gpu));

    // Bilingual concatenation fails strict ZhCn validation and falls back safely.
    let mixed = "显卡 · Ultra Fast Gaming Card";
    assert!(format_perf_hero_desc(Some(mixed), UiLocale::ZhCn).contains("显卡设备"));
    assert!(!format_perf_hero_desc(Some(mixed), UiLocale::ZhCn).contains(mixed));
    assert!(format_perf_hero_desc(Some(mixed), UiLocale::EnUs).contains("live GPU &"));
    assert!(!format_perf_hero_desc(Some(mixed), UiLocale::EnUs).contains(mixed));
}

#[test]
fn format_polkit_err_handles_cancel_sanitization_truncation_and_locale_punctuation() {
    // PermissionDenied always maps strictly to the localized cancel text regardless of hostile payload.
    let cancel = SystemOpsError::PermissionDenied("raw\r\n\u{202E}\x07secret 汉字".into());
    assert_eq!(
        format_polkit_err(
            &cancel,
            "已取消授权",
            "Authorization cancelled",
            "应用失败",
            "Apply failed",
            UiLocale::ZhCn,
        ),
        "已取消授权"
    );
    assert_eq!(
        format_polkit_err(
            &cancel,
            "已取消授权",
            "Authorization cancelled",
            "应用失败",
            "Apply failed",
            UiLocale::EnUs,
        ),
        "Authorization cancelled"
    );

    // Non-cancel errors sanitize CR/LF/TAB, C0/C1 controls, and all 17 Bidi chars with whitespace-first collapse.
    let mut hostile = String::from("  alpha\r\n\t\u{000B}\u{000C}\u{0085}beta");
    hostile.extend(ALL_17_BIDI_CHARS);
    hostile.push_str("\x00\x07\x1b\x7fgamma  ");
    let err = SystemOpsError::CommandFailed(hostile);

    let zh = format_polkit_err(
        &err,
        "已取消授权",
        "Authorization cancelled",
        "应用失败",
        "Apply failed",
        UiLocale::ZhCn,
    );
    assert_eq!(zh, "应用失败：command failed: alpha betagamma");

    let en = format_polkit_err(
        &err,
        "已取消授权",
        "Authorization cancelled",
        "应用失败",
        "Apply failed",
        UiLocale::EnUs,
    );
    assert_eq!(en, "Apply failed: command failed: alpha betagamma");
    assert!(
        !en.chars()
            .any(|c| c.is_control() || ALL_17_BIDI_CHARS.contains(&c))
    );

    // Long details are bounded to MAX_POLKIT_ERR_CHARS (200) scalars with `'…'` and no `" …"`.
    let long_err = SystemOpsError::Validation("detail ".repeat(80));
    let zh_long = format_polkit_err(
        &long_err,
        "已取消授权",
        "Authorization cancelled",
        "校验失败",
        "Validation failed",
        UiLocale::ZhCn,
    );
    let detail_part = zh_long
        .strip_prefix("校验失败：")
        .expect("expected ZhCn full-width colon separator");
    assert!(detail_part.ends_with('…'));
    assert!(!detail_part.ends_with(" …"));
    assert!(detail_part.chars().count() <= 200);

    // Empty payload still includes SystemOpsError's Display prefix deterministically.
    let empty_err = SystemOpsError::Validation(String::new());
    let en_empty = format_polkit_err(
        &empty_err,
        "已取消授权",
        "Authorization cancelled",
        "失败",
        "Failed",
        UiLocale::EnUs,
    );
    assert_eq!(en_empty, "Failed: validation error:");

    // I/O error variant routes through the sanitized non-cancel path.
    let io_err = SystemOpsError::Io(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "read\nblocked\u{202E}!",
    ));
    let en_io = format_polkit_err(
        &io_err,
        "已取消授权",
        "Authorization cancelled",
        "读取失败",
        "Read failed",
        UiLocale::EnUs,
    );
    assert_eq!(en_io, "Read failed: system I/O error: read blocked!");
}

#[test]
fn perf_hero_desc_sanitizes_control_bidi_and_bounds_long_gpu_model() {
    let mut hostile_en = String::from("  AMD\r\n\t\u{0085}Radeon\x07\x1b");
    hostile_en.extend(ALL_17_BIDI_CHARS);
    hostile_en.push_str(" RX 7900 XTX  ");

    let desc_en = format_perf_hero_desc(Some(&hostile_en), UiLocale::EnUs);
    assert!(
        desc_en.contains("AMD Radeon RX 7900 XTX"),
        "unexpected EnUs: {desc_en:?}"
    );
    assert!(
        !desc_en
            .chars()
            .any(|c| c.is_control() || ALL_17_BIDI_CHARS.contains(&c)),
        "control/Bidi leaked into EnUs hero desc: {desc_en:?}"
    );
    assert_eq!(validate_single_language_copy(UiLocale::EnUs, &desc_en), Ok(()));

    let desc_zh_fallback = format_perf_hero_desc(Some(&hostile_en), UiLocale::ZhCn);
    assert!(desc_zh_fallback.contains("显卡设备"));
    assert!(
        !desc_zh_fallback
            .chars()
            .any(|c| c.is_control() || ALL_17_BIDI_CHARS.contains(&c))
    );
    assert_eq!(
        validate_single_language_copy(UiLocale::ZhCn, &desc_zh_fallback),
        Ok(())
    );

    let mut hostile_zh = String::from("  测试\r\n\t\u{0085}显卡\x07\x1b");
    hostile_zh.extend(ALL_17_BIDI_CHARS);
    hostile_zh.push_str(" GPU  ");
    let desc_zh = format_perf_hero_desc(Some(&hostile_zh), UiLocale::ZhCn);
    assert!(desc_zh.contains("测试 显卡 GPU"), "unexpected ZhCn: {desc_zh:?}");
    assert!(
        !desc_zh
            .chars()
            .any(|c| c.is_control() || ALL_17_BIDI_CHARS.contains(&c))
    );
    assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &desc_zh), Ok(()));

    // Control/Bidi-only GPU name collapses to empty and falls back cleanly.
    let mut invisible = String::from(" \r\n\t\x07\x1b");
    invisible.extend(ALL_17_BIDI_CHARS);
    assert!(format_perf_hero_desc(Some(&invisible), UiLocale::ZhCn).contains("显卡设备"));
    assert!(format_perf_hero_desc(Some(&invisible), UiLocale::EnUs).contains("live GPU &"));

    // Overlong GPU model name is bounded with ellipsis without breaking single-language copy.
    let long_gpu = "G".repeat(160);
    let bounded_en = format_perf_hero_desc(Some(&long_gpu), UiLocale::EnUs);
    assert!(bounded_en.contains(&format!("{}…", "G".repeat(95))));
    assert!(!bounded_en.contains(&"G".repeat(97)));
}

#[test]
fn perf_modes_and_power_timers_errors_sanitize_and_bound_output() {
    let mut hostile = String::from("  write\r\n\t\u{0085}failed\x07\x1b");
    hostile.extend(ALL_17_BIDI_CHARS);
    hostile.push_str("disk full  ");

    assert_eq!(
        format_perf_apply_err(&hostile, UiLocale::ZhCn),
        "应用性能模式失败（已回滚）：write faileddisk full"
    );
    assert_eq!(
        format_perf_apply_err(&hostile, UiLocale::EnUs),
        "Failed applying performance profile (reverted): write faileddisk full"
    );
    assert_eq!(
        format_perf_apply_err("\r\n\x07\u{202E}", UiLocale::ZhCn),
        "应用性能模式失败（已回滚）"
    );
    assert_eq!(
        format_perf_apply_err(&"e".repeat(250), UiLocale::EnUs),
        format!(
            "Failed applying performance profile (reverted): {}…",
            "e".repeat(199)
        )
    );

    let (tip_zh, toast_zh) = format_power_timer_err(
        &hostile,
        "保存空闲电源策略失败",
        "Failed saving idle power policy",
        UiLocale::ZhCn,
    );
    assert_eq!(tip_zh, "write faileddisk full");
    assert_eq!(toast_zh, "保存空闲电源策略失败：write faileddisk full");

    let (tip_empty, toast_empty) = format_power_timer_err(
        "\t\x00\u{202E}\u{FEFF}",
        "保存空闲电源策略失败",
        "Failed saving idle power policy",
        UiLocale::EnUs,
    );
    assert!(tip_empty.is_empty());
    assert_eq!(toast_empty, "Failed saving idle power policy");

    let (tip_long, toast_long) = format_power_timer_err(
        &"x".repeat(260),
        "电源策略已写入，但通知桌面守护重载失败",
        "Saved power policy, but daemon timer reload failed",
        UiLocale::EnUs,
    );
    assert!(tip_long.ends_with('…'));
    assert_eq!(tip_long.chars().count(), 200);
    assert!(toast_long.ends_with('…'));
}

#[test]
fn polkit_err_ellipsis_is_not_clipped_by_caller() {
    let long_err = SystemOpsError::Validation("d".repeat(260));
    let formatted_en = format_polkit_err(
        &long_err,
        "已取消授权",
        "Authorization cancelled",
        "Apply failed",
        "Apply failed",
        UiLocale::EnUs,
    );
    assert!(formatted_en.chars().count() > 200);
    assert!(formatted_en.ends_with('…'));

    let formatted_zh = format_polkit_err(
        &long_err,
        "已取消授权",
        "Authorization cancelled",
        "切换失败",
        "Switch failed",
        UiLocale::ZhCn,
    );
    assert!(formatted_zh.chars().count() > 200);
    assert!(formatted_zh.ends_with('…'));
}
