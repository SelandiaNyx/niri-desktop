//! Unit tests for `modules_card::view_build` copy helpers and Bidi/control-char sanitization.
//!
//! What this file owns: pure headless tests (no GTK display required) covering display
//! sanitization, confirmation body paths and length caps, probe error formatting, static copy
//! invariants, and strict single-language copy audits.
//! What this file does NOT own: widget integration tests requiring a live Wayland/GTK display.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{MODPROBE_BLACKLIST_STUDIO_PATH, MODULES_LOAD_STUDIO_PATH};

use super::copy::{
    MODULE_ERROR_MAX_CHARS, MODULE_PATH_MAX_CHARS, format_autoload_confirm_body,
    format_blacklist_confirm_body, format_probe_error_msg, initial_count_badge,
    initial_visible_badge, invalid_module_name_msg, protected_module_blocked_msg,
    protected_module_hint_msg, sanitize_display_text,
};

type LocaleCopyFn = fn(UiLocale) -> &'static str;
type ConfirmBodyFn = fn(&str, UiLocale) -> String;
type ConfirmPathSpec = (&'static str, ConfirmBodyFn, &'static str);
type SanitizeCase = (&'static str, usize, &'static str);

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

const CONFIRM_SPECS: [ConfirmPathSpec; 2] = [
    ("autoload", format_autoload_confirm_body, MODULES_LOAD_STUDIO_PATH),
    (
        "blacklist",
        format_blacklist_confirm_body,
        MODPROBE_BLACKLIST_STUDIO_PATH,
    ),
];

const STATIC_COPY_FNS: [(&str, LocaleCopyFn); 5] = [
    ("initial_count_badge", initial_count_badge),
    ("initial_visible_badge", initial_visible_badge),
    ("protected_module_hint_msg", protected_module_hint_msg),
    ("invalid_module_name_msg", invalid_module_name_msg),
    ("protected_module_blocked_msg", protected_module_blocked_msg),
];

const _: () = {
    assert!(MODULE_ERROR_MAX_CHARS > 0);
    assert!(MODULE_PATH_MAX_CHARS >= MODULE_ERROR_MAX_CHARS);
    assert!(MODULES_LOAD_STUDIO_PATH.len() <= MODULE_PATH_MAX_CHARS);
    assert!(MODPROBE_BLACKLIST_STUDIO_PATH.len() <= MODULE_PATH_MAX_CHARS);
};

fn assert_clean_single_line(text: &str) {
    assert!(!text.chars().any(char::is_control), "control char in {text:?}");
    for ch in ALL_17_BIDI {
        assert!(!text.contains(ch), "bidi char {ch:?} in {text:?}");
    }
}

fn assert_single_language(loc: UiLocale, text: &str) {
    validate_single_language_copy(loc, text).unwrap_or_else(|e| {
        panic!("copy failed single-language audit for {loc:?}: {text:?} ({e})")
    });
}

#[test]
fn sanitize_display_text_strips_bidi_controls_collapses_ws_and_caps_chars() {
    let cases: [SanitizeCase; 7] = [
        (
            "  \u{202E}ntsync\u{2066}\x07\u{2069}\t\n\u{200F}ok\u{061C}\r\n  ",
            64,
            "ntsync ok",
        ),
        ("foo\nbar\tbaz\rqux", 64, "foo bar baz qux"),
        ("hello world", 7, "hello…"),
        ("hello world", 6, "hello…"),
        ("hello", 5, "hello"),
        ("hello", 0, ""),
        ("hello", 1, "…"),
    ];
    for (raw, cap, expected) in cases {
        assert_eq!(sanitize_display_text(raw, cap), expected);
    }
}

#[test]
fn sanitize_display_text_strips_all_17_bidi_c0_c1_and_unicode_whitespace() {
    let mut hostile = String::from("  alpha\r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}\u{3000}beta ");
    for ch in ALL_17_BIDI {
        hostile.push(ch);
    }
    hostile.push_str("\x00\x01\x07\x1b[31m\x1f\x7f\u{0080}\u{009F}gamma  ");

    let cleaned = sanitize_display_text(&hostile, 128);
    assert_eq!(cleaned, "alpha beta [31mgamma");
    assert_clean_single_line(&cleaned);

    // Every single Unicode Bidi / invisible format char disappears even when isolated.
    for ch in ALL_17_BIDI {
        assert_eq!(sanitize_display_text(&ch.to_string(), 16), "");
        let wrapped = format!("nt{ch}sync");
        assert_eq!(sanitize_display_text(&wrapped, 16), "ntsync");
    }

    // Empty, whitespace-only, and invisible-only inputs collapse cleanly to empty string.
    for blank in ["", "   \t\r\n", "\x00\x07\x1b\x7f", "\u{0085}\u{00A0}\u{3000}"] {
        assert_eq!(sanitize_display_text(blank, 32), "");
    }
}

#[test]
fn sanitize_display_text_handles_multibyte_scalars_and_exact_cap_boundaries() {
    let cjk = "内核模块加载失败提示";
    assert_eq!(cjk.chars().count(), 10);
    assert_eq!(sanitize_display_text(cjk, 11), cjk);
    assert_eq!(sanitize_display_text(cjk, 10), cjk);
    assert_eq!(sanitize_display_text(cjk, 9), "内核模块加载失败…");
    assert_eq!(sanitize_display_text(cjk, 2), "内…");
    assert_eq!(sanitize_display_text(cjk, 1), "…");
    assert_eq!(sanitize_display_text(cjk, 0), "");

    // 4-byte UTF-8 emoji must truncate on scalar boundaries without panicking.
    let emoji = "a🚀b🎯c";
    assert_eq!(sanitize_display_text(emoji, 5), emoji);
    assert_eq!(sanitize_display_text(emoji, 4), "a🚀b…");
    assert_eq!(sanitize_display_text(emoji, 3), "a🚀…");
    assert_eq!(sanitize_display_text(emoji, 2), "a…");

    // Trailing whitespace before ellipsis is trimmed cleanly.
    assert_eq!(sanitize_display_text("模块 列表 异常", 4), "模块…");
    assert_eq!(sanitize_display_text("alpha   beta", 8), "alpha b…");
    assert_eq!(sanitize_display_text("alpha \x07", 5), "alpha");
}

#[test]
fn probe_error_msg_sanitizes_bidi_and_truncates_safely() {
    let injected = format!(
        "boom\u{202E}\n{}\x1b[31m",
        "x".repeat(MODULE_ERROR_MAX_CHARS + 20)
    );
    for loc in UiLocale::ALL {
        let msg = format_probe_error_msg(&injected, loc);
        assert_clean_single_line(&msg);
        assert!(msg.ends_with('…'));
        assert!(msg.contains("boom"));
        let prefix = format_probe_error_msg("", loc);
        let payload = msg.strip_prefix(&prefix).expect("locale prefix preserved");
        assert_eq!(payload.chars().count(), MODULE_ERROR_MAX_CHARS);
    }
}

#[test]
fn probe_error_msg_handles_empty_exact_cap_trailing_space_and_cjk() {
    let exact_ascii = "e".repeat(MODULE_ERROR_MAX_CHARS);
    let over_ascii = format!("{exact_ascii}Z");
    let exact_cjk = "错".repeat(MODULE_ERROR_MAX_CHARS);
    let over_cjk = format!("{exact_cjk}误");
    let spaced_edge = format!("{} tail", "a".repeat(MODULE_ERROR_MAX_CHARS - 2));

    for loc in UiLocale::ALL {
        let prefix = format_probe_error_msg("", loc);
        assert!(!prefix.is_empty());

        for blank in ["", "   \t\r\n", "\u{202E}\u{2066}\x07\x1b"] {
            assert_eq!(format_probe_error_msg(blank, loc), prefix);
        }

        let exact_msg = format_probe_error_msg(&exact_ascii, loc);
        assert_eq!(exact_msg.strip_prefix(&prefix), Some(exact_ascii.as_str()));
        assert!(!exact_msg.ends_with('…'));

        let over_msg = format_probe_error_msg(&over_ascii, loc);
        let over_payload = over_msg.strip_prefix(&prefix).expect("prefix preserved");
        assert!(over_payload.ends_with('…'));
        assert_eq!(over_payload.chars().count(), MODULE_ERROR_MAX_CHARS);
        assert!(!over_payload.contains('Z'));

        let exact_cjk_msg = format_probe_error_msg(&exact_cjk, loc);
        assert_eq!(exact_cjk_msg.strip_prefix(&prefix), Some(exact_cjk.as_str()));
        assert!(!exact_cjk_msg.ends_with('…'));

        let over_cjk_msg = format_probe_error_msg(&over_cjk, loc);
        let over_cjk_payload = over_cjk_msg.strip_prefix(&prefix).expect("prefix preserved");
        assert!(over_cjk_payload.ends_with('…'));
        assert_eq!(over_cjk_payload.chars().count(), MODULE_ERROR_MAX_CHARS);

        let spaced_msg = format_probe_error_msg(&spaced_edge, loc);
        assert!(spaced_msg.ends_with('…'));
        assert!(!spaced_msg.ends_with(" …"));
    }
}

#[test]
fn confirm_bodies_include_sanitized_module_name_and_target_paths() {
    for loc in UiLocale::ALL {
        let al = format_autoload_confirm_body("ntsync\u{202E}", loc);
        assert!(al.contains("ntsync"));
        assert!(!al.contains('\u{202E}'));
        assert!(al.contains(MODULES_LOAD_STUDIO_PATH));

        let bl = format_blacklist_confirm_body("pcspkr\u{2066}", loc);
        assert!(bl.contains("pcspkr"));
        assert!(!bl.contains('\u{2066}'));
        assert!(bl.contains(MODPROBE_BLACKLIST_STUDIO_PATH));
        if loc.is_zh() {
            assert!(bl.contains("禁止开机加载"));
            assert!(bl.contains("备份"));
        } else {
            let bl_lower = bl.to_ascii_lowercase();
            assert!(bl_lower.contains("blacklist"), "missing blacklist: {bl}");
            assert!(bl_lower.contains("backup"), "missing backup: {bl}");
            assert!(bl_lower.contains("boot"), "missing boot: {bl}");
        }
    }
}

#[test]
fn confirm_bodies_enforce_64_char_cap_strip_hostile_input_and_use_distinct_paths() {
    const NAME_CAP: usize = 64;
    let exact_name = "m".repeat(NAME_CAP);
    let over_name = format!("{exact_name}_extra");
    let over_cjk = "模".repeat(NAME_CAP + 12);
    let truncated_exact = format!("{}…", "m".repeat(NAME_CAP - 1));
    let truncated_cjk = format!("{}…", "模".repeat(NAME_CAP - 1));
    let hostile = "  \u{202E}ntsync\u{2066}\n\t\x07\x1b[31m\u{0085}ok  ";

    for (label, fmt_fn, expected_path) in CONFIRM_SPECS {
        for loc in UiLocale::ALL {
            // Blank / invisible-only names never leak control or Bidi code points.
            for blank in ["", "   \n\t", "\u{202E}\u{200F}\x00"] {
                let body = fmt_fn(blank, loc);
                assert_clean_single_line(&body);
                assert!(body.contains(expected_path), "{label} missing path");
            }

            // Hostile mixed payload is collapsed and stripped of all Bidi/control chars.
            let clean_body = fmt_fn(hostile, loc);
            assert_clean_single_line(&clean_body);
            assert!(clean_body.contains("ntsync [31m ok"), "{label}: {clean_body}");

            // Exact 64-char name fits untruncated; 65+ chars truncate with trailing ellipsis.
            let exact_body = fmt_fn(&exact_name, loc);
            assert!(exact_body.contains(&exact_name), "{label} exact name missing");
            assert!(!exact_body.contains(&truncated_exact));

            let over_body = fmt_fn(&over_name, loc);
            assert!(over_body.contains(&truncated_exact), "{label} cap missing");
            assert!(!over_body.contains("_extra"));

            let cjk_body = fmt_fn(&over_cjk, loc);
            assert!(cjk_body.contains(&truncated_cjk), "{label} cjk cap missing");
            assert!(!cjk_body.contains(&"模".repeat(NAME_CAP)));
        }
    }

    // Autoload and blacklist dialogs must target distinct drop-in paths for identical input.
    for loc in UiLocale::ALL {
        let al = format_autoload_confirm_body("ntsync", loc);
        let bl = format_blacklist_confirm_body("ntsync", loc);
        assert_ne!(al, bl);
        assert!(!al.contains(MODPROBE_BLACKLIST_STUDIO_PATH));
        assert!(!bl.contains(MODULES_LOAD_STUDIO_PATH));
    }

    // Shell metacharacters stay inert inside localized dialog text (no expansion or stripping).
    for loc in UiLocale::ALL {
        let body = format_autoload_confirm_body("a\"';$(id)", loc);
        assert_clean_single_line(&body);
        assert!(body.contains("a\"';$(id)"));
    }
}

#[test]
fn static_copy_helpers_are_clean_non_empty_and_distinct_per_locale() {
    for (name, copy_fn) in STATIC_COPY_FNS {
        let zh = copy_fn(UiLocale::ZhCn);
        let en = copy_fn(UiLocale::EnUs);
        assert!(!zh.is_empty(), "{name} zh empty");
        assert!(!en.is_empty(), "{name} en empty");
        assert_ne!(zh, en, "{name} zh and en must differ");
        assert_clean_single_line(zh);
        assert_clean_single_line(en);
    }

    for loc in UiLocale::ALL {
        assert!(initial_count_badge(loc).starts_with('0'));
        assert!(initial_visible_badge(loc).starts_with('0'));
        assert!(invalid_module_name_msg(loc).contains("64"));
        assert_ne!(
            protected_module_hint_msg(loc),
            protected_module_blocked_msg(loc)
        );
    }
}

#[test]
fn view_build_copy_passes_strict_single_language_audit() {
    for loc in UiLocale::ALL {
        for (_, copy_fn) in STATIC_COPY_FNS {
            assert_single_language(loc, copy_fn(loc));
        }
        let samples = if loc.is_zh() {
            // Dynamic module names / backend error payloads are user/system content; verify the
            // localized framing copy itself passes strict single-language audit.
            [
                format_autoload_confirm_body("", loc),
                format_blacklist_confirm_body("", loc),
                format_probe_error_msg("读取失败", loc),
                format_probe_error_msg("", loc),
            ]
        } else {
            [
                format_autoload_confirm_body("ntsync", loc),
                format_blacklist_confirm_body("pcspkr", loc),
                format_probe_error_msg("permission denied", loc),
                format_probe_error_msg("", loc),
            ]
        };
        for owned in samples {
            assert_single_language(loc, &owned);
        }
    }
}
