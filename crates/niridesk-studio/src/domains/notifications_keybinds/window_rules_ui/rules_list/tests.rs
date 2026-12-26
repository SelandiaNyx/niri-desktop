//! Unit tests for `window_rules_ui::rules_list` Bidi display sanitization and ratio clamping.

use super::weak_editor::{
    clamp_rule_ratio, clamp_rule_ratio_f32, format_error_with_detail, resolve_rule_display_title,
    sanitize_rule_display_text,
};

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
