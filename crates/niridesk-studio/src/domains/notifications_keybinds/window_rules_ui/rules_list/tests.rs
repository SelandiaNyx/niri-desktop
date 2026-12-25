//! Unit tests for `window_rules_ui::rules_list` Bidi display sanitization and ratio clamping.

use super::weak_editor::{clamp_rule_ratio, sanitize_rule_display_text};

#[test]
fn rule_display_text_sanitizes_bidi_and_control_chars() {
    let dirty = "  Firefox\u{202E}\u{0000}\n\tBrowser\r\u{0085}\u{2066}   Rule\x07\u{061C}  ";
    assert_eq!(sanitize_rule_display_text(dirty, 96), "Firefox Browser Rule");

    // Trailing whitespace before cap is trimmed and non-whitespace controls do not add spaces.
    assert_eq!(sanitize_rule_display_text("alpha\t\x07beta", 6), "alpha");
    assert_eq!(sanitize_rule_display_text("a\u{00A0}\u{0085}b", 16), "a b");

    let long: String = "r".repeat(120);
    assert_eq!(sanitize_rule_display_text(&long, 48).chars().count(), 48);
}

#[test]
fn clamp_rule_ratio_guards_non_finite_and_out_of_range_values() {
    assert!((clamp_rule_ratio(f32::NAN, 0.10, 1.0) - 0.10).abs() < 1e-6);
    assert!((clamp_rule_ratio(f32::INFINITY, 0.10, 1.0) - 0.10).abs() < 1e-6);
    assert!((clamp_rule_ratio(-2.0, 0.10, 1.0) - 0.10).abs() < 1e-6);
    assert!((clamp_rule_ratio(2.5, 0.10, 1.0) - 1.0).abs() < 1e-6);
    assert!((clamp_rule_ratio(0.85, 0.10, 1.0) - 0.85).abs() < 1e-6);
}
