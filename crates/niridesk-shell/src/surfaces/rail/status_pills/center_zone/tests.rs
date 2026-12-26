//! Focused unit tests for `rail::status_pills::center_zone`.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

use super::{format_cast_pill_label_and_tooltip, sanitize_center_text};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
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
    assert_eq!(sanitize_center_text("…\u{FFFD}\u{2010}中🦀", 16), "…\u{FFFD}\u{2010}中🦀");
}

#[test]
fn sanitize_center_text_respects_char_boundaries_and_trailing_space_trim() {
    assert_eq!(sanitize_center_text("", 0), "");
    assert_eq!(sanitize_center_text("", 10), "");
    assert_eq!(sanitize_center_text("   \t\r\n  ", 10), "");
    assert_eq!(sanitize_center_text("abc", 0), "");
    assert_eq!(sanitize_center_text("甲乙丙", 0), "");
    assert_eq!(sanitize_center_text("🦀", 0), "");

    // Word separator occupies a char slot before trailing-space pop trims it.
    assert_eq!(sanitize_center_text("ab cd", 2), "ab");
    assert_eq!(sanitize_center_text("ab cd", 3), "ab");
    assert_eq!(sanitize_center_text("ab cd", 4), "ab c");
    assert_eq!(sanitize_center_text("a ", 1), "a");
    assert_eq!(sanitize_center_text("a b", 1), "a");
    assert_eq!(sanitize_center_text("a b", 2), "a");
    assert_eq!(sanitize_center_text("a b", 3), "a b");
    assert_eq!(sanitize_center_text("ab   ", 5), "ab");

    // Multi-byte UTF-8 scalars (2/3/4 bytes) are bounded by scalar count, never byte index.
    assert_eq!(sanitize_center_text("🎵🎧🎸🎹", 2), "🎵🎧");
    assert_eq!(sanitize_center_text("é\u{200B}你🦀x", 3), "é你🦀");
    assert_eq!(sanitize_center_text(" \u{200B}🦀 ", 1), "🦀");
    assert_eq!(sanitize_center_text("甲乙丙丁", 4), "甲乙丙丁");

    let mut huge = "a\u{202E}".repeat(20_000);
    huge.push_str(&" b\t\n".repeat(10_000));
    for cap in [3, 32, 96, 128] {
        let out = sanitize_center_text(&huge, cap);
        assert!(out.chars().count() <= cap, "cap {cap}");
        assert!(!out.starts_with(' ') && !out.ends_with(' '), "cap {cap}: {out:?}");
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
    let counts = [0, 1, 2, 8, 9, 10, 42, 999, usize::MAX];
    for count in counts {
        let count_str = count.to_string();
        let expected_vertical = count.min(9).to_string();
        let expected_tip_prefix = format!("{count} ");

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for is_dynamic in [false, true] {
                let (v_lbl, v_tip) =
                    format_cast_pill_label_and_tooltip(count, is_dynamic, false, loc);
                assert_eq!(v_lbl, expected_vertical, "vertical label count={count}");
                assert!(v_tip.starts_with(&expected_tip_prefix), "{v_tip}");
                assert_eq!(validate_single_language_copy(loc, &v_lbl), Ok(()), "{v_lbl}");
                assert_eq!(validate_single_language_copy(loc, &v_tip), Ok(()), "{v_tip}");

                let (h_lbl, h_tip) =
                    format_cast_pill_label_and_tooltip(count, is_dynamic, true, loc);
                assert!(h_lbl.contains(&count_str), "{h_lbl}");
                assert_eq!(h_tip, v_tip, "tooltip must not depend on orientation");
                assert_eq!(validate_single_language_copy(loc, &h_lbl), Ok(()), "{h_lbl}");
                assert_eq!(validate_single_language_copy(loc, &h_tip), Ok(()), "{h_tip}");

                for text in [&v_lbl, &v_tip, &h_lbl, &h_tip] {
                    assert!(!text.is_empty());
                    assert!(
                        text.chars()
                            .all(|c| !c.is_control() && !is_bidi_or_invisible_format(c)),
                        "unsafe char in {text:?}"
                    );
                }
            }
        }
    }
}
