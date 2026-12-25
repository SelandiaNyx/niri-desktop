//! Unit tests for `window_rules_ui::composer_ui` display sanitization and non-finite ratio guards.

use niridesk_sys::{
    MAX_WINDOW_RULE_COLUMN_PROPORTION, MAX_WINDOW_RULE_OPACITY,
    MIN_WINDOW_RULE_COLUMN_PROPORTION, MIN_WINDOW_RULE_OPACITY,
};

use super::weak_handles::{sanitize_composer_display_text, sanitize_ratio_for_ui};

#[test]
fn composer_display_text_collapses_ws_before_control_strips_bidi_and_trims_ellipsis() {
    let dirty = "  Alpha\u{202E}\u{0000}\r\n\tBeta\u{2066}   Gamma\u{061C}\u{200F}  ";
    assert_eq!(sanitize_composer_display_text(dirty, 64), "Alpha Beta Gamma");

    // Truncation right across a word boundary drops trailing space before `'…'`.
    assert_eq!(sanitize_composer_display_text("ab cd", 4), "ab…");
    assert_eq!(sanitize_composer_display_text("ab cd", 3), "ab…");
    assert_eq!(sanitize_composer_display_text("abc", 3), "abc");
    assert_eq!(sanitize_composer_display_text("   \r\n\t  ", 12), "");
    assert_eq!(sanitize_composer_display_text("text", 0), "");
}

#[test]
fn composer_ratio_sanitizer_clamps_non_finite_and_preserves_precision() {
    let op_nan = sanitize_ratio_for_ui(f64::NAN, MIN_WINDOW_RULE_OPACITY, MAX_WINDOW_RULE_OPACITY);
    assert!((op_nan - MIN_WINDOW_RULE_OPACITY).abs() < 1e-6);

    let op_inf = sanitize_ratio_for_ui(
        f64::INFINITY,
        MIN_WINDOW_RULE_OPACITY,
        MAX_WINDOW_RULE_OPACITY,
    );
    assert!((op_inf - MIN_WINDOW_RULE_OPACITY).abs() < 1e-6);

    let op_neg_inf = sanitize_ratio_for_ui(
        f64::NEG_INFINITY,
        MIN_WINDOW_RULE_OPACITY,
        MAX_WINDOW_RULE_OPACITY,
    );
    assert!((op_neg_inf - MIN_WINDOW_RULE_OPACITY).abs() < 1e-6);

    let exact = sanitize_ratio_for_ui(0.87, MIN_WINDOW_RULE_OPACITY, MAX_WINDOW_RULE_OPACITY);
    assert!((exact - 0.87).abs() < 1e-6);

    let over = sanitize_ratio_for_ui(
        2.5,
        MIN_WINDOW_RULE_COLUMN_PROPORTION,
        MAX_WINDOW_RULE_COLUMN_PROPORTION,
    );
    assert!((over - MAX_WINDOW_RULE_COLUMN_PROPORTION).abs() < 1e-6);

    let bad_bounds = sanitize_ratio_for_ui(f64::NAN, f32::NAN, f32::INFINITY);
    assert!(bad_bounds.is_finite());
    assert!((bad_bounds - 0.0).abs() < 1e-6);
}
