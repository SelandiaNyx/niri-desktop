//! Unit tests for `keybinds_matrix::card` display sanitization, save warning/error formatting,
//! and raw KDL chord/command preservation.

use niridesk_design::{contains_cjk, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::text_sanitize::sanitize_single_line;
use niridesk_sys::{split_command_args, validate_custom_keybind_chord};

use super::sanitize::{
    KEYBIND_ERROR_MAX_CHARS, format_save_error_message, format_save_warnings_message,
    sanitize_keybind_display_text,
};

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-ASCII, non-control Unicode `White_Space` code points (excluding ASCII `' '`).
const ALL_18_NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

type WarningCase = (Option<&'static str>, Option<&'static str>, bool, bool);

fn all_65_c0_c1_controls() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for cp in 0x00u32..=0x1F {
        out.push(char::from_u32(cp).expect("valid C0 scalar"));
    }
    out.push('\u{007F}');
    for cp in 0x80u32..=0x9F {
        out.push(char::from_u32(cp).expect("valid C1 scalar"));
    }
    assert_eq!(out.len(), 65);
    out
}

fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || ALL_17_BIDI_CHARS.contains(&c))
}

#[test]
fn keybind_error_max_chars_constant_is_bounded() {
    const {
        assert!(KEYBIND_ERROR_MAX_CHARS >= 64);
        assert!(KEYBIND_ERROR_MAX_CHARS <= 512);
    }
}

#[test]
fn sanitize_keybind_display_text_collapses_whitespace_strips_bidi_and_trims_ellipsis() {
    let dirty = "  \u{202E}err\x00line\r\n\t\u{2066}next\x1B\u{200F}   \u{061C}end\x7F\u{0085}\u{009B}  ";
    let cleaned = sanitize_keybind_display_text(dirty, 80);
    assert_eq!(cleaned, "errline next end");
    assert!(!has_control_or_bidi(&cleaned));

    // Truncation must trim trailing space immediately before '…' and respect max_chars.
    assert_eq!(sanitize_keybind_display_text("abc defgh", 5), "abc…");
    assert_eq!(sanitize_keybind_display_text("anything", 0), "");
    assert_eq!(sanitize_keybind_display_text("\r\n\t\u{202A}\x07", 20), "");
}

#[test]
fn sanitize_strips_all_17_bidi_chars_individually_and_keeps_safe_neighbors() {
    let mut only_bidi = String::new();
    let mut embedded = String::from("pre");
    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(sanitize_keybind_display_text(&ch.to_string(), 64), "", "U+{:04X}", ch as u32);
        let pair = format!("a{ch}b");
        assert_eq!(sanitize_keybind_display_text(&pair, 64), "ab", "U+{:04X}", ch as u32);
        only_bidi.push(ch);
        embedded.push(ch);
    }
    embedded.push_str("post");

    assert_eq!(sanitize_keybind_display_text(&only_bidi, 64), "");
    assert_eq!(sanitize_keybind_display_text(&embedded, 64), "prepost");

    let safe_neighbors = "\u{061B}\u{200A}\u{2010}中文🦀";
    let cleaned = sanitize_keybind_display_text(safe_neighbors, 64);
    assert_eq!(cleaned, "\u{061B} \u{2010}中文🦀");
    assert!(!has_control_or_bidi(&cleaned));
}

#[test]
fn sanitize_handles_all_65_c0_c1_controls_and_matches_canonical_vt_ff_nel() {
    let controls = all_65_c0_c1_controls();
    for ch in controls {
        let solo = ch.to_string();
        let between = format!("left{ch}right");
        let solo_out = sanitize_keybind_display_text(&solo, 64);
        assert_eq!(solo_out, "", "control U+{:04X} must vanish standalone", ch as u32);

        let between_out = sanitize_keybind_display_text(&between, 64);
        assert!(!has_control_or_bidi(&between_out), "control U+{:04X} leaked", ch as u32);

        if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            assert_eq!(between_out, "left right", "U+{:04X} should collapse to space", ch as u32);
        } else {
            assert_eq!(between_out, "leftright", "U+{:04X} should be stripped", ch as u32);
        }
    }

    // Matches canonical `niridesk_sys::text_sanitize::sanitize_single_line`:
    // VT (\x0B), FF (\x0C), and NEL (\u{0085}) collapse to `' '` before control filtering.
    assert_eq!(sanitize_single_line("tok\x0Bsep\x0Cmid\u{0085}end", 64), "tok sep mid end");
    assert_eq!(
        sanitize_keybind_display_text("tok\x0Bsep\x0Cmid\u{0085}end", 64),
        "tok sep mid end"
    );
}

#[test]
fn sanitize_collapses_all_18_non_control_unicode_whitespace_chars() {
    let mut mixed_only = String::new();
    let mut chain = String::from("a");
    for ws in ALL_18_NON_CONTROL_UNICODE_WS {
        assert!(!ws.is_control(), "U+{:04X} must be non-control", ws as u32);
        assert!(ws.is_whitespace(), "U+{:04X} must be Unicode White_Space", ws as u32);

        assert_eq!(sanitize_keybind_display_text(&ws.to_string(), 64), "");
        assert_eq!(
            sanitize_keybind_display_text(&format!("x{ws}y"), 64),
            "x y",
            "U+{:04X} must collapse to single ASCII space",
            ws as u32
        );
        assert_eq!(
            sanitize_keybind_display_text(&format!("x{ws}{ws} y"), 64),
            "x y",
            "repeated U+{:04X} must collapse with ASCII space",
            ws as u32
        );
        mixed_only.push(ws);
        chain.push(ws);
    }
    chain.push('b');

    assert_eq!(sanitize_keybind_display_text(&mixed_only, 64), "");
    assert_eq!(sanitize_keybind_display_text(&chain, 64), "a b");
}

#[test]
fn sanitize_truncation_handles_exact_fit_tiny_bounds_saturation_and_multibyte_utf8() {
    assert_eq!(sanitize_keybind_display_text("", 10), "");
    assert_eq!(sanitize_keybind_display_text("a", 1), "a");
    assert_eq!(sanitize_keybind_display_text("ab", 1), "…");
    assert_eq!(sanitize_keybind_display_text("   \t\r\n", 1), "");
    assert_eq!(sanitize_keybind_display_text("a b", 2), "a…");

    // Exact fit must never append an ellipsis.
    assert_eq!(sanitize_keybind_display_text("abcdef", 6), "abcdef");
    assert_eq!(sanitize_keybind_display_text("你好世界", 4), "你好世界");
    // Collapsing runs happens before measuring against max_chars.
    assert_eq!(sanitize_keybind_display_text("a    b", 3), "a b");
    // Stripping bidi/control happens before measuring against max_chars.
    assert_eq!(sanitize_keybind_display_text("a\u{202E}\x00b\u{2066}c", 3), "abc");

    // One character over limit truncates and keeps total scalar count <= max_chars.
    assert_eq!(sanitize_keybind_display_text("abcdefg", 6), "abcde…");
    assert_eq!(sanitize_keybind_display_text("你好世界!", 4), "你好世…");
    assert_eq!(sanitize_keybind_display_text("🦀🚀🔥🎯", 3), "🦀🚀…");

    // Trailing space (including collapsed Unicode WS + bidi) before ellipsis is trimmed.
    assert_eq!(sanitize_keybind_display_text("abc def", 5), "abc…");
    assert_eq!(sanitize_keybind_display_text("abc def", 4), "abc…");
    assert_eq!(sanitize_keybind_display_text("abc\u{3000}\u{202E}def", 5), "abc…");

    // Extreme max_chars values must saturate capacity calculation without overflow.
    assert_eq!(sanitize_keybind_display_text("ok", usize::MAX), "ok");
    assert_eq!(sanitize_keybind_display_text("ok", usize::MAX - 1), "ok");
    assert_eq!(sanitize_keybind_display_text("ok", usize::MAX / 4 + 1), "ok");
}

#[test]
fn format_save_feedback_sanitizes_details_and_raw_kdl_inputs_stay_intact() {
    for loc in UiLocale::ALL {
        assert_eq!(format_save_warnings_message(None, None, loc), None);

        let warn_msg = format_save_warnings_message(
            Some("bad\r\n\u{202E}kdl\x07"),
            Some("ipc\t\u{2066}down"),
            loc,
        )
        .expect("non-empty warning expected");
        assert!(!has_control_or_bidi(&warn_msg));
        match loc {
            UiLocale::ZhCn => {
                assert!(warn_msg.contains("解析：bad kdl"));
                assert!(warn_msg.contains("重载：ipc down"));
            }
            UiLocale::EnUs => {
                assert!(warn_msg.contains("parse: bad kdl"));
                assert!(warn_msg.contains("reload: ipc down"));
            }
        }
        let clean_warn = format_save_warnings_message(Some("1"), Some("2"), loc)
            .expect("clean numeric warning expected");
        assert_eq!(validate_single_language_copy(loc, &clean_warn), Ok(()));

        let oversized = format!("{} {}", "x".repeat(KEYBIND_ERROR_MAX_CHARS + 20), "tail");
        let err_msg = format_save_error_message(&oversized, loc);
        assert!(err_msg.contains('…'));
        assert!(!has_control_or_bidi(&err_msg));

        // Base copy with numeric error code remains strictly single-language compliant.
        let clean_err = format_save_error_message("1", loc);
        assert!(clean_err.ends_with("(1)"));
        assert_eq!(validate_single_language_copy(loc, &clean_err), Ok(()));
    }

    // Raw chords/actions passed directly to niridesk-sys remain strictly validated and verbatim.
    assert_eq!(
        validate_custom_keybind_chord("Mod+Shift+T").expect("valid chord"),
        "Mod+Shift+T"
    );
    assert!(validate_custom_keybind_chord("Mod+Shift T").is_err());
    assert_eq!(
        split_command_args("alacritty -e \"tmux new\"").expect("valid quoted command"),
        vec!["alacritty", "-e", "tmux new"]
    );
}

#[test]
fn format_save_warnings_covers_all_option_combinations_and_omits_empty_segments() {
    let cases: [WarningCase; 4] = [
        (None, None, false, false),
        (Some("10"), None, true, false),
        (None, Some("20"), false, true),
        (Some("10"), Some("20"), true, true),
    ];

    for loc in UiLocale::ALL {
        let (base, parse_tag, reload_tag, sep) = match loc {
            UiLocale::ZhCn => (
                "已保存 custom-binds.kdl，但重载或解析出现异常",
                "解析：",
                "重载：",
                "；",
            ),
            UiLocale::EnUs => (
                "Saved custom-binds.kdl, but reload or re-parse failed",
                "parse: ",
                "reload: ",
                "; ",
            ),
        };
        for (p, r, expect_parse, expect_reload) in cases {
            let out = format_save_warnings_message(p, r, loc);
            if !expect_parse && !expect_reload {
                assert_eq!(out, None);
                continue;
            }
            let msg = out.expect("expected Some warning");
            assert_eq!(msg.contains(parse_tag), expect_parse);
            assert_eq!(msg.contains(reload_tag), expect_reload);
            assert_eq!(msg.contains(sep), expect_parse && expect_reload);
            assert_eq!(validate_single_language_copy(loc, &msg), Ok(()));
            match loc {
                UiLocale::ZhCn => assert!(contains_cjk(&msg)),
                UiLocale::EnUs => assert!(!contains_cjk(&msg)),
            }
        }

        // Empty/invisible/VT/FF/NEL-only details omit dangling label segments while keeping base.
        for (p, r) in [
            (Some("\u{202E}\x07"), None),
            (None, Some("   \x00\t")),
            (Some(""), Some("\r\n\u{2066}\x1B")),
            (Some("\x0B\x0C\u{0085}"), Some("\u{00A0}\u{3000}")),
        ] {
            let msg = format_save_warnings_message(p, r, loc)
                .expect("reported warning must keep base message");
            assert_eq!(msg, base);
            assert!(!msg.contains(parse_tag));
            assert!(!msg.contains(reload_tag));
            assert!(!msg.contains("()"));
            assert_eq!(validate_single_language_copy(loc, &msg), Ok(()));
        }

        // Mixed empty + non-empty keeps only the non-empty sanitized segment without a separator.
        let only_reload = format_save_warnings_message(Some("\u{202E}\x07"), Some("99"), loc)
            .expect("expected reload-only warning");
        assert_eq!(only_reload, format!("{base} ({reload_tag}99)"));
        assert!(!only_reload.contains(parse_tag));
        assert!(!only_reload.contains(sep));
        assert_eq!(validate_single_language_copy(loc, &only_reload), Ok(()));

        let only_parse = format_save_warnings_message(Some("88"), Some(" \x07\t"), loc)
            .expect("expected parse-only warning");
        assert_eq!(only_parse, format!("{base} ({parse_tag}88)"));
        assert!(!only_parse.contains(reload_tag));
        assert!(!only_parse.contains(sep));
        assert_eq!(validate_single_language_copy(loc, &only_parse), Ok(()));
    }
}

#[test]
fn format_save_warnings_truncates_parse_and_reload_independently() {
    let long_parse = format!("P{}", "p".repeat(KEYBIND_ERROR_MAX_CHARS + 40));
    let long_reload = format!("R{}", "r".repeat(KEYBIND_ERROR_MAX_CHARS + 40));

    for loc in UiLocale::ALL {
        let msg = format_save_warnings_message(Some(&long_parse), Some(&long_reload), loc)
            .expect("expected combined warning");
        assert!(!has_control_or_bidi(&msg));
        assert_eq!(msg.matches('…').count(), 2);

        let expected_parse_prefix = format!(
            "{}{}",
            match loc {
                UiLocale::ZhCn => "解析：",
                UiLocale::EnUs => "parse: ",
            },
            sanitize_keybind_display_text(&long_parse, KEYBIND_ERROR_MAX_CHARS)
        );
        let expected_reload_prefix = format!(
            "{}{}",
            match loc {
                UiLocale::ZhCn => "重载：",
                UiLocale::EnUs => "reload: ",
            },
            sanitize_keybind_display_text(&long_reload, KEYBIND_ERROR_MAX_CHARS)
        );
        assert!(msg.contains(&expected_parse_prefix));
        assert!(msg.contains(&expected_reload_prefix));
    }
}

#[test]
fn format_save_error_handles_exact_bound_overflow_and_invisible_inputs() {
    let exact = "e".repeat(KEYBIND_ERROR_MAX_CHARS);
    let over = format!("{exact}z");

    for loc in UiLocale::ALL {
        let exact_msg = format_save_error_message(&exact, loc);
        assert!(!exact_msg.contains('…'));
        assert!(exact_msg.ends_with(&format!("({exact})")));

        let over_msg = format_save_error_message(&over, loc);
        assert_eq!(over_msg.matches('…').count(), 1);
        assert!(over_msg.ends_with("…)"));
        assert!(!over_msg.ends_with(" …)"));
        assert!(!has_control_or_bidi(&over_msg));

        let multi = format_save_error_message("bad\r\n\t\u{202E}syntax\x07", loc);
        assert!(multi.ends_with("(bad syntax)"));
        assert!(!has_control_or_bidi(&multi));

        // Empty/control-only errors omit the trailing " ()" detail suffix.
        let expected_base = match loc {
            UiLocale::ZhCn => "Niri 配置校验失败，已拦截写入并保留原有 custom-binds.kdl。",
            UiLocale::EnUs => "Niri config validation failed; custom-binds.kdl left unchanged.",
        };
        for empty_input in ["", "   \r\n\t", "\u{202E}\x00\t", "\x0B\x0C\u{0085}\u{FEFF}"] {
            let msg = format_save_error_message(empty_input, loc);
            assert_eq!(msg, expected_base);
            assert!(!msg.contains(" ()"));
            assert_eq!(validate_single_language_copy(loc, &msg), Ok(()));
        }
    }
}

#[test]
fn raw_kdl_validators_accept_edge_valid_forms_and_reject_hostile_inputs() {
    for valid_chord in [
        "XF86AudioRaiseVolume",
        "Mod+1",
        "Mod+Shift+KP_Enter",
        "Super+Ctrl+Alt+F12",
    ] {
        assert_eq!(
            validate_custom_keybind_chord(valid_chord).expect("expected valid chord"),
            valid_chord
        );
    }

    let oversized_chord = format!("Mod+{}", "A".repeat(200));
    for invalid_chord in [
        "",
        "+Mod",
        "Mod+",
        "Mod++T",
        "Mod+Shift T",
        "Mod+\nT",
        "Mod+\rT",
        "Mod+\x00T",
        "Mod+\u{202E}T",
        "Mod+\u{200B}T",
        "Mod+\u{FEFF}T",
        "Mod+\"T\"",
        "Mod+{T}",
        "Mod+T;",
        "Mod+a/b",
        "Mod+a\\b",
        oversized_chord.as_str(),
    ] {
        assert!(
            validate_custom_keybind_chord(invalid_chord).is_err(),
            "chord should be rejected: {invalid_chord:?}"
        );
    }

    assert_eq!(
        split_command_args("sh -c 'echo hi' \"a\\\"b\\\\c\" \"\"").expect("valid argv"),
        vec!["sh", "-c", "echo hi", "a\"b\\c", ""]
    );
    for invalid_cmd in [
        "",
        "   \t  ",
        "alacritty \"unclosed",
        "alacritty 'unclosed",
        "alacritty \"dangling\\",
        "alacritty\nwhoami",
        "alacritty\rwhoami",
        "alacritty\0whoami",
        "alacritty \u{202E}foo",
        "alacritty \u{2066}foo",
    ] {
        assert!(
            split_command_args(invalid_cmd).is_err(),
            "command should be rejected: {invalid_cmd:?}"
        );
    }
}

#[test]
fn sanitize_keybind_display_text_is_idempotent_across_mixed_unicode() {
    let samples = [
        " \u{202E}按键\u{200B}冲突\r\n\t\x07\u{0085}🦀  end ",
        "\u{FEFF}\u{061C}e\u{0301}\u{200D}x\x1B[31mred\x1B[0m",
        "   \u{00A0}\u{1680}\u{2003}\u{2028}\u{2029}\u{3000}  ",
        "tok\x0Bsep\x0Cmid\u{0085}end\u{202E}tail",
        "a b c d e f g h i j",
    ];
    for sample in samples {
        for max_chars in [0, 1, 2, 4, 8, 32, KEYBIND_ERROR_MAX_CHARS] {
            let once = sanitize_keybind_display_text(sample, max_chars);
            let twice = sanitize_keybind_display_text(&once, max_chars);
            assert_eq!(twice, once, "not idempotent for max={max_chars}: {sample:?}");
            assert!(once.chars().count() <= max_chars, "max={max_chars}: {once:?}");
            assert_eq!(once, once.trim_matches(' '), "outer space leaked: {once:?}");
            assert!(!once.contains("  "), "double space leaked: {once:?}");
            assert!(!has_control_or_bidi(&once), "control/bidi leaked: {once:?}");
        }
    }
}

#[test]
fn format_save_feedback_trims_overcap_cjk_and_emoji_payloads() {
    for unit in ["错", "🦀", "错 "] {
        let payload = unit.repeat(KEYBIND_ERROR_MAX_CHARS + 30);
        let expected_capped = sanitize_keybind_display_text(&payload, KEYBIND_ERROR_MAX_CHARS);
        assert_eq!(expected_capped.chars().count(), KEYBIND_ERROR_MAX_CHARS);
        assert!(expected_capped.ends_with('…'));
        assert!(!expected_capped.ends_with(" …"));

        for loc in UiLocale::ALL {
            let warn = format_save_warnings_message(Some(&payload), Some(&payload), loc)
                .expect("expected warning message");
            assert_eq!(warn.matches(&expected_capped).count(), 2);
            assert!(!has_control_or_bidi(&warn));

            let err = format_save_error_message(&payload, loc);
            assert!(err.ends_with(&format!("({expected_capped})")));
            assert!(!has_control_or_bidi(&err));
        }
    }
}

#[test]
fn raw_kdl_validators_handle_whitespace_and_quote_nesting_edges() {
    for invalid_chord in [
        " Mod+T",
        "Mod+T ",
        "Mod+\tT",
        "Mod+\x0BT",
        "Mod+\x0CT",
        "Mod+\u{0085}T",
        "Mod+\u{00A0}T",
        "Mod+\u{3000}T",
    ] {
        assert!(
            validate_custom_keybind_chord(invalid_chord).is_err(),
            "chord should be rejected: {invalid_chord:?}"
        );
    }

    assert_eq!(
        split_command_args("alacritty\t-e\t'echo \"hi\"' \"it's\"").expect("valid quoted argv"),
        vec!["alacritty", "-e", "echo \"hi\"", "it's"]
    );
    for invalid_cmd in [
        "alacritty \x07bell",
        "alacritty \x1B[31mred",
        "alacritty \u{200B}zwsp",
        "alacritty \u{FEFF}bom",
    ] {
        assert!(
            split_command_args(invalid_cmd).is_err(),
            "command should be rejected: {invalid_cmd:?}"
        );
    }
}
