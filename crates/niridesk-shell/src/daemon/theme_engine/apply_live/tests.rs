//! Pure-Rust unit tests for `apply_live::hydrate_and_resolve` numeric and error-token sanitizers.

use niridesk_design::{MAX_FONT_SCALE, MAX_OPACITY_OVERRIDE, MIN_FONT_SCALE, MIN_OPACITY_OVERRIDE};
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

use super::hydrate_and_resolve::{
    sanitize_font_scale, sanitize_mono_size, sanitize_opacity_override, sanitize_theme_err_token,
};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

#[test]
fn sanitize_opacity_override_clamps_preserves_explicit_defaults_and_rejects_non_finite() {
    assert_eq!(sanitize_opacity_override(None), None);
    for bad in [f32::NAN, -f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(sanitize_opacity_override(Some(bad)), None);
    }

    for low in [
        f32::MIN,
        -1.0,
        -0.0,
        0.0,
        f32::MIN_POSITIVE,
        0.20,
        MIN_OPACITY_OVERRIDE - 0.001,
        MIN_OPACITY_OVERRIDE,
    ] {
        assert_eq!(
            sanitize_opacity_override(Some(low)),
            Some(MIN_OPACITY_OVERRIDE),
            "low input {low:?}"
        );
    }

    for high in [
        MAX_OPACITY_OVERRIDE,
        MAX_OPACITY_OVERRIDE + 0.001,
        1.40,
        f32::MAX,
    ] {
        assert_eq!(
            sanitize_opacity_override(Some(high)),
            Some(MAX_OPACITY_OVERRIDE),
            "high input {high:?}"
        );
    }

    // Explicit `Some(true)` semantics must preserve legacy default values (0.95 / 1.0)
    // as well as normal interior overrides.
    for kept in [0.70, 0.82, 0.90, 0.95, 0.952, 0.998, 1.0] {
        let once = sanitize_opacity_override(Some(kept));
        assert_eq!(once, Some(kept));
        assert_eq!(sanitize_opacity_override(once), once, "not idempotent for {kept}");
    }
}

#[test]
fn sanitize_font_scale_clamps_finite_values_and_sanitizes_fallback() {
    // Explicit finite values clamp to MIN_FONT_SCALE..=MAX_FONT_SCALE regardless of fallback.
    let cases = [
        (Some(f32::MIN), 1.2, MIN_FONT_SCALE),
        (Some(-2.0), 1.2, MIN_FONT_SCALE),
        (Some(-0.0), 1.2, MIN_FONT_SCALE),
        (Some(f32::MIN_POSITIVE), 1.2, MIN_FONT_SCALE),
        (Some(0.50), 1.0, MIN_FONT_SCALE),
        (Some(MIN_FONT_SCALE - 1e-4), 1.0, MIN_FONT_SCALE),
        (Some(MIN_FONT_SCALE), 1.2, MIN_FONT_SCALE),
        (Some(1.10), 1.0, 1.10),
        (Some(MAX_FONT_SCALE), 0.9, MAX_FONT_SCALE),
        (Some(MAX_FONT_SCALE + 1e-4), 1.0, MAX_FONT_SCALE),
        (Some(1.90), 1.0, MAX_FONT_SCALE),
        (Some(f32::MAX), 0.9, MAX_FONT_SCALE),
    ];
    for (input, fallback, expected) in cases {
        assert_eq!(
            sanitize_font_scale(input, fallback),
            expected,
            "input={input:?}, fallback={fallback:?}"
        );
    }

    // Missing or non-finite input falls back to clamped fallback, or 1.0 if fallback is non-finite.
    let bad_inputs = [None, Some(f32::NAN), Some(-f32::NAN), Some(f32::INFINITY), Some(f32::NEG_INFINITY)];
    for bad in bad_inputs {
        assert_eq!(sanitize_font_scale(bad, 1.15), 1.15);
        assert_eq!(sanitize_font_scale(bad, MIN_FONT_SCALE), MIN_FONT_SCALE);
        assert_eq!(sanitize_font_scale(bad, MAX_FONT_SCALE), MAX_FONT_SCALE);
        assert_eq!(sanitize_font_scale(bad, 0.50), MIN_FONT_SCALE);
        assert_eq!(sanitize_font_scale(bad, -0.0), MIN_FONT_SCALE);
        assert_eq!(sanitize_font_scale(bad, 2.50), MAX_FONT_SCALE);
        assert_eq!(sanitize_font_scale(bad, f32::NAN), 1.0);
        assert_eq!(sanitize_font_scale(bad, -f32::NAN), 1.0);
        assert_eq!(sanitize_font_scale(bad, f32::INFINITY), 1.0);
        assert_eq!(sanitize_font_scale(bad, f32::NEG_INFINITY), 1.0);
    }
}

#[test]
fn sanitize_mono_size_validates_range_default_deadzone_and_finiteness() {
    for bad in [
        f64::NAN,
        -f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::MIN,
        -10.0,
        -0.0,
        0.0,
        5.9,
        5.9999,
        32.0001,
        32.1,
        f64::MAX,
    ] {
        assert_eq!(sanitize_mono_size(bad), None, "expected None for {bad:?}");
    }

    // Dead-zone around default 11.5 (`(raw - 11.5).abs() > 0.05`).
    for ignored in [11.46, 11.48, 11.5, 11.52, 11.54] {
        assert_eq!(sanitize_mono_size(ignored), None, "expected deadzone for {ignored}");
    }
    // In binary64, both |11.45 - 11.5| and |11.55 - 11.5| equal ~0.05000000000000071 > 0.05,
    // so both endpoints sit just outside the dead-zone and are preserved symmetrically.
    assert_eq!(sanitize_mono_size(11.45), Some(11.45_f64 as f32));
    assert_eq!(sanitize_mono_size(11.55), Some(11.55_f64 as f32));

    for valid in [6.0, 6.001, 8.0, 10.5, 11.44, 11.56, 12.0, 13.0, 14.0, 16.0, 24.0, 32.0] {
        let out = sanitize_mono_size(valid);
        assert_eq!(out, Some(valid as f32), "expected Some for {valid}");
        assert!(out.is_some_and(f32::is_finite));
    }
}

#[test]
fn sanitize_theme_err_token_strips_all_17_bidi_and_control_chars() {
    for ch in ALL_17_BIDI {
        assert!(is_bidi_or_invisible_format(ch));
        assert_eq!(sanitize_theme_err_token(&ch.to_string()), "");
        assert_eq!(sanitize_theme_err_token(&format!("a{ch}b")), "ab");
    }

    let only_junk = format!(
        "  \0\x01\x07\x08\x0B\x0C\x1B\x7F\u{0080}\u{009B}\u{009F}\u{0085}\u{00A0}\u{2003}\u{3000}\r\n\t{}  ",
        ALL_17_BIDI.iter().collect::<String>()
    );
    assert_eq!(sanitize_theme_err_token(&only_junk), "");

    let dirty = "  bad\u{202E}\u{2066}\u{200E}\u{200F}\u{061C}\0\x07\x1B\u{0085}\r\n\t   preset\u{2069}\u{202C}  ";
    assert_eq!(sanitize_theme_err_token(dirty), "bad preset");

    // Non-ASCII Unicode whitespace and CR/LF/TAB collapse to a single ASCII space.
    assert_eq!(
        sanitize_theme_err_token("  alpha\u{00A0}\u{2003}\r\n\t\u{3000}beta  "),
        "alpha beta"
    );

    // Note: Unlike `niridesk_sys::text_sanitize::sanitize_single_line`, `sanitize_theme_err_token`
    // checks `is_control()` before `is_whitespace()` for VT (\x0B), FF (\x0C), and NEL (\u{0085}),
    // so those three control-whitespace chars drop without acting as word separators.
    assert_eq!(sanitize_theme_err_token("bad\x0Bpreset"), "badpreset");
    assert_eq!(sanitize_theme_err_token("bad\x0Cpreset"), "badpreset");
    assert_eq!(sanitize_theme_err_token("bad\u{0085}preset"), "badpreset");

    // ESC is stripped while printable ANSI CSI tail remains untouched.
    assert_eq!(sanitize_theme_err_token("\x1B[31mred\x1B[0m"), "[31mred[0m");

    // ZWJ is stripped cleanly (canonical 17 invisible format chars).
    assert_eq!(sanitize_theme_err_token("dark\u{200D}mode"), "darkmode");
}

#[test]
fn sanitize_theme_err_token_handles_utf8_and_exact_64_char_boundaries() {
    let exact_64 = "a".repeat(64);
    assert_eq!(sanitize_theme_err_token(&format!("  {exact_64}   ")), exact_64);
    assert_eq!(
        sanitize_theme_err_token(&format!("{exact_64}\u{202E}\x07\r\n\t   ")),
        exact_64
    );

    // 64 chars followed by whitespace and another visible char must truncate to 63 + '…'.
    let exact_64_then_more = format!("{exact_64}   z");
    assert_eq!(
        sanitize_theme_err_token(&exact_64_then_more),
        format!("{}…", "a".repeat(63))
    );

    let over_64 = "b".repeat(80);
    let capped = sanitize_theme_err_token(&over_64);
    assert_eq!(capped.chars().count(), 64);
    assert_eq!(capped, format!("{}…", "b".repeat(63)));

    // Trailing space before the ellipsis slot must be trimmed.
    let space_before_cap = format!("{} bc", "c".repeat(62));
    assert_eq!(
        sanitize_theme_err_token(&space_before_cap),
        format!("{}…", "c".repeat(62))
    );

    let multi_space_before_cap = format!("{}   ab", "d".repeat(62));
    assert_eq!(
        sanitize_theme_err_token(&multi_space_before_cap),
        format!("{}…", "d".repeat(62))
    );

    // 63 chars + space + next char hits truncation while flushing pending_space.
    let pending_space_at_64 = format!("{} b", "e".repeat(63));
    assert_eq!(
        sanitize_theme_err_token(&pending_space_at_64),
        format!("{}…", "e".repeat(63))
    );

    // Collapsed spaces that keep exact length at 64 must not truncate.
    let collapsed_exact_64 = format!("{}   y   z", "f".repeat(60));
    assert_eq!(collapsed_exact_64.chars().count(), 68);
    assert_eq!(
        sanitize_theme_err_token(&collapsed_exact_64),
        format!("{} y z", "f".repeat(60))
    );
    assert_eq!(sanitize_theme_err_token(&collapsed_exact_64).chars().count(), 64);

    // 62 chars + ' ' + 'y' + ' ' + 'z': 63rd char is space, 64th is 'y', ' z' overflows and trims space.
    let trim_space_with_pending = format!("{} y z", "g".repeat(62));
    assert_eq!(
        sanitize_theme_err_token(&trim_space_with_pending),
        format!("{}…", "g".repeat(62))
    );

    // 61 chars + " a b" -> take(63) keeps " a" without trailing space.
    let keep_word_at_63 = format!("{} a b", "h".repeat(61));
    assert_eq!(
        sanitize_theme_err_token(&keep_word_at_63),
        format!("{} a…", "h".repeat(61))
    );

    // Multi-byte UTF-8 CJK and emoji count by Unicode scalar values, never splitting bytes.
    let exact_64_cjk = "中".repeat(64);
    assert_eq!(sanitize_theme_err_token(&exact_64_cjk), exact_64_cjk);
    assert_eq!(
        sanitize_theme_err_token(&"中".repeat(65)),
        format!("{}…", "中".repeat(63))
    );
    assert_eq!(
        sanitize_theme_err_token(&"🦀".repeat(65)),
        format!("{}…", "🦀".repeat(63))
    );
}

#[test]
fn sanitize_theme_err_token_satisfies_safety_and_idempotence_invariants() {
    let samples = [
        "",
        "   ",
        "tokyo-night",
        "  bad\u{202E}preset\x07\n\tname  ",
        "颜色\u{2066}预设\u{2069}错误\x1B[31m!",
        &format!("{}   {}   {}", "x".repeat(30), "y".repeat(30), "z".repeat(30)),
        &"α\u{200B}β\x00".repeat(40),
    ];
    for raw in samples {
        let out = sanitize_theme_err_token(raw);
        assert!(out.chars().count() <= 64, "exceeded cap for {raw:?}: {out:?}");
        assert!(!out.starts_with(' ') && !out.ends_with(' '));
        assert!(!out.contains("  "), "uncollapsed spaces in {out:?}");
        assert!(!out.ends_with(" …"), "untrimmed space before ellipsis in {out:?}");
        for ch in out.chars() {
            assert!(!ch.is_control(), "leaked control {ch:?} in {out:?}");
            assert!(!is_bidi_or_invisible_format(ch), "leaked bidi {ch:?} in {out:?}");
        }
        assert_eq!(sanitize_theme_err_token(&out), out, "not idempotent for {raw:?}");
    }
}
