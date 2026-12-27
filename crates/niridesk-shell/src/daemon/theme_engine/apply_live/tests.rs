//! Pure-Rust unit tests for `apply_live::hydrate_and_resolve` numeric and error-token sanitizers.
//!
//! Covers finite/non-finite float boundaries, subnormals, signed zero, NaN payloads, dead-zone
//! symmetry, canonical 17 Bidi/invisible format chars, all 65 C0+C1 control chars, all 18
//! non-ASCII non-control Unicode whitespace chars, exact 64-scalar truncation boundaries, UTF-8
//! multi-byte & combining scalar handling, and safety/idempotence invariants.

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

/// All 18 non-ASCII, non-control Unicode `White_Space` characters.
const ALL_18_NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_control_chars() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for code in 0x00_u32..=0x1F {
        out.push(char::from_u32(code).expect("valid C0 scalar"));
    }
    out.push('\u{007F}');
    for code in 0x80_u32..=0x9F {
        out.push(char::from_u32(code).expect("valid C1 scalar"));
    }
    out
}

#[test]
fn sanitize_opacity_override_clamps_preserves_explicit_defaults_and_rejects_non_finite() {
    assert_eq!(sanitize_opacity_override(None), None);
    for bad in [
        f32::NAN,
        -f32::NAN,
        f32::from_bits(0x7fc0_0001),
        f32::from_bits(0xffc0_0001),
        f32::INFINITY,
        f32::NEG_INFINITY,
    ] {
        assert_eq!(sanitize_opacity_override(Some(bad)), None, "bad={bad:?}");
    }

    let subnormal_pos = f32::from_bits(1);
    let subnormal_neg = f32::from_bits(0x8000_0001);
    for low in [
        f32::MIN,
        -1.0,
        -f32::MIN_POSITIVE,
        subnormal_neg,
        -0.0,
        0.0,
        subnormal_pos,
        f32::MIN_POSITIVE,
        0.20,
        MIN_OPACITY_OVERRIDE - 0.001,
        MIN_OPACITY_OVERRIDE - 1e-6,
        MIN_OPACITY_OVERRIDE,
    ] {
        let out = sanitize_opacity_override(Some(low));
        assert_eq!(out, Some(MIN_OPACITY_OVERRIDE), "low input {low:?}");
        assert!(out.is_some_and(f32::is_sign_positive));
    }

    for high in [
        MAX_OPACITY_OVERRIDE,
        MAX_OPACITY_OVERRIDE + 1e-6,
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
    let subnormal_pos = f32::from_bits(1);
    let subnormal_neg = f32::from_bits(0x8000_0001);
    // Explicit finite values clamp to MIN_FONT_SCALE..=MAX_FONT_SCALE regardless of fallback.
    let cases = [
        (Some(f32::MIN), 1.2, MIN_FONT_SCALE),
        (Some(-2.0), 1.2, MIN_FONT_SCALE),
        (Some(subnormal_neg), 1.2, MIN_FONT_SCALE),
        (Some(-0.0), 1.2, MIN_FONT_SCALE),
        (Some(0.0), 1.2, MIN_FONT_SCALE),
        (Some(subnormal_pos), 1.2, MIN_FONT_SCALE),
        (Some(f32::MIN_POSITIVE), 1.2, MIN_FONT_SCALE),
        (Some(0.50), 1.0, MIN_FONT_SCALE),
        (Some(MIN_FONT_SCALE - 1e-4), 1.0, MIN_FONT_SCALE),
        (Some(MIN_FONT_SCALE - 1e-6), 1.0, MIN_FONT_SCALE),
        (Some(MIN_FONT_SCALE), 1.2, MIN_FONT_SCALE),
        (Some(1.10), 1.0, 1.10),
        (Some(MAX_FONT_SCALE), 0.9, MAX_FONT_SCALE),
        (Some(MAX_FONT_SCALE + 1e-6), 1.0, MAX_FONT_SCALE),
        (Some(MAX_FONT_SCALE + 1e-4), 1.0, MAX_FONT_SCALE),
        (Some(1.90), 1.0, MAX_FONT_SCALE),
        (Some(f32::MAX), 0.9, MAX_FONT_SCALE),
    ];
    for (input, fallback, expected) in cases {
        let out = sanitize_font_scale(input, fallback);
        assert_eq!(out, expected, "input={input:?}, fallback={fallback:?}");
        assert!(out.is_sign_positive());
        assert_eq!(sanitize_font_scale(Some(out), 1.0), out, "not idempotent for {out}");
    }

    // Missing or non-finite input falls back to clamped fallback, or 1.0 if fallback is non-finite.
    let bad_inputs = [
        None,
        Some(f32::NAN),
        Some(-f32::NAN),
        Some(f32::from_bits(0x7fc0_0001)),
        Some(f32::INFINITY),
        Some(f32::NEG_INFINITY),
    ];
    for bad in bad_inputs {
        assert_eq!(sanitize_font_scale(bad, 1.15), 1.15);
        assert_eq!(sanitize_font_scale(bad, MIN_FONT_SCALE), MIN_FONT_SCALE);
        assert_eq!(sanitize_font_scale(bad, MAX_FONT_SCALE), MAX_FONT_SCALE);
        assert_eq!(sanitize_font_scale(bad, 0.50), MIN_FONT_SCALE);
        let from_neg_zero = sanitize_font_scale(bad, -0.0);
        assert_eq!(from_neg_zero, MIN_FONT_SCALE);
        assert!(from_neg_zero.is_sign_positive());
        assert_eq!(sanitize_font_scale(bad, 2.50), MAX_FONT_SCALE);
        assert_eq!(sanitize_font_scale(bad, f32::NAN), 1.0);
        assert_eq!(sanitize_font_scale(bad, -f32::NAN), 1.0);
        assert_eq!(sanitize_font_scale(bad, f32::from_bits(0xffc0_0001)), 1.0);
        assert_eq!(sanitize_font_scale(bad, f32::INFINITY), 1.0);
        assert_eq!(sanitize_font_scale(bad, f32::NEG_INFINITY), 1.0);
    }
}

#[test]
fn sanitize_mono_size_validates_range_default_deadzone_and_finiteness() {
    let subnormal_pos = f64::from_bits(1);
    for bad in [
        f64::NAN,
        -f64::NAN,
        f64::from_bits(0x7ff8_0000_0000_0001),
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::MIN,
        -10.0,
        -0.0,
        0.0,
        subnormal_pos,
        f64::MIN_POSITIVE,
        5.9,
        5.9999,
        6.0 - 1e-12,
        32.0 + 1e-12,
        32.0001,
        32.1,
        f64::MAX,
    ] {
        assert_eq!(sanitize_mono_size(bad), None, "expected None for {bad:?}");
    }

    // Dead-zone around default 11.5 (`(raw - 11.5).abs() > 0.05`).
    for ignored in [11.4501, 11.46, 11.48, 11.5, 11.52, 11.54, 11.5499] {
        assert_eq!(sanitize_mono_size(ignored), None, "expected deadzone for {ignored}");
    }
    // In binary64, both |11.45 - 11.5| and |11.55 - 11.5| equal ~0.05000000000000071 > 0.05,
    // so both endpoints sit just outside the dead-zone and are preserved symmetrically.
    assert_eq!(sanitize_mono_size(11.45), Some(11.45_f64 as f32));
    assert_eq!(sanitize_mono_size(11.55), Some(11.55_f64 as f32));
    assert_eq!(sanitize_mono_size(11.4499), Some(11.4499_f64 as f32));
    assert_eq!(sanitize_mono_size(11.5501), Some(11.5501_f64 as f32));

    for valid in [6.0, 6.001, 8.0, 10.5, 11.44, 11.56, 12.0, 13.0, 14.0, 16.0, 24.0, 32.0] {
        let out = sanitize_mono_size(valid);
        assert_eq!(out, Some(valid as f32), "expected Some for {valid}");
        assert!(out.is_some_and(|v| v.is_finite() && (6.0..=32.0).contains(&v)));
    }
}

#[test]
fn sanitize_theme_err_token_strips_all_17_bidi_and_neighbors_stay_intact() {
    for ch in ALL_17_BIDI {
        assert!(is_bidi_or_invisible_format(ch));
        assert_eq!(sanitize_theme_err_token(&ch.to_string()), "");
        assert_eq!(sanitize_theme_err_token(&format!("a{ch}b")), "ab");
        assert_eq!(sanitize_theme_err_token(&format!("{ch}ab{ch}")), "ab");
    }

    // Neighboring non-Bidi printable/non-whitespace scalars must not be falsely stripped.
    for neighbor in ['\u{061B}', '\u{061D}', '\u{2010}', '\u{2061}', '\u{2065}', '\u{206A}', '\u{FEFE}'] {
        assert!(!is_bidi_or_invisible_format(neighbor), "unexpected bidi hit {neighbor:?}");
        let tok = format!("a{neighbor}b");
        assert_eq!(sanitize_theme_err_token(&tok), tok);
    }

    let only_bidi: String = ALL_17_BIDI.iter().collect();
    assert_eq!(sanitize_theme_err_token(&only_bidi), "");
}

#[test]
fn sanitize_theme_err_token_handles_all_65_c0_c1_controls_exhaustively() {
    let controls = all_65_control_chars();
    assert_eq!(controls.len(), 65);

    for ch in controls {
        assert!(ch.is_control(), "expected control for U+{:04X}", ch as u32);
        assert_eq!(sanitize_theme_err_token(&ch.to_string()), "", "U+{:04X}", ch as u32);
        let between = sanitize_theme_err_token(&format!("bad{ch}preset"));
        let expected = match ch {
            c if c.is_whitespace() => "bad preset",
            '\u{009B}' => "badreset",
            '\u{009D}' => "bad",
            _ => "badpreset",
        };
        assert_eq!(between, expected, "U+{:04X}", ch as u32);
    }

    // 7-bit and 8-bit C1 ANSI CSI sequences are stripped completely.
    assert_eq!(sanitize_theme_err_token("\x1B[31mred\x1B[0m"), "red");
    assert_eq!(sanitize_theme_err_token("\u{009B}1;32mgreen\u{009B}0m"), "green");
    assert_eq!(sanitize_theme_err_token("\x1B[0 qcursor"), "cursor");
    assert_eq!(sanitize_theme_err_token("\x1B[31"), "");
    assert_eq!(sanitize_theme_err_token("\x1B[31\x1B[0mok"), "ok");
    assert_eq!(sanitize_theme_err_token("a\x1B[31\nb"), "a b");
    assert_eq!(sanitize_theme_err_token(&format!("\x1B[31m{}", "a".repeat(64))), "a".repeat(64));
}

#[test]
fn sanitize_theme_err_token_collapses_all_18_non_control_unicode_whitespace() {
    assert_eq!(ALL_18_NON_CONTROL_UNICODE_WS.len(), 18);

    for ch in ALL_18_NON_CONTROL_UNICODE_WS {
        assert!(ch.is_whitespace() && !ch.is_control(), "U+{:04X}", ch as u32);
        assert_eq!(sanitize_theme_err_token(&ch.to_string()), "", "U+{:04X}", ch as u32);
        assert_eq!(sanitize_theme_err_token(&format!("alpha{ch}beta")), "alpha beta", "U+{:04X}", ch as u32);
        assert_eq!(
            sanitize_theme_err_token(&format!("{ch} {ch}alpha{ch}\u{200B} {ch}beta{ch} ")),
            "alpha beta",
            "U+{:04X}",
            ch as u32
        );
    }

    let all_ws: String = ALL_18_NON_CONTROL_UNICODE_WS.iter().collect();
    assert_eq!(sanitize_theme_err_token(&all_ws), "");
    assert_eq!(sanitize_theme_err_token(&format!("{all_ws}a{all_ws}b{all_ws}")), "a b");

    let dirty = format!(
        "  bad\u{202E}\u{2066}\u{200E}\u{200F}\u{061C}\0\x07\x1B\u{0085}\r\n\t{all_ws}preset\u{2069}\u{202C}  "
    );
    assert_eq!(sanitize_theme_err_token(&dirty), "bad preset");
}

#[test]
fn sanitize_theme_err_token_handles_utf8_and_exact_64_char_boundaries() {
    let exact_64 = "a".repeat(64);
    assert_eq!(sanitize_theme_err_token(&format!("  {exact_64}   ")), exact_64);
    assert_eq!(sanitize_theme_err_token(&format!("{exact_64}\u{202E}\x07\r\n\t   ")), exact_64);

    // Stripped Bidi/control chars do not consume the 64-scalar budget.
    let bidi_inside_64 = format!("{}\u{202E}\x07\u{2066}z", "a".repeat(63));
    assert_eq!(sanitize_theme_err_token(&bidi_inside_64), format!("{}z", "a".repeat(63)));

    // 64 chars followed by whitespace/Bidi and another visible char truncate to 63 + '…'.
    assert_eq!(sanitize_theme_err_token(&format!("{exact_64}   z")), format!("{}…", "a".repeat(63)));
    assert_eq!(sanitize_theme_err_token(&format!("{exact_64}\u{202E}z")), format!("{}…", "a".repeat(63)));

    let capped = sanitize_theme_err_token(&"b".repeat(80));
    assert_eq!(capped.chars().count(), 64);
    assert_eq!(capped, format!("{}…", "b".repeat(63)));

    // Trailing space before the ellipsis slot must be trimmed.
    assert_eq!(sanitize_theme_err_token(&format!("{} bc", "c".repeat(62))), format!("{}…", "c".repeat(62)));
    assert_eq!(sanitize_theme_err_token(&format!("{}   ab", "d".repeat(62))), format!("{}…", "d".repeat(62)));
    assert_eq!(sanitize_theme_err_token(&format!("{} b", "e".repeat(63))), format!("{}…", "e".repeat(63)));
    assert_eq!(sanitize_theme_err_token(&format!("{}          z", "e".repeat(63))), format!("{}…", "e".repeat(63)));

    // Collapsed spaces keeping exact length at 64 must not truncate.
    let collapsed_exact_64 = format!("{}   y   z", "f".repeat(60));
    assert_eq!(sanitize_theme_err_token(&collapsed_exact_64), format!("{} y z", "f".repeat(60)));
    assert_eq!(sanitize_theme_err_token(&collapsed_exact_64).chars().count(), 64);

    // 62 chars + ' ' + 'y' + ' ' + 'z': overflows and trims space before '…'.
    assert_eq!(sanitize_theme_err_token(&format!("{} y z", "g".repeat(62))), format!("{}…", "g".repeat(62)));
    // 61 chars + " a b" -> take(63) keeps " a" without trailing space.
    assert_eq!(sanitize_theme_err_token(&format!("{} a b", "h".repeat(61))), format!("{} a…", "h".repeat(61)));
    // Trailing spaces + Bidi after 63 chars must NOT trigger truncation or leave spaces.
    assert_eq!(sanitize_theme_err_token(&format!("{}   \u{200B}  ", "k".repeat(63))), "k".repeat(63));

    // Multi-byte UTF-8 CJK, emoji, and combining marks count by Unicode scalar values.
    let exact_64_cjk = "中".repeat(64);
    assert_eq!(sanitize_theme_err_token(&exact_64_cjk), exact_64_cjk);
    assert_eq!(sanitize_theme_err_token(&"中".repeat(65)), format!("{}…", "中".repeat(63)));
    assert_eq!(sanitize_theme_err_token(&"🦀".repeat(65)), format!("{}…", "🦀".repeat(63)));
    let combining_65 = format!("{}e\u{0301}", "a".repeat(63));
    assert_eq!(sanitize_theme_err_token(&combining_65), format!("{}…", "a".repeat(63)));
}

#[test]
fn sanitize_theme_err_token_preserves_valid_tokens_and_satisfies_invariants() {
    for valid in ["tokyo-night", "catppuccin_mocha", "#39c5bb", "dynamic:tonal-spot/#ff5500", "v1.2.3"] {
        assert_eq!(sanitize_theme_err_token(valid), valid);
    }

    let stress = format!(
        "{}{}{}",
        "\u{202E}\0\x1B\u{00A0}\u{3000}".repeat(500),
        "α\u{200B}中🦀\r\n\t ".repeat(500),
        "\x0B\x0C\u{0085}\u{FEFF}".repeat(500)
    );
    let samples = [
        "",
        "   ",
        "tokyo-night",
        "  bad\u{202E}preset\x07\n\tname  ",
        "颜色\u{2066}预设\u{2069}错误\x1B[31m!",
        &format!("{}   {}   {}", "x".repeat(30), "y".repeat(30), "z".repeat(30)),
        &"α\u{200B}β\x00".repeat(40),
        &stress,
    ];
    for raw in samples {
        let out = sanitize_theme_err_token(raw);
        assert!(out.chars().count() <= 64, "exceeded cap: {out:?}");
        assert!(!out.starts_with(' ') && !out.ends_with(' '));
        assert!(!out.contains("  "), "uncollapsed spaces in {out:?}");
        assert!(!out.ends_with(" …"), "untrimmed space before ellipsis in {out:?}");
        for ch in out.chars() {
            assert!(!ch.is_control(), "leaked control {ch:?} in {out:?}");
            assert!(!is_bidi_or_invisible_format(ch), "leaked bidi {ch:?} in {out:?}");
        }
        assert_eq!(sanitize_theme_err_token(&out), out, "not idempotent");
    }
}

#[test]
fn sanitize_opacity_override_ulp_and_signaling_nan_boundaries() {
    for snan in [f32::from_bits(0x7f80_0001), f32::from_bits(0xff80_0001)] {
        assert_eq!(sanitize_opacity_override(Some(snan)), None, "snan={snan:?}");
    }

    let below_min_ulp = f32::from_bits(MIN_OPACITY_OVERRIDE.to_bits() - 1);
    let above_max_ulp = f32::from_bits(MAX_OPACITY_OVERRIDE.to_bits() + 1);
    assert_eq!(
        sanitize_opacity_override(Some(below_min_ulp)),
        Some(MIN_OPACITY_OVERRIDE)
    );
    assert_eq!(
        sanitize_opacity_override(Some(above_max_ulp)),
        Some(MAX_OPACITY_OVERRIDE)
    );

    let interior_min_ulp = f32::from_bits(MIN_OPACITY_OVERRIDE.to_bits() + 1);
    let interior_max_ulp = f32::from_bits(MAX_OPACITY_OVERRIDE.to_bits() - 1);
    assert_eq!(sanitize_opacity_override(Some(interior_min_ulp)), Some(interior_min_ulp));
    assert_eq!(sanitize_opacity_override(Some(interior_max_ulp)), Some(interior_max_ulp));
    assert_eq!(sanitize_opacity_override(Some(MIN_OPACITY_OVERRIDE - f32::EPSILON)), Some(MIN_OPACITY_OVERRIDE));
    assert_eq!(sanitize_opacity_override(Some(MAX_OPACITY_OVERRIDE + f32::EPSILON)), Some(MAX_OPACITY_OVERRIDE));
}

#[test]
fn sanitize_font_scale_ulp_signaling_nan_and_subnormal_fallbacks() {
    let below_min_ulp = f32::from_bits(MIN_FONT_SCALE.to_bits() - 1);
    let above_max_ulp = f32::from_bits(MAX_FONT_SCALE.to_bits() + 1);
    assert_eq!(sanitize_font_scale(Some(below_min_ulp), 1.0), MIN_FONT_SCALE);
    assert_eq!(sanitize_font_scale(Some(above_max_ulp), 1.0), MAX_FONT_SCALE);

    let subnormal_pos = f32::from_bits(1);
    let subnormal_neg = f32::from_bits(0x8000_0001);
    for bad_opt in [
        None,
        Some(f32::from_bits(0x7f80_0001)),
        Some(f32::from_bits(0xff80_0001)),
    ] {
        assert_eq!(sanitize_font_scale(bad_opt, f32::from_bits(0x7f80_0001)), 1.0);
        assert_eq!(sanitize_font_scale(bad_opt, f32::from_bits(0xff80_0001)), 1.0);
        for sub in [subnormal_pos, subnormal_neg, -0.0, 0.0] {
            let out = sanitize_font_scale(bad_opt, sub);
            assert_eq!(out, MIN_FONT_SCALE);
            assert!(out.is_sign_positive());
        }
    }

    for sample in [MIN_FONT_SCALE, 0.95, 1.0, 1.2, MAX_FONT_SCALE] {
        let out = sanitize_font_scale(Some(sample), sample);
        assert_eq!(sanitize_font_scale(Some(out), out), out);
    }
}

#[test]
fn sanitize_mono_size_ulp_and_signaling_nan_boundaries() {
    let subnormal_neg = f64::from_bits(0x8000_0000_0000_0001);
    for bad in [
        f64::from_bits(0x7ff0_0000_0000_0001),
        f64::from_bits(0xfff0_0000_0000_0001),
        subnormal_neg,
        -f64::MIN_POSITIVE,
        f64::from_bits(6.0_f64.to_bits() - 1),
        f64::from_bits(32.0_f64.to_bits() + 1),
    ] {
        assert_eq!(sanitize_mono_size(bad), None, "expected None for {bad:?}");
    }

    for valid in [
        6.0_f64,
        f64::from_bits(6.0_f64.to_bits() + 1),
        f64::from_bits(32.0_f64.to_bits() - 1),
        32.0_f64,
    ] {
        assert_eq!(sanitize_mono_size(valid), Some(valid as f32), "valid={valid:?}");
    }

    // Stepping 1 ULP farther from 11.5 stays outside the dead-zone; 1 ULP closer enters it.
    let low_edge = 11.5_f64 - 0.05;
    let high_edge = 11.5_f64 + 0.05;
    let low_far = f64::from_bits(low_edge.to_bits() - 1);
    let high_far = f64::from_bits(high_edge.to_bits() + 1);
    assert_eq!(sanitize_mono_size(low_far), Some(low_far as f32));
    assert_eq!(sanitize_mono_size(high_far), Some(high_far as f32));
    assert_eq!(sanitize_mono_size(f64::from_bits(low_edge.to_bits() + 1)), None);
    assert_eq!(sanitize_mono_size(f64::from_bits(high_edge.to_bits() - 1)), None);
    // Stepping strictly inside `0.05` distance returns None.
    assert_eq!(sanitize_mono_size(11.45000000000001), None);
    assert_eq!(sanitize_mono_size(11.54999999999999), None);
}

#[test]
fn sanitize_theme_err_token_unicode_ws_truncation_osc_and_purity() {
    // ANSI OSC sequences terminated by BEL, 7-bit ST (`ESC \`), or C1 ST (`U+009C`) are stripped.
    assert_eq!(sanitize_theme_err_token("\x1B]0;title\x07ok"), "ok");
    assert_eq!(sanitize_theme_err_token("\x1B]8;;https://evil.example\x1B\\link\x1B]8;;\x1B\\"), "link");
    assert_eq!(sanitize_theme_err_token("\x1B]52;c;dGVzdA==\u{009C}after"), "after");
    assert_eq!(sanitize_theme_err_token("\u{009D}0;title\x07ok"), "ok");
    assert_eq!(sanitize_theme_err_token("\u{009D}0;title\u{009C}ok"), "ok");
    assert_eq!(sanitize_theme_err_token("\x1B]0;title\x1B[31mred"), "red");
    assert_eq!(sanitize_theme_err_token("\x1B]0;unterminated"), "");

    // Non-control Unicode whitespace at the 63/64 truncation boundary must collapse & trim before '…'.
    for ws in ALL_18_NON_CONTROL_UNICODE_WS {
        let near_cap = format!("{}{ws}z", "a".repeat(63));
        assert_eq!(
            sanitize_theme_err_token(&near_cap),
            format!("{}…", "a".repeat(63)),
            "U+{:04X}",
            ws as u32
        );
        let past_cap = format!("{}{ws}z", "b".repeat(64));
        assert_eq!(
            sanitize_theme_err_token(&past_cap),
            format!("{}…", "b".repeat(63)),
            "U+{:04X}",
            ws as u32
        );
    }

    // All 65 controls + 17 Bidi + 18 WS combined alone must reduce to empty string.
    let mut all_noise: String = all_65_control_chars().into_iter().collect();
    all_noise.extend(ALL_17_BIDI);
    all_noise.extend(ALL_18_NON_CONTROL_UNICODE_WS);
    assert_eq!(sanitize_theme_err_token(&all_noise), "");

    // Overflow-sized adversarial payload stays bounded, clean, and idempotent.
    let huge = format!("{all_noise}tok").repeat(1000);
    let huge_out = sanitize_theme_err_token(&huge);
    assert!(huge_out.chars().count() <= 64);
    assert!(!huge_out.starts_with(' ') && !huge_out.ends_with(' '));
    assert!(!huge_out.contains("  "));
    assert!(!huge_out.ends_with(" …"));
    for ch in huge_out.chars() {
        assert!(!ch.is_control() && !is_bidi_or_invisible_format(ch));
    }
    assert_eq!(sanitize_theme_err_token(&huge_out), huge_out);

    // Pure single-language tokens pass through untouched.
    assert_eq!(sanitize_theme_err_token("主题预设错误"), "主题预设错误");
    assert_eq!(sanitize_theme_err_token("unknown-preset"), "unknown-preset");
}
