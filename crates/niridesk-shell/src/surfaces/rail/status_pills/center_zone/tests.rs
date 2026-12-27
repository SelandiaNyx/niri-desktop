//! Focused unit tests for `rail::status_pills::center_zone`.
//!
//! Pure CPU-only tests (zero GTK display, zero env mutation, zero host paths) verifying Bidi
//! stripping, C0/C1 control filtering, Unicode whitespace collapsing, scalar-boundary capping,
//! and single-language cast pill formatting invariants.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

use super::{format_cast_pill_label_and_tooltip, sanitize_center_text};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// All 18 non-control Unicode `White_Space` codepoints (excluding the 6 ASCII whitespace chars
/// and U+0085 NEL, which is also a C1 control). Together with those 7, `char::is_whitespace`
/// covers exactly 25 Unicode scalar values.
const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

#[test]
fn sanitize_center_text_strips_bidi_controls_and_caps_length() {
    assert_eq!(
        sanitize_center_text("  Track\u{202E}\u{0007}\t  Title  ", 32),
        "Track Title"
    );
    assert_eq!(sanitize_center_text("甲乙丙丁戊己", 3), "甲乙丙");
    assert_eq!(sanitize_center_text("\u{2066}\u{2069}\n", 8), "");
}

#[test]
fn all_17_bidi_constant_matches_full_unicode_scan() {
    let mut found = Vec::new();
    for ch in '\u{0000}'..=char::MAX {
        if is_bidi_or_invisible_format(ch) {
            found.push(ch);
        }
    }
    assert_eq!(
        found.as_slice(),
        &ALL_17_BIDI,
        "is_bidi_or_invisible_format set drifted from ALL_17_BIDI"
    );
}

#[test]
fn sanitize_center_text_strips_all_17_bidi_and_invisible_format_chars() {
    for ch in ALL_17_BIDI {
        let wrapped = format!("a{ch}b");
        assert_eq!(sanitize_center_text(&wrapped, 8), "ab", "wrapped {ch:?}");

        let only = ch.to_string();
        assert_eq!(sanitize_center_text(&only, 8), "", "only {ch:?}");

        let padded = format!(" {ch}a{ch} ");
        assert_eq!(sanitize_center_text(&padded, 8), "a", "padded {ch:?}");

        // Stripping an invisible char between spaces must keep `prev_ws` true so runs stay collapsed.
        let between_ws = format!("a {ch} b");
        assert_eq!(sanitize_center_text(&between_ws, 8), "a b", "ws {ch:?}");

        // Trailing whitespace followed only by invisible Bidi chars must still trim cleanly.
        let trailing = format!("a {ch}");
        assert_eq!(sanitize_center_text(&trailing, 8), "a", "trailing {ch:?}");
    }

    // Bidi format chars are skipped before counting toward `max_chars`.
    assert_eq!(sanitize_center_text("a\u{202E}b\u{2066}c", 2), "ab");
    assert_eq!(sanitize_center_text("\u{FEFF}\u{200B}🎵\u{202E}🎧", 1), "🎵");
}

#[test]
fn sanitize_center_text_handles_c0_c1_controls_and_unicode_whitespace() {
    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut count = 0_usize;
    for ch in controls {
        count += 1;
        let wrapped = format!("a{ch}b");
        let expected = if matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        ) {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(sanitize_center_text(&wrapped, 8), expected, "{ch:?}");
    }
    assert_eq!(count, 65);

    assert_eq!(
        sanitize_center_text("\u{00A0}\u{2003}alpha\u{2028}beta\u{2029}\u{3000}gamma\u{00A0}", 32),
        "alpha beta gamma"
    );
    assert_eq!(
        sanitize_center_text("a\x1b\x00\u{202E}b\r\n\tc", 32),
        "ab c"
    );
    assert_eq!(sanitize_center_text("\x07\t\x1bfoo", 16), "foo");
    assert_eq!(
        sanitize_center_text("…\u{FFFD}\u{2010}中🦀", 16),
        "…\u{FFFD}\u{2010}中🦀"
    );
}

#[test]
fn sanitize_center_text_collapses_all_25_unicode_whitespace_chars() {
    let all_ws: Vec<char> = ('\u{0000}'..=char::MAX)
        .filter(|c| c.is_whitespace())
        .collect();
    assert_eq!(all_ws.len(), 25, "expected 25 Unicode White_Space scalars");

    let non_ctrl: Vec<char> = all_ws.iter().copied().filter(|c| !c.is_control()).collect();
    let expected_non_ctrl: Vec<char> = [' '].into_iter().chain(NON_CONTROL_UNICODE_WS_18).collect();
    assert_eq!(non_ctrl, expected_non_ctrl);

    for ws in all_ws {
        assert_eq!(
            sanitize_center_text(&ws.to_string(), 8),
            "",
            "standalone ws {ws:?}"
        );
        assert_eq!(
            sanitize_center_text(&format!("a{ws}b"), 8),
            "a b",
            "between words ws {ws:?}"
        );
        assert_eq!(
            sanitize_center_text(
                &format!("{ws}\u{202E}\x07{ws}x{ws}\u{0000}\u{2066}{ws}y{ws}"),
                8
            ),
            "x y",
            "mixed run ws {ws:?}"
        );
        assert_eq!(
            sanitize_center_text(&format!("{ws}{ws}z{ws}{ws}"), 1),
            "z",
            "cap 1 ws {ws:?}"
        );
    }
}

#[test]
fn sanitize_center_text_preserves_combining_marks_rtl_text_and_strips_zwj() {
    // Combining acute accent counts as its own scalar (2 scalars total for "e\u{0301}").
    assert_eq!(sanitize_center_text("e\u{0301}", 2), "e\u{0301}");
    assert_eq!(sanitize_center_text("e\u{0301}", 1), "e");

    // Plain RTL text (without Bidi override controls) is preserved verbatim.
    assert_eq!(sanitize_center_text("مرحبا  \tبالعالم", 32), "مرحبا بالعالم");
    assert_eq!(sanitize_center_text("שלום\u{202E} עולם", 32), "שלום עולם");

    // ZWJ (`\u{200D}`) is in `ALL_17_BIDI` and is stripped while base emoji scalars remain.
    assert_eq!(sanitize_center_text("👨\u{200D}👩\u{200D}👧", 8), "👨👩👧");
    assert_eq!(sanitize_center_text("👨\u{200D}👩\u{200D}👧", 2), "👨👩");
}

#[test]
fn sanitize_center_text_respects_char_boundaries_and_trailing_space_trim() {
    assert_eq!(sanitize_center_text("", 0), "");
    assert_eq!(sanitize_center_text("", 10), "");
    assert_eq!(sanitize_center_text("   \t\r\n  ", 10), "");
    assert_eq!(sanitize_center_text("abc", 0), "");
    assert_eq!(sanitize_center_text("甲乙丙", 0), "");
    assert_eq!(sanitize_center_text("🦀", 0), "");
    assert_eq!(sanitize_center_text("a\u{202E}\x07b", usize::MAX), "ab");
    assert_eq!(sanitize_center_text(" \u{200B}\u{00A0} ", usize::MAX), "");

    // Word separator occupies a char slot before trailing-space pop trims it.
    assert_eq!(sanitize_center_text("ab cd", 2), "ab");
    assert_eq!(sanitize_center_text("ab cd", 3), "ab");
    assert_eq!(sanitize_center_text("ab cd", 4), "ab c");
    assert_eq!(sanitize_center_text("a b c", 1), "a");
    assert_eq!(sanitize_center_text("a b c", 2), "a");
    assert_eq!(sanitize_center_text("a b c", 3), "a b");
    assert_eq!(sanitize_center_text("a b c", 4), "a b");
    assert_eq!(sanitize_center_text("a b c", 5), "a b c");
    assert_eq!(sanitize_center_text("a ", 1), "a");
    assert_eq!(sanitize_center_text("a\t\u{0007}\u{200B}", 4), "a");
    assert_eq!(sanitize_center_text("ab   ", 5), "ab");

    // Multi-byte UTF-8 scalars (2/3/4 bytes) are bounded by scalar count, never byte index.
    assert_eq!(sanitize_center_text("🎵🎧🎸🎹", 2), "🎵🎧");
    assert_eq!(sanitize_center_text("é\u{200B}你🦀x", 3), "é你🦀");
    assert_eq!(sanitize_center_text(" \u{200B}🦀 ", 1), "🦀");
    assert_eq!(sanitize_center_text("甲乙丙丁", 4), "甲乙丙丁");

    let mut huge = "a\u{202E}".repeat(20_000);
    huge.push_str(&" b\t\n".repeat(10_000));
    for cap in [0, 1, 2, 3, 4, 32, 96, 128] {
        let out = sanitize_center_text(&huge, cap);
        assert!(out.chars().count() <= cap, "cap {cap}");
        assert!(
            !out.starts_with(' ') && !out.ends_with(' '),
            "cap {cap}: {out:?}"
        );
        assert!(!out.contains("  "), "cap {cap}: {out:?}");
        assert!(
            out.chars()
                .all(|c| !c.is_control() && !is_bidi_or_invisible_format(c)),
            "cap {cap}"
        );
        assert_eq!(sanitize_center_text(&out, cap), out, "idempotent cap {cap}");
    }
}

#[test]
fn sanitize_center_text_matches_sync_callsite_budgets() {
    // Mirrors exact limits in `sync.rs`: vertical capsule (3), horizontal capsule (32),
    // MPRIS artist (64), MPRIS title (96), and custom capsule tooltip (128).
    let adversarial = "\u{FEFF}\u{202E}\x1b\u{0085}🎵\u{3000}Alpha\u{0000}\u{200B}Beta\u{2028}Gamma\u{009F} "
        .repeat(12);
    for cap in [3, 32, 64, 96, 128] {
        let out = sanitize_center_text(&adversarial, cap);
        assert!(!out.is_empty(), "cap {cap} should retain visible content");
        assert!(out.chars().count() <= cap, "cap {cap} exceeded");
        assert!(!out.starts_with(' ') && !out.ends_with(' '), "cap {cap}");
        assert!(!out.contains("  "), "cap {cap}");
        assert!(
            out.chars()
                .all(|c| !c.is_control() && !is_bidi_or_invisible_format(c)),
            "cap {cap} leaked unsafe char"
        );
        assert_eq!(sanitize_center_text(&out, cap), out, "cap {cap} idempotent");
    }
}

#[test]
fn cast_pill_labels_and_tooltips_pass_single_language_audit() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for is_dynamic in [false, true] {
            for horizontal in [false, true] {
                let (lbl, tip) = format_cast_pill_label_and_tooltip(2, is_dynamic, horizontal, loc);
                assert_eq!(validate_single_language_copy(loc, &lbl), Ok(()), "{lbl}");
                assert_eq!(validate_single_language_copy(loc, &tip), Ok(()), "{tip}");
            }
        }
    }
}

#[test]
fn cast_pill_dynamic_and_fixed_exact_labels_and_tooltips() {
    assert_eq!(
        format_cast_pill_label_and_tooltip(1, true, true, UiLocale::ZhCn),
        (
            "动态投屏 1".to_string(),
            "1 路活跃投屏（含动态目标）· 点击管理或切换目标".to_string(),
        )
    );
    assert_eq!(
        format_cast_pill_label_and_tooltip(3, false, true, UiLocale::ZhCn),
        (
            "投屏 3".to_string(),
            "3 路活跃投屏（固定目标）· 点击查看或停止".to_string(),
        )
    );
    assert_eq!(
        format_cast_pill_label_and_tooltip(1, true, true, UiLocale::EnUs),
        (
            "DYN 1".to_string(),
            "1 active cast(s) (dynamic) · Click to switch target".to_string(),
        )
    );
    assert_eq!(
        format_cast_pill_label_and_tooltip(3, false, true, UiLocale::EnUs),
        (
            "CAST 3".to_string(),
            "3 active cast(s) (fixed) · Click to inspect or stop".to_string(),
        )
    );
}

#[test]
fn cast_pill_vertical_clamps_label_but_preserves_tooltip_count_and_locale_purity() {
    let counts = [0, 1, 2, 8, 9, 10, 42, 99, 999, 1000, usize::MAX];
    for count in counts {
        let count_str = count.to_string();
        let expected_vertical = count.min(9).to_string();
        let expected_tip_prefix = format!("{count} ");

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for is_dynamic in [false, true] {
                let (v_lbl, v_tip) =
                    format_cast_pill_label_and_tooltip(count, is_dynamic, false, loc);
                assert_eq!(v_lbl, expected_vertical, "vertical label count={count}");
                assert_eq!(v_lbl.len(), 1, "vertical label must be single ASCII digit");
                assert!(v_lbl.as_bytes()[0].is_ascii_digit(), "{v_lbl:?}");
                assert!(v_tip.starts_with(&expected_tip_prefix), "{v_tip}");
                assert_eq!(validate_single_language_copy(loc, &v_lbl), Ok(()), "{v_lbl}");
                assert_eq!(validate_single_language_copy(loc, &v_tip), Ok(()), "{v_tip}");

                let (h_lbl, h_tip) =
                    format_cast_pill_label_and_tooltip(count, is_dynamic, true, loc);
                assert!(h_lbl.ends_with(&count_str), "{h_lbl}");
                assert_eq!(h_tip, v_tip, "tooltip must not depend on orientation");
                assert_eq!(validate_single_language_copy(loc, &h_lbl), Ok(()), "{h_lbl}");
                assert_eq!(validate_single_language_copy(loc, &h_tip), Ok(()), "{h_tip}");

                for text in [&v_lbl, &v_tip, &h_lbl, &h_tip] {
                    assert!(!text.is_empty());
                    assert_eq!(text.trim(), *text, "unexpected edge whitespace in {text:?}");
                    assert!(!text.contains("  "), "double space in {text:?}");
                    assert!(
                        text.chars()
                            .all(|c| !c.is_control() && !is_bidi_or_invisible_format(c)),
                        "unsafe char in {text:?}"
                    );
                    assert_eq!(sanitize_center_text(text, 128), *text);
                }
            }
        }
    }
}

#[test]
fn sanitize_center_text_zero_cap_and_del_always_clean() {
    for ch in ALL_17_BIDI {
        assert_eq!(sanitize_center_text(&format!("x{ch}y"), 0), "", "{ch:?}");
    }
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        assert_eq!(sanitize_center_text(&format!("x{ch}y"), 0), "", "{ch:?}");
    }
    for ws in NON_CONTROL_UNICODE_WS_18 {
        assert_eq!(sanitize_center_text(&format!("x{ws}y"), 0), "", "{ws:?}");
    }

    // DEL (U+007F) is C0-adjacent control: stripped standalone, between words keeps collapsed space.
    assert_eq!(sanitize_center_text("\u{007F}", 8), "");
    assert_eq!(sanitize_center_text("a\u{007F}b", 8), "ab");
    assert_eq!(sanitize_center_text("a \u{007F} b", 8), "a b");
    assert_eq!(sanitize_center_text("a\u{007F}\u{007F} ", 8), "a");
}

#[test]
fn sanitize_center_text_handles_ansi_csi_variation_selectors_and_space_at_cap() {
    // ESC (0x1B) is stripped as a C0 control while printable CSI parameter bytes remain intact.
    assert_eq!(
        sanitize_center_text("\x1b[31mRed\x1b[0m", 32),
        "[31mRed[0m"
    );
    // Soft hyphen (U+00AD) and variation selector (U+FE0F) are not in control/Bidi sets.
    assert_eq!(sanitize_center_text("a\u{00AD}b", 8), "a\u{00AD}b");
    assert_eq!(sanitize_center_text("❤\u{FE0F}", 8), "❤\u{FE0F}");
    assert_eq!(sanitize_center_text("❤\u{FE0F}", 1), "❤");
    // Lone combining mark stays intact and counts as 1 scalar.
    assert_eq!(sanitize_center_text("\u{0301}", 1), "\u{0301}");
    assert_eq!(sanitize_center_text("\u{0301}", 0), "");

    // Multi-byte scalar immediately after a word separator at exact cap boundary.
    assert_eq!(sanitize_center_text("a 🦀", 1), "a");
    assert_eq!(sanitize_center_text("a 🦀", 2), "a");
    assert_eq!(sanitize_center_text("a 🦀", 3), "a 🦀");
    assert_eq!(sanitize_center_text("a\u{2003}\u{200B}b", 2), "a");
    assert_eq!(sanitize_center_text("a\u{2003}\u{200B}b", 3), "a b");
    assert_eq!(
        sanitize_center_text("\x00\u{FEFF}\u{3000}🦀\u{009F}\u{202E} ", 1),
        "🦀"
    );
}

#[test]
fn sanitize_center_text_cap_sweep_is_idempotent_and_bounded() {
    let sample = "\u{2066}\x1b[1m甲\u{200D}乙\u{0085}\u{202F}a\u{007F}b\u{00A0}🎵\u{0301}\u{FEFF}";
    for cap in 0..=16 {
        let out = sanitize_center_text(sample, cap);
        assert!(out.chars().count() <= cap, "cap {cap}: {out:?}");
        assert!(!out.starts_with(' ') && !out.ends_with(' '), "cap {cap}");
        assert!(!out.contains("  "), "cap {cap}");
        assert!(
            out.chars()
                .all(|c| !c.is_control() && !is_bidi_or_invisible_format(c)),
            "cap {cap}"
        );
        assert_eq!(sanitize_center_text(&out, cap), out, "idempotent cap {cap}");
    }
}

#[test]
fn cast_pill_zero_count_formats_cleanly_without_panicking() {
    // NOTE: Callers normally hide the cast pill when count == 0; this confirms the pure formatter
    // still produces clean, single-language, non-empty output if ever invoked with 0.
    assert_eq!(
        format_cast_pill_label_and_tooltip(0, false, false, UiLocale::ZhCn).0,
        "0"
    );
    assert_eq!(
        format_cast_pill_label_and_tooltip(0, false, true, UiLocale::ZhCn).0,
        "投屏 0"
    );
    assert_eq!(
        format_cast_pill_label_and_tooltip(0, true, true, UiLocale::EnUs).0,
        "DYN 0"
    );
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for is_dynamic in [false, true] {
            for horizontal in [false, true] {
                let (lbl, tip) = format_cast_pill_label_and_tooltip(0, is_dynamic, horizontal, loc);
                assert_eq!(validate_single_language_copy(loc, &lbl), Ok(()), "{lbl}");
                assert_eq!(validate_single_language_copy(loc, &tip), Ok(()), "{tip}");
            }
        }
    }
}

#[test]
fn sanitize_center_text_all_65_controls_edge_positions_and_tight_caps() {
    let controls: Vec<char> = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect();
    assert_eq!(controls.len(), 65);

    for ch in controls {
        let is_ws = matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        );
        assert_eq!(sanitize_center_text(&ch.to_string(), 8), "", "solo U+{:04X}", ch as u32);
        assert_eq!(sanitize_center_text(&format!("{ch}x{ch}"), 8), "x", "pad U+{:04X}", ch as u32);
        assert_eq!(sanitize_center_text(&format!("{ch}x{ch}"), 1), "x", "cap1 U+{:04X}", ch as u32);
        assert_eq!(sanitize_center_text(&format!("a {ch} b"), 8), "a b", "ws U+{:04X}", ch as u32);
        assert_eq!(
            sanitize_center_text(&format!("a{ch}b"), 2),
            if is_ws { "a" } else { "ab" },
            "cap2 U+{:04X}",
            ch as u32
        );
        assert_eq!(
            sanitize_center_text(&format!("a{ch}b"), 3),
            if is_ws { "a b" } else { "ab" },
            "cap3 U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn sanitize_center_text_18_non_control_unicode_ws_exhaustive_positions() {
    assert_eq!(NON_CONTROL_UNICODE_WS_18.len(), 18);
    for ch in NON_CONTROL_UNICODE_WS_18 {
        assert!(!ch.is_control() && !ch.is_ascii() && ch.is_whitespace());
        assert_eq!(sanitize_center_text(&ch.to_string(), 8), "", "solo U+{:04X}", ch as u32);
        assert_eq!(sanitize_center_text(&format!("{ch}a{ch}"), 8), "a", "pad U+{:04X}", ch as u32);
        assert_eq!(
            sanitize_center_text(&format!("{ch}{ch}a{ch}{ch}b{ch}{ch}"), 8),
            "a b",
            "runs U+{:04X}",
            ch as u32
        );
        // Hard-truncation contract (no ellipsis, unlike `sanitize_polkit_text`).
        assert_eq!(sanitize_center_text(&format!("a{ch}b"), 1), "a", "cap1 U+{:04X}", ch as u32);
        assert_eq!(sanitize_center_text(&format!("a{ch}b"), 2), "a", "cap2 U+{:04X}", ch as u32);
        assert_eq!(sanitize_center_text(&format!("a{ch}b"), 3), "a b", "cap3 U+{:04X}", ch as u32);
    }
}

#[test]
fn sanitize_center_text_hard_truncates_without_ellipsis_and_handles_extreme_caps() {
    // Unlike `sanitize_polkit_text` (which appends '…'), `sanitize_center_text` hard-cuts.
    assert_eq!(sanitize_center_text("abcdef", 5), "abcde");
    assert_eq!(sanitize_center_text("你好世界", 3), "你好世");
    assert_eq!(sanitize_center_text("🦀é你", 2), "🦀é");
    assert_eq!(sanitize_center_text("hello world", 6), "hello");
    assert!(!sanitize_center_text("abcdef", 3).contains('…'));

    for cap in [usize::MAX - 1, usize::MAX] {
        assert_eq!(sanitize_center_text("  Track\u{202E}\x07Title  ", cap), "TrackTitle");
        assert_eq!(sanitize_center_text("a\u{3000}\u{0085}b", cap), "a b");
    }

    // Combined 17 Bidi + 65 controls + 18 non-control WS-only payload collapses to empty.
    let mut noise = String::new();
    noise.extend(ALL_17_BIDI);
    noise.extend('\u{0000}'..='\u{001F}');
    noise.push('\u{007F}');
    noise.extend('\u{0080}'..='\u{009F}');
    noise.extend(NON_CONTROL_UNICODE_WS_18);
    assert_eq!(sanitize_center_text(&noise, 128), "");
    assert_eq!(sanitize_center_text(&noise, 1), "");
    assert_eq!(sanitize_center_text(&noise, 0), "");
}

#[test]
fn cast_pill_copy_diverges_across_locales_and_modes_and_notes_mpris_quirk() {
    for count in [1, 2, 9, 10, 42] {
        for is_dynamic in [false, true] {
            let (zh_h, zh_tip) = format_cast_pill_label_and_tooltip(count, is_dynamic, true, UiLocale::ZhCn);
            let (en_h, en_tip) = format_cast_pill_label_and_tooltip(count, is_dynamic, true, UiLocale::EnUs);
            assert_ne!(zh_h, en_h, "horizontal label must differ by locale");
            assert_ne!(zh_tip, en_tip, "tooltip must differ by locale");
            assert!(!zh_tip.contains("...") && !en_tip.contains("..."));
        }

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let (dyn_lbl, dyn_tip) = format_cast_pill_label_and_tooltip(count, true, true, loc);
            let (fix_lbl, fix_tip) = format_cast_pill_label_and_tooltip(count, false, true, loc);
            assert_ne!(dyn_lbl, fix_lbl, "dynamic vs fixed label must differ for {loc:?}");
            assert_ne!(dyn_tip, fix_tip, "dynamic vs fixed tooltip must differ for {loc:?}");
        }
    }

    // Fixed: `center_zone/sync.rs` `format_mpris_summary` omits the leading `" — "` separator
    // when title and player_identity sanitize to empty while artist is non-empty.
}

#[test]
fn format_mpris_summary_handles_empty_title_or_artist_without_dangling_dash() {
    use super::sync::format_mpris_summary;

    assert_eq!(format_mpris_summary("Track", "Artist"), "Track — Artist");
    assert_eq!(format_mpris_summary("Track", ""), "Track");
    // When both title and player_identity sanitize to empty while artist is non-empty,
    // emit artist alone with no leading " — ".
    assert_eq!(format_mpris_summary("", "Artist"), "Artist");
    assert_eq!(format_mpris_summary("", ""), "");
}
