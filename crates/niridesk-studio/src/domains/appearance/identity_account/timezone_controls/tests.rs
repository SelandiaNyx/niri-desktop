//! Unit tests for Bidi/control sanitization, quick-timezone invariants, and single-language
//! feedback formatting in `appearance::identity_account::timezone_controls`.
//!
//! - **Owns**: Deterministic pure-Rust verification of `sanitize_tz_display_text`,
//!   `safe_localized_timezone_label`, `QUICK_TIMEZONES` hygiene, and all dual-locale
//!   status/preview formatters without requiring a GTK display server, host paths, or env vars.
//! - **Does NOT own**: Live GTK rendering tests, GLib wall-clock tests, or Polkit integration.

use std::collections::BTreeSet;

use niridesk_ipc::UiLocale;

use super::super::{QUICK_TIMEZONES, localized_timezone_label};
use super::sanitize::{
    TZ_ERROR_MAX_CHARS, TZ_LABEL_MAX_CHARS, format_bar_preview_tz_label,
    format_bar_tz_switched_msg, format_sync_mode_msg, format_sys_tz_error_msg,
    format_sys_tz_updated_msg, safe_localized_timezone_label, sanitize_tz_display_text,
};

type TzLabelFormatter = fn(&str, UiLocale) -> String;
type StatusMsgFormatter = fn(&str, UiLocale) -> String;

const LOCALES: [UiLocale; 2] = [UiLocale::ZhCn, UiLocale::EnUs];

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const fn is_clean_iana_bytes(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if !b.is_ascii_graphic() {
            return false;
        }
        i += 1;
    }
    true
}

const fn validate_quick_timezones_compile_time() {
    assert!(!QUICK_TIMEZONES.is_empty());
    let mut i = 0;
    while i < QUICK_TIMEZONES.len() {
        let (iana, zh, en) = QUICK_TIMEZONES[i];
        assert!(is_clean_iana_bytes(iana));
        assert!(!zh.is_empty());
        assert!(!en.is_empty());
        i += 1;
    }
}

const _: () = {
    assert!(TZ_LABEL_MAX_CHARS >= 32);
    assert!(TZ_ERROR_MAX_CHARS >= TZ_LABEL_MAX_CHARS);
    assert!(ALL_17_BIDI_CHARS.len() == 17);
    validate_quick_timezones_compile_time();
};

fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c as u32,
            0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x3000..=0x303F | 0xFF00..=0xFFEF
        )
    })
}

fn has_forbidden_display_char(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || ALL_17_BIDI_CHARS.contains(&c))
}

fn hostile_all_controls_and_bidi(prefix: &str, suffix: &str) -> String {
    let mut out = String::from(prefix);
    for ch in ALL_17_BIDI_CHARS {
        out.push(ch);
    }
    for code in 0x00u8..=0x1Fu8 {
        out.push(code as char);
    }
    out.push('\x7f');
    for code in 0x80u8..=0x9Fu8 {
        out.push(code as char);
    }
    out.push_str(suffix);
    out
}

#[test]
fn sanitize_tz_display_text_strips_bidi_controls_and_collapses_whitespace() {
    let hostile = "  \u{202E}Asia/\r\n\t\u{2066}Tokyo\u{2069}\x00\x07\u{200F}\u{061C}\u{FEFF}   Time\u{00A0}Zone  ";
    assert_eq!(
        sanitize_tz_display_text(hostile, 64),
        "Asia/ Tokyo Time Zone"
    );
    assert_eq!(
        sanitize_tz_display_text("\r\n\t\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{200E}\x1b", 32),
        ""
    );
}

#[test]
fn sanitize_tz_display_text_truncates_with_ellipsis_and_handles_zero_cap() {
    assert_eq!(sanitize_tz_display_text("Asia/Shanghai", 0), "");
    assert_eq!(sanitize_tz_display_text("abcdef", 4), "abc…");
    let padded = "abc   defgh";
    assert_eq!(sanitize_tz_display_text(padded, 5), "abc…");
    let long_err = "e".repeat(TZ_ERROR_MAX_CHARS + 40);
    let sanitized = sanitize_tz_display_text(&long_err, TZ_ERROR_MAX_CHARS);
    assert_eq!(sanitized.chars().count(), TZ_ERROR_MAX_CHARS);
    assert!(sanitized.ends_with('…'));
}

#[test]
fn sanitize_tz_display_text_strips_all_17_bidi_and_c0_c1_controls() {
    for bidi in ALL_17_BIDI_CHARS {
        let input = format!("Asia/{bidi}Tokyo");
        assert_eq!(sanitize_tz_display_text(&input, 64), "Asia/Tokyo");
    }

    // Unicode whitespace must collapse to ASCII space before control stripping so words do not fuse.
    let spaced = "a\rb\nc\td\u{000B}e\u{000C}f\u{0085}g\u{00A0}h\u{3000}i";
    assert_eq!(sanitize_tz_display_text(spaced, 64), "a b c d e f g h i");

    let mixed = hostile_all_controls_and_bidi("  \u{202E}North", "South  ");
    let clean = sanitize_tz_display_text(&mixed, 64);
    assert!(!has_forbidden_display_char(&clean));
    assert_eq!(clean, "North South");
}

#[test]
fn sanitize_tz_display_text_handles_scalar_boundaries_and_idempotency() {
    assert_eq!(sanitize_tz_display_text("", 10), "");
    assert_eq!(sanitize_tz_display_text("a", 1), "a");
    assert_eq!(sanitize_tz_display_text("ab", 1), "…");
    assert_eq!(sanitize_tz_display_text("exact", 5), "exact");
    assert_eq!(sanitize_tz_display_text("exact!", 5), "exac…");
    assert_eq!(sanitize_tz_display_text("ab   cd", 4), "ab…");

    let cjk = "时区错误测试说明超出长度限制";
    let cjk_cap = sanitize_tz_display_text(cjk, 6);
    assert_eq!(cjk_cap, "时区错误测…");
    assert_eq!(cjk_cap.chars().count(), 6);

    let emoji = "🕐🕑🕒🕓🕔🕕";
    let emoji_cap = sanitize_tz_display_text(emoji, 4);
    assert_eq!(emoji_cap, "🕐🕑🕒…");
    assert_eq!(emoji_cap.chars().count(), 4);

    let raw_samples = [
        "",
        "   ",
        "Asia/Tokyo",
        "a\n\t\u{202E}b\x07c",
        "区域/城市名称非常长用来验证截断",
    ];
    for sample in raw_samples {
        for cap in [0, 1, 5, 16, TZ_LABEL_MAX_CHARS, TZ_ERROR_MAX_CHARS] {
            let once = sanitize_tz_display_text(sample, cap);
            let twice = sanitize_tz_display_text(&once, cap);
            assert_eq!(once, twice);
            assert!(once.chars().count() <= cap);
            assert!(!has_forbidden_display_char(&once));
        }
    }
}

#[test]
fn quick_timezones_have_unique_clean_iana_ids_and_bilingual_labels() {
    let mut seen_iana = BTreeSet::new();
    for &(iana, zh, en) in QUICK_TIMEZONES {
        assert!(seen_iana.insert(iana), "duplicate QUICK_TIMEZONES id: {iana}");
        assert!(!has_forbidden_display_char(iana));
        assert!(!has_forbidden_display_char(zh));
        assert!(!has_forbidden_display_char(en));
        assert!(!has_cjk(en), "English label leaked CJK for {iana}: {en}");

        for loc in LOCALES {
            let raw = localized_timezone_label(iana, loc);
            let safe = safe_localized_timezone_label(iana, loc);
            assert_eq!(safe, raw);
            assert!(safe.chars().count() <= TZ_LABEL_MAX_CHARS);
            assert!(!has_forbidden_display_char(&safe));
            if loc == UiLocale::EnUs {
                assert!(!has_cjk(&safe), "EnUs label leaked CJK: {safe}");
            }
        }
    }
}

#[test]
fn safe_localized_timezone_label_localizes_known_and_sanitizes_unknown() {
    assert_eq!(
        safe_localized_timezone_label("Asia/Shanghai", UiLocale::ZhCn),
        "中国上海 (Asia/Shanghai)"
    );
    assert_eq!(
        safe_localized_timezone_label("Asia/Shanghai", UiLocale::EnUs),
        "Shanghai (Asia/Shanghai)"
    );
    assert_eq!(
        safe_localized_timezone_label("Europe/\u{202E}Berlin\n\x07", UiLocale::EnUs),
        "Europe/Berlin"
    );
    assert_eq!(
        safe_localized_timezone_label("\u{202E}\r\n\t", UiLocale::EnUs),
        "Unknown"
    );
}

#[test]
fn safe_localized_timezone_label_edge_cases_and_valid_iana_shapes() {
    for empty in ["", "   ", "\r\n\t\u{00A0}", &hostile_all_controls_and_bidi("", "")] {
        for loc in LOCALES {
            assert_eq!(
                safe_localized_timezone_label(empty, loc),
                niridesk_design::tr(loc, "未识别", "Unknown")
            );
        }
    }

    // Known ID tainted with padding or Bidi does not match QUICK_TIMEZONES verbatim,
    // yet must come out sanitized without retaining invisible format code points.
    assert_eq!(
        safe_localized_timezone_label("Asia/Shanghai\u{202E}", UiLocale::ZhCn),
        "Asia/Shanghai"
    );
    assert_eq!(
        safe_localized_timezone_label("  Asia/Tokyo  ", UiLocale::EnUs),
        "Asia/Tokyo"
    );

    // Subregions, POSIX signs, and underscores survive untouched.
    for valid in [
        "America/Indiana/Indianapolis",
        "America/Argentina/Buenos_Aires",
        "Etc/GMT+8",
        "Etc/GMT-12",
        "Pacific/Port_Moresby",
    ] {
        for loc in LOCALES {
            assert_eq!(safe_localized_timezone_label(valid, loc), valid);
        }
    }

    let exact_cap = "Z".repeat(TZ_LABEL_MAX_CHARS);
    let over_cap_ascii = "A".repeat(TZ_LABEL_MAX_CHARS + 25);
    let over_cap_cjk = "时".repeat(TZ_LABEL_MAX_CHARS + 10);
    for loc in LOCALES {
        assert_eq!(safe_localized_timezone_label(&exact_cap, loc), exact_cap);
        let trunc_ascii = safe_localized_timezone_label(&over_cap_ascii, loc);
        assert_eq!(trunc_ascii.chars().count(), TZ_LABEL_MAX_CHARS);
        assert!(trunc_ascii.ends_with('…'));
        let trunc_cjk = safe_localized_timezone_label(&over_cap_cjk, loc);
        assert_eq!(trunc_cjk.chars().count(), TZ_LABEL_MAX_CHARS);
        assert!(trunc_cjk.ends_with('…'));
    }
}

#[test]
fn format_bar_preview_tz_label_isolates_synced_vs_manual_inputs() {
    let hostile = hostile_all_controls_and_bidi("Evil/", "Zone");
    let overlong = "X".repeat(TZ_LABEL_MAX_CHARS + 30);

    for loc in LOCALES {
        // Synced mode must completely ignore hostile/overlong clock_tz.
        let synced_known = format_bar_preview_tz_label(true, "Asia/Tokyo", &hostile, loc);
        let synced_expected = match loc {
            UiLocale::ZhCn => "跟随系统（日本东京 (Asia/Tokyo)）",
            UiLocale::EnUs => "Synced (Tokyo (Asia/Tokyo))",
        };
        assert_eq!(synced_known, synced_expected);
        assert!(!has_forbidden_display_char(&synced_known));

        // Unknown zones must not be reported as UTC.
        let synced_empty = format_bar_preview_tz_label(true, "\u{202E}\t", &overlong, loc);
        let synced_empty_expected = match loc {
            UiLocale::ZhCn => "跟随系统（未识别）",
            UiLocale::EnUs => "Synced (Unknown)",
        };
        assert_eq!(synced_empty, synced_empty_expected);

        // Manual mode must completely ignore hostile/overlong sys_tz.
        let manual_known = format_bar_preview_tz_label(false, &hostile, "Europe/London", loc);
        assert_eq!(
            manual_known,
            safe_localized_timezone_label("Europe/London", loc)
        );
        let manual_empty = format_bar_preview_tz_label(false, &overlong, "\u{2066}\n", loc);
        assert_eq!(manual_empty, niridesk_design::tr(loc, "未识别", "Unknown"));
        let manual_hostile = format_bar_preview_tz_label(false, "UTC", &hostile, loc);
        assert!(!has_forbidden_display_char(&manual_hostile));
        if loc == UiLocale::EnUs {
            assert!(!has_cjk(&synced_known));
            assert!(!has_cjk(&synced_empty));
            assert!(!has_cjk(&manual_known));
            assert!(!has_cjk(&manual_hostile));
        }
    }
}

#[test]
fn format_sync_mode_msg_ignores_clock_tz_when_synced_and_sanitizes_when_manual() {
    let hostile = hostile_all_controls_and_bidi("Asia/", "Seoul");
    let overlong = "M".repeat(TZ_LABEL_MAX_CHARS + 20);

    for loc in LOCALES {
        let base_synced = format_sync_mode_msg(true, "UTC", loc);
        assert_eq!(format_sync_mode_msg(true, &hostile, loc), base_synced);
        assert_eq!(format_sync_mode_msg(true, "", loc), base_synced);
        assert_eq!(format_sync_mode_msg(true, &overlong, loc), base_synced);

        let manual_empty = format_sync_mode_msg(false, "\u{200B}\r\n", loc);
        assert!(manual_empty.contains(niridesk_design::tr(loc, "未识别", "Unknown")));

        let manual_hostile = format_sync_mode_msg(false, &hostile, loc);
        assert!(!has_forbidden_display_char(&manual_hostile));
        assert!(manual_hostile.contains("Asia/"));

        let manual_long = format_sync_mode_msg(false, &overlong, loc);
        assert!(manual_long.contains('…'));
        assert!(!manual_long.contains(&overlong));

        if loc == UiLocale::EnUs {
            assert!(!has_cjk(&base_synced));
            assert!(!has_cjk(&manual_empty));
            assert!(!has_cjk(&manual_hostile));
            assert!(!has_cjk(&manual_long));
        }
    }
}

#[test]
fn tz_status_formatters_enforce_sanitization_truncation_and_single_language() {
    let formatters: [(&str, StatusMsgFormatter); 2] = [
        ("sys_tz_updated", format_sys_tz_updated_msg),
        ("bar_tz_switched", format_bar_tz_switched_msg),
    ];
    let hostile = hostile_all_controls_and_bidi("Europe/", "Paris");
    let overlong_ascii = "P".repeat(TZ_LABEL_MAX_CHARS + 16);
    let overlong_cjk = "区".repeat(TZ_LABEL_MAX_CHARS + 16);

    for (name, fmt_fn) in formatters {
        for loc in LOCALES {
            let empty_msg = fmt_fn("\u{202E}\x07\t", loc);
            assert!(empty_msg.contains(niridesk_design::tr(loc, "未识别", "Unknown")), "{name} empty fallback");

            let known_msg = fmt_fn("Asia/Singapore", loc);
            assert!(
                known_msg.contains(&safe_localized_timezone_label("Asia/Singapore", loc)),
                "{name} known label"
            );

            let hostile_msg = fmt_fn(&hostile, loc);
            assert!(
                !has_forbidden_display_char(&hostile_msg),
                "{name} leaked forbidden char"
            );

            let long_ascii_msg = fmt_fn(&overlong_ascii, loc);
            assert!(long_ascii_msg.contains('…'), "{name} missing ellipsis");
            assert!(
                !long_ascii_msg.contains(&overlong_ascii),
                "{name} untruncated ascii"
            );

            let long_cjk_msg = fmt_fn(&overlong_cjk, loc);
            assert!(long_cjk_msg.contains('…'), "{name} missing cjk ellipsis");
            assert!(
                !long_cjk_msg.contains(&overlong_cjk),
                "{name} untruncated cjk"
            );

            if loc == UiLocale::EnUs {
                assert!(!has_cjk(&empty_msg), "{name} EnUs leaked CJK");
                assert!(!has_cjk(&known_msg), "{name} EnUs leaked CJK");
                assert!(!has_cjk(&hostile_msg), "{name} EnUs leaked CJK");
                assert!(!has_cjk(&long_ascii_msg), "{name} EnUs leaked CJK");
            }
        }
    }
}

#[test]
fn error_and_status_formatters_strip_bidi_and_handle_empty_inputs() {
    let hostile_err = "polkit\r\n\u{202E}denied:\t\x07auth\u{2066}";
    for loc in LOCALES {
        let err_msg = format_sys_tz_error_msg(hostile_err, loc);
        assert!(!err_msg.contains(['\r', '\n', '\t', '\x07', '\u{202E}', '\u{2066}']));
        assert!(err_msg.contains("polkit denied: auth"));

        let empty_err = format_sys_tz_error_msg("\u{202E}\n\t", loc);
        assert!(empty_err.contains(match loc {
            UiLocale::ZhCn => "未知错误",
            UiLocale::EnUs => "unknown error",
        }));

        let updated = format_sys_tz_updated_msg("Asia/\u{202E}Tokyo", loc);
        assert!(!updated.contains('\u{202E}'));

        let switched = format_bar_tz_switched_msg("UTC\u{2066}", loc);
        assert!(!switched.contains('\u{2066}'));

        let synced_preview = format_bar_preview_tz_label(true, "UTC", "Asia/Tokyo", loc);
        let manual_preview = format_bar_preview_tz_label(false, "UTC", "Asia/Tokyo", loc);
        assert!(synced_preview.contains("UTC"));
        assert!(manual_preview.contains("Asia/Tokyo"));

        let synced_msg = format_sync_mode_msg(true, "Asia/Tokyo", loc);
        let manual_msg = format_sync_mode_msg(false, "Asia/\u{202E}Tokyo", loc);
        assert!(!synced_msg.is_empty());
        assert!(!manual_msg.contains('\u{202E}'));
    }
}

#[test]
fn format_sys_tz_error_msg_exact_and_overlong_multibyte_boundaries() {
    let prefix_zh = "系统时区变更未确认：";
    let prefix_en = "System time zone change unconfirmed: ";

    let exact_err = "e".repeat(TZ_ERROR_MAX_CHARS);
    let over_err_ascii = "e".repeat(TZ_ERROR_MAX_CHARS + 1);
    let over_err_cjk = "错".repeat(TZ_ERROR_MAX_CHARS + 5);
    let hostile_err = hostile_all_controls_and_bidi("auth\x1b[31m ", " denied");
    let padded_trunc = format!("{}   tail", "w".repeat(TZ_ERROR_MAX_CHARS - 2));

    for loc in LOCALES {
        let prefix = match loc {
            UiLocale::ZhCn => prefix_zh,
            UiLocale::EnUs => prefix_en,
        };

        let exact_msg = format_sys_tz_error_msg(&exact_err, loc);
        let exact_body = exact_msg.strip_prefix(prefix).expect("expected prefix");
        assert_eq!(exact_body, exact_err);

        let over_ascii_msg = format_sys_tz_error_msg(&over_err_ascii, loc);
        let over_ascii_body = over_ascii_msg
            .strip_prefix(prefix)
            .expect("expected prefix");
        assert_eq!(over_ascii_body.chars().count(), TZ_ERROR_MAX_CHARS);
        assert!(over_ascii_body.ends_with('…'));

        let over_cjk_msg = format_sys_tz_error_msg(&over_err_cjk, loc);
        let over_cjk_body = over_cjk_msg.strip_prefix(prefix).expect("expected prefix");
        assert_eq!(over_cjk_body.chars().count(), TZ_ERROR_MAX_CHARS);
        assert!(over_cjk_body.ends_with('…'));

        let padded_msg = format_sys_tz_error_msg(&padded_trunc, loc);
        let padded_body = padded_msg.strip_prefix(prefix).expect("expected prefix");
        assert!(padded_body.ends_with('…'));
        assert!(!padded_body.ends_with(" …"));

        let clean_hostile = format_sys_tz_error_msg(&hostile_err, loc);
        assert!(!has_forbidden_display_char(&clean_hostile));
        assert!(clean_hostile.contains("auth[31m"));
        assert!(clean_hostile.contains("denied"));

        let empty_msg = format_sys_tz_error_msg(&hostile_all_controls_and_bidi("", ""), loc);
        assert!(empty_msg.ends_with(match loc {
            UiLocale::ZhCn => "未知错误",
            UiLocale::EnUs => "unknown error",
        }));

        if loc == UiLocale::EnUs {
            assert!(!has_cjk(&exact_msg));
            assert!(!has_cjk(&over_ascii_msg));
            assert!(!has_cjk(&padded_msg));
            assert!(!has_cjk(&clean_hostile));
            assert!(!has_cjk(&empty_msg));
        }
    }
}

#[test]
fn tz_label_formatter_is_idempotent_on_unknown_ids_and_marks_unverified_zones() {
    let fmt_fn: TzLabelFormatter = safe_localized_timezone_label;
    for raw in [
        "Europe/Zurich",
        "Australia/Sydney",
        "America/Sao_Paulo\u{202E}",
    ] {
        for loc in LOCALES {
            let once = fmt_fn(raw, loc);
            let twice = fmt_fn(&once, loc);
            assert_eq!(once, twice);
            assert!(!has_forbidden_display_char(&once));
            assert!(once.chars().count() <= TZ_LABEL_MAX_CHARS);
        }
    }

    // Empty/invisible input is consistently unknown.
    for loc in LOCALES {
        let fallback = fmt_fn("\x00\u{FEFF}", loc);
        let unknown_label = niridesk_design::tr(loc, "未识别", "Unknown");
        assert_eq!(fallback, unknown_label);
        assert_eq!(fmt_fn(&fallback, loc), unknown_label);
    }
}

#[test]
fn dual_clock_controls_have_readable_unknown_state_and_fit_long_zone_names() {
    use gtk4::prelude::*;
    use super::{TzControlsState, preview_grid, selectors};
    use std::rc::Rc;
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let body = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            let long = "America/Argentina/ComodRivadavia";
            let zones = Rc::new(vec![long.to_owned(), "UTC".to_owned()]);
            let state = TzControlsState::new("", false, long, zones.clone(), loc);
            let grid = preview_grid::build_dual_clock_preview_grid(&body, "", false, long, loc);
            let (system, clock) = selectors::build_timezone_selectors(&body, "", false, long, &zones, loc);
            let badge = gtk4::Label::new(None);
            let redraw = preview_grid::build_refresh_previews_cb(&state, &grid, &badge);
            redraw();
            let width = body.measure(gtk4::Orientation::Horizontal, -1).0;
            let height = body.measure(gtk4::Orientation::Vertical, width.max(460)).0;
            eprintln!("dual clock {loc:?} min={width}px h460={height}px");
            assert!((1..=500).contains(&width));
            assert!(height > 0);
            assert!(system.sys_dropdown.enables_search());
            assert!(clock.bar_dropdown.enables_search());
            assert!(system.undo.tooltip_text().is_some() && clock.undo.tooltip_text().is_some());
            let weak = badge.downgrade();
            drop(badge);
            assert!(weak.upgrade().is_none());
            redraw();
        }
    });
}
