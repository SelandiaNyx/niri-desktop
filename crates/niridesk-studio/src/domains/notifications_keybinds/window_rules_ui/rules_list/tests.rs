//! Unit tests for `window_rules_ui::rules_list` Bidi display sanitization, error formatting,
//! ratio clamping, and pure badge-pipeline safety.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    MAX_WINDOW_RULE_COLUMN_PROPORTION, MAX_WINDOW_RULE_OPACITY, MIN_WINDOW_RULE_COLUMN_PROPORTION,
    MIN_WINDOW_RULE_OPACITY,
};

use super::super::templates_helpers::{
    format_opacity_badge, format_width_badge, format_workspace_badge,
};
use super::actions::{
    DEFAULT_EDIT_OPACITY_RATIO, DEFAULT_EDIT_WIDTH_RATIO, resolve_ratio_editor_state,
};
use super::weak_editor::{
    MAX_RULE_ERROR_DISPLAY_CHARS, clamp_rule_ratio, clamp_rule_ratio_f32, format_error_with_detail,
    resolve_rule_display_title, sanitize_rule_display_text,
};
use crate::domains::sanitize::is_bidi_or_invisible_format;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

#[test]
fn rule_display_text_sanitizes_bidi_and_control_chars() {
    let dirty = "  Firefox\u{202E}\u{0000}\n\tBrowser\r\u{0085}\u{2066}   Rule\x07\u{061C}  ";
    assert_eq!(sanitize_rule_display_text(dirty, 96), "Firefox Browser Rule");

    // Strip all 17 canonical Bidi/zero-width/BOM format chars and collapse VT/FF/NEL as spaces.
    let all_17 = concat!(
        "X\u{061C}",
        "\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}",
        "\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}",
        "\u{2060}",
        "\u{2066}\u{2067}\u{2068}\u{2069}",
        "\u{FEFF}Y\x0BZ\x0CW\u{0085}Q",
    );
    assert_eq!(sanitize_rule_display_text(all_17, 96), "XY Z W Q");

    // Trailing whitespace before cap is trimmed and non-whitespace controls do not add spaces.
    assert_eq!(sanitize_rule_display_text("alpha\t\x07beta", 6), "alpha");
    assert_eq!(sanitize_rule_display_text("a\u{00A0}\u{0085}b", 16), "a b");
    assert_eq!(sanitize_rule_display_text("abc", 0), "");

    let long: String = "r".repeat(120);
    assert_eq!(sanitize_rule_display_text(&long, 48).chars().count(), 48);

    // Control/Bidi/ZWSP/BOM-only names fall back to sanitized app_id_regex.
    assert_eq!(
        resolve_rule_display_title(" \u{202E}\u{200B}\u{FEFF}\x07 ", "^firefox$", 96),
        "^firefox$"
    );
    assert_eq!(
        resolve_rule_display_title("Browser", "^firefox$", 96),
        "Browser"
    );

    // Error detail formatter strips controls/Bidi and omits empty parentheses.
    assert_eq!(
        format_error_with_detail("Reload failed", " \u{202E}\n\tbad\x07token\u{200B} "),
        "Reload failed (badtoken)"
    );
    assert_eq!(
        format_error_with_detail("Reload failed", "bad\x0btoken"),
        "Reload failed (bad token)"
    );
    assert_eq!(
        format_error_with_detail("Reload failed", "\u{200B}\u{FEFF}\x00"),
        "Reload failed"
    );
}

#[test]
fn sanitize_rule_display_text_handles_empty_invisible_and_all_controls() {
    assert_eq!(sanitize_rule_display_text("", 96), "");
    assert_eq!(sanitize_rule_display_text("   \r\n\t\x0B\x0C\u{0085}\u{00A0}\u{3000}", 96), "");

    let mut only_noise = String::new();
    for ch in ALL_17_BIDI_CHARS {
        only_noise.push(ch);
    }
    for byte in 0x00_u8..=0x1F {
        only_noise.push(char::from(byte));
    }
    only_noise.push('\x7F');
    for cp in 0x0080_u32..=0x009F {
        if let Some(ch) = char::from_u32(cp) {
            only_noise.push(ch);
        }
    }
    assert_eq!(sanitize_rule_display_text(&only_noise, 200), "");
}

#[test]
fn sanitize_rule_display_text_collapses_unicode_ws_without_fusing_or_doubling() {
    // Invisible Bidi/ZWSP between spaces must not emit duplicate ASCII spaces.
    assert_eq!(
        sanitize_rule_display_text("a \u{200B} \u{202E} b", 32),
        "a b"
    );
    // Invisible char adjacent to a single space still keeps one separator.
    assert_eq!(sanitize_rule_display_text("a\u{200B} b", 32), "a b");
    assert_eq!(sanitize_rule_display_text("a \u{200B}b", 32), "a b");
    // CRLF and mixed Unicode whitespace collapse into single ASCII spaces.
    assert_eq!(
        sanitize_rule_display_text(
            "one\r\ntwo\u{1680}three\u{200A}four\u{2028}five\u{2029}six\u{202F}seven\u{205F}eight\u{3000}nine",
            96
        ),
        "one two three four five six seven eight nine"
    );
    // Non-whitespace controls inside a word drop cleanly without injecting spaces.
    assert_eq!(sanitize_rule_display_text("foo\x00\x07\x1B\x7Fbar", 32), "foobar");
    // Leading whitespace/controls/Bidi must not consume `max_chars`.
    assert_eq!(sanitize_rule_display_text("   \u{202E}\x07alpha", 5), "alpha");
    assert_eq!(sanitize_rule_display_text("\n\t\u{FEFF}\x07alpha", 3), "alp");
}

#[test]
fn sanitize_rule_display_text_caps_unicode_scalars_and_preserves_regex_chars() {
    // Multi-byte CJK and 4-byte emoji truncate cleanly on scalar boundaries.
    assert_eq!(sanitize_rule_display_text("中文规则测试标题", 4), "中文规则");
    assert_eq!(sanitize_rule_display_text("🚀🎯🔒🛡", 2), "🚀🎯");
    assert_eq!(sanitize_rule_display_text("🚀🎯", 1), "🚀");
    assert_eq!(sanitize_rule_display_text("🚀🎯", 0), "");

    // Trailing space right at `max_chars` boundary is trimmed.
    assert_eq!(sanitize_rule_display_text("ab cd", 3), "ab");
    assert_eq!(sanitize_rule_display_text("ab cd", 4), "ab c");
    assert_eq!(sanitize_rule_display_text("a   b", 3), "a b");

    // Regex metacharacters and non-bidi Unicode letters/punctuation stay intact.
    let regex = r"^(org\.keepassxc\.[A-Za-z0-9]+|app[1-3]{1,2})?$";
    assert_eq!(sanitize_rule_display_text(regex, 128), regex);
    assert_eq!(
        sanitize_rule_display_text("a\u{061B}b\u{2010}c", 32),
        "a\u{061B}b\u{2010}c"
    );
}

#[test]
fn sanitize_rule_display_text_is_idempotent_across_production_caps() {
    let samples = [
        "",
        "   ",
        "\u{202E}Firefox\r\n\tBrowser\x07\u{200B}   ",
        "中文\u{200D}测试\u{0085}规则🚀\x1B[31mred",
        "a   b   c   d   e",
    ];
    for sample in samples {
        for cap in [0, 1, 5, 16, 48, 96, 128, MAX_RULE_ERROR_DISPLAY_CHARS] {
            let once = sanitize_rule_display_text(sample, cap);
            let twice = sanitize_rule_display_text(&once, cap);
            assert_eq!(once, twice, "not idempotent for cap={cap}: {sample:?}");
            assert!(once.chars().count() <= cap);
            assert!(!once.starts_with(' ') && !once.ends_with(' '));
            assert!(once.chars().all(|c| !is_bidi_or_invisible_format(c)));
            assert!(once.chars().all(|c| !c.is_control()));
        }
    }
}

#[test]
fn resolve_rule_display_title_covers_all_fallback_and_cap_branches() {
    assert_eq!(resolve_rule_display_title("", "", 96), "");
    assert_eq!(
        resolve_rule_display_title("\u{202E}\x00\n", "\u{200B}\t\x07", 96),
        ""
    );
    assert_eq!(
        resolve_rule_display_title("", "  ^foo\u{202E}\nbar$  ", 96),
        "^foo bar$"
    );
    assert_eq!(
        resolve_rule_display_title("   ", "abcdefghij", 5),
        "abcde"
    );
    assert_eq!(resolve_rule_display_title("abcdef", "xyz", 3), "abc");
    assert_eq!(resolve_rule_display_title("abc", "xyz", 0), "");
    assert_eq!(
        resolve_rule_display_title("  \u{061B}App\u{2010}Rule  ", "^fallback$", 96),
        "\u{061B}App\u{2010}Rule"
    );
}

#[test]
fn format_error_with_detail_truncates_and_sanitizes_at_exact_cap() {
    assert_eq!(MAX_RULE_ERROR_DISPLAY_CHARS, 200);

    // Overlong ASCII detail is capped at exactly 200 scalar chars.
    let long_ascii = "e".repeat(260);
    let formatted = format_error_with_detail("Save failed", &long_ascii);
    assert_eq!(formatted, format!("Save failed ({})", "e".repeat(200)));

    // Trailing space landing at char index 199 is trimmed cleanly inside parentheses.
    let mut boundary_ws = "a".repeat(199);
    boundary_ws.push_str(" trailing");
    assert_eq!(
        format_error_with_detail("Save failed", &boundary_ws),
        format!("Save failed ({})", "a".repeat(199))
    );

    // Multi-byte UTF-8 detail truncates safely at 200 Unicode scalars.
    let long_cjk = "错".repeat(250);
    assert_eq!(
        format_error_with_detail("保存失败", &long_cjk),
        format!("保存失败 ({})", "错".repeat(200))
    );

    // Empty / whitespace / Bidi / control-only details omit parentheses entirely.
    for empty_detail in ["", "   \r\n\t  ", "\u{202E}\u{200B}\u{FEFF}\x00\x07\x7F"] {
        assert_eq!(format_error_with_detail("Save failed", empty_detail), "Save failed");
    }

    // CRLF and tabs collapse to single spaces inside parentheses.
    assert_eq!(
        format_error_with_detail("Save failed", "line1\r\n\tline2\x0c\u{0085}line3"),
        "Save failed (line1 line2 line3)"
    );
    // Empty base still preserves current contract cleanly.
    assert_eq!(format_error_with_detail("", "\u{200B}"), "");
    assert_eq!(format_error_with_detail("", "bad"), " (bad)");
}

#[test]
fn clamp_rule_ratio_guards_non_finite_and_out_of_range_values() {
    assert!((clamp_rule_ratio(f32::NAN, 0.20, 1.0) - 0.20).abs() < 1e-6);
    assert!((clamp_rule_ratio(f32::INFINITY, 0.20, 1.0) - 0.20).abs() < 1e-6);
    assert!((clamp_rule_ratio(f32::NEG_INFINITY, 0.20, 1.0) - 0.20).abs() < 1e-6);
    assert!((clamp_rule_ratio(-2.0, 0.20, 1.0) - 0.20).abs() < 1e-6);
    assert!((clamp_rule_ratio(2.5, 0.20, 1.0) - 1.0).abs() < 1e-6);
    assert!((clamp_rule_ratio(0.85, 0.20, 1.0) - 0.85).abs() < 1e-6);
    assert!((clamp_rule_ratio_f32(f32::NAN, 0.20, 1.0) - 0.20).abs() < 1e-6);
    // Inverted or non-finite bounds with min > 1.0 must never panic (`safe_max >= safe_min`).
    assert!((clamp_rule_ratio_f32(1.5, 2.0, 1.0) - 2.0).abs() < 1e-6);
    assert!((clamp_rule_ratio_f32(1.5, 2.0, f32::NAN) - 2.0).abs() < 1e-6);
    assert!((clamp_rule_ratio(f32::NAN, f32::NAN, f32::NAN) - 0.20).abs() < 1e-6);
    assert!((clamp_rule_ratio(0.5, f32::INFINITY, 0.1) - 0.5).abs() < 1e-6);
}

#[test]
fn clamp_rule_ratio_matrix_is_finite_widening_consistent_and_monotonic() {
    let values = [
        f32::NAN,
        -f32::NAN,
        f32::from_bits(0x7fc0_0001),
        f32::from_bits(0xffc0_0042),
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MIN,
        f32::MAX,
        f32::MIN_POSITIVE,
        -f32::MIN_POSITIVE,
        f32::from_bits(1),
        -0.0,
        0.0,
        -2.0,
        0.1999,
        0.2,
        0.5,
        0.9999,
        1.0,
        1.0001,
        100.0,
    ];
    let bounds = [
        (MIN_WINDOW_RULE_OPACITY, MAX_WINDOW_RULE_OPACITY),
        (
            MIN_WINDOW_RULE_COLUMN_PROPORTION,
            MAX_WINDOW_RULE_COLUMN_PROPORTION,
        ),
        (0.5, 0.5),
        (-2.0, -0.5),
        (2.0, 1.0),
        (0.8, 0.4),
        (f32::NAN, f32::NAN),
        (f32::NAN, 0.5),
        (0.3, f32::NAN),
        (0.3, f32::INFINITY),
        (0.3, f32::NEG_INFINITY),
        (f32::NEG_INFINITY, -1.0),
        (f32::INFINITY, 0.1),
    ];

    for (lo, hi) in bounds {
        for v in values {
            let r32 = clamp_rule_ratio_f32(v, lo, hi);
            let r64 = clamp_rule_ratio(v, lo, hi);
            assert!(
                r32.is_finite() && r64.is_finite(),
                "non-finite output for val={v}, bounds=({lo}, {hi})"
            );
            assert_eq!(
                r64.to_bits(),
                f64::from(r32).to_bits(),
                "widening mismatch for val={v}, bounds=({lo}, {hi})"
            );
        }
    }

    // Specific bound semantics: equal, negative, and negative-max fallbacks.
    assert_eq!(clamp_rule_ratio_f32(0.1, 0.5, 0.5), 0.5);
    assert_eq!(clamp_rule_ratio_f32(f32::NAN, -5.0, -1.0), -5.0);
    assert_eq!(clamp_rule_ratio_f32(f32::NAN, -1.0, f32::NAN), -1.0);
    assert_eq!(clamp_rule_ratio_f32(0.5, f32::NEG_INFINITY, 0.1), 0.5);

    // Monotonicity across production opacity range.
    let mut prev = clamp_rule_ratio_f32(-1.0, MIN_WINDOW_RULE_OPACITY, MAX_WINDOW_RULE_OPACITY);
    for pct in 0..=120 {
        let cur = clamp_rule_ratio_f32(
            pct as f32 / 100.0,
            MIN_WINDOW_RULE_OPACITY,
            MAX_WINDOW_RULE_OPACITY,
        );
        assert!(cur >= prev, "non-monotonic clamp at pct={pct}");
        prev = cur;
    }
}

#[test]
fn row_build_pure_badge_pipeline_handles_hostile_ratios_and_workspaces() {
    for loc in UiLocale::ALL {
        for (raw, expected_pct) in [
            (f32::NAN, 20),
            (f32::NEG_INFINITY, 20),
            (f32::INFINITY, 20),
            (-5.0, 20),
            (0.87, 87),
            (5.0, 100),
        ] {
            let safe_op =
                clamp_rule_ratio_f32(raw, MIN_WINDOW_RULE_OPACITY, MAX_WINDOW_RULE_OPACITY);
            let op_badge = format_opacity_badge(safe_op, loc);
            assert!(op_badge.contains(&format!("{expected_pct}%")), "{op_badge}");
            assert_eq!(validate_single_language_copy(loc, &op_badge), Ok(()));

            let safe_wp = clamp_rule_ratio_f32(
                raw,
                MIN_WINDOW_RULE_COLUMN_PROPORTION,
                MAX_WINDOW_RULE_COLUMN_PROPORTION,
            );
            let wp_badge = format_width_badge(safe_wp, loc);
            assert!(wp_badge.contains(&format!("{expected_pct}%")), "{wp_badge}");
            assert_eq!(validate_single_language_copy(loc, &wp_badge), Ok(()));
        }

        // Invisible-only workspace resolves empty so `row_build` omits the badge.
        assert_eq!(
            sanitize_rule_display_text(" \u{202E}\u{200B}\x07\n ", 48),
            ""
        );
        let ws_clean = sanitize_rule_display_text("  \u{202E}work\n2\x07  ", 48);
        assert_eq!(ws_clean, "work 2");
        let ws_badge = format_workspace_badge(&ws_clean, loc);
        assert!(ws_badge.contains("work 2"));
        assert!(ws_badge.chars().all(|c| !is_bidi_or_invisible_format(c) && !c.is_control()));
    }
}

#[test]
fn resolve_ratio_editor_state_resets_defaults_when_none_and_clamps_some() {
    let (active_op, val_op, txt_op) = resolve_ratio_editor_state(
        None,
        MIN_WINDOW_RULE_OPACITY,
        MAX_WINDOW_RULE_OPACITY,
        DEFAULT_EDIT_OPACITY_RATIO,
    );
    assert!(!active_op);
    assert!((val_op - 0.90).abs() < 1e-6);
    assert_eq!(txt_op, "0.90");

    let (active_wp, val_wp, txt_wp) = resolve_ratio_editor_state(
        None,
        MIN_WINDOW_RULE_COLUMN_PROPORTION,
        MAX_WINDOW_RULE_COLUMN_PROPORTION,
        DEFAULT_EDIT_WIDTH_RATIO,
    );
    assert!(!active_wp);
    assert!((val_wp - 0.50).abs() < 1e-6);
    assert_eq!(txt_wp, "0.50");

    let (active_some, val_some, txt_some) = resolve_ratio_editor_state(
        Some(0.73),
        MIN_WINDOW_RULE_OPACITY,
        MAX_WINDOW_RULE_OPACITY,
        DEFAULT_EDIT_OPACITY_RATIO,
    );
    assert!(active_some);
    assert!((val_some - 0.73).abs() < 1e-6);
    assert_eq!(txt_some, "0.73");

    let (active_nan, val_nan, txt_nan) = resolve_ratio_editor_state(
        Some(f32::NAN),
        MIN_WINDOW_RULE_OPACITY,
        MAX_WINDOW_RULE_OPACITY,
        DEFAULT_EDIT_OPACITY_RATIO,
    );
    assert!(active_nan);
    assert!((val_nan - f64::from(MIN_WINDOW_RULE_OPACITY)).abs() < 1e-6);
    assert_eq!(txt_nan, format!("{MIN_WINDOW_RULE_OPACITY:.2}"));
}
