//! Unit tests for `display_input::fcitx5_studio::ui_build::tier2_sections`.
//!
//! - **Owns**: Focused pure tests covering whitespace-first Bidi/control tooltip sanitization
//!   and non-finite float guarding for candidate page size bounds.
//! - **Does NOT own**: Live GTK widget tests (covered by domain-wide UI audits).

use super::sanitize::{
    PAGE_SIZE_DEFAULT, PAGE_SIZE_MAX, PAGE_SIZE_MIN, clamp_page_size_value,
    sanitize_tooltip_display,
};

#[test]
fn sanitize_tooltip_display_collapses_ws_strips_bidi_and_trims_before_ellipsis() {
    let raw = "  \u{202E}Read\r\n\t\u{3000}only\u{200E}\u{0007} preview   mode  ";
    assert_eq!(sanitize_tooltip_display(raw, 64), "Read only preview mode");

    // Verify trailing space immediately before the truncation boundary is trimmed before '…'.
    assert_eq!(sanitize_tooltip_display("alpha beta gamma", 7), "alpha…");
    assert_eq!(sanitize_tooltip_display("只读预览模式", 6), "只读预览模式");
    assert_eq!(sanitize_tooltip_display("anything", 0), "");
}

#[test]
fn clamp_page_size_value_guards_non_finite_and_bounds() {
    assert_eq!(clamp_page_size_value(f64::NAN), PAGE_SIZE_DEFAULT);
    assert_eq!(clamp_page_size_value(f64::INFINITY), PAGE_SIZE_DEFAULT);
    assert_eq!(clamp_page_size_value(f64::NEG_INFINITY), PAGE_SIZE_DEFAULT);
    assert_eq!(clamp_page_size_value(1.5), PAGE_SIZE_MIN);
    assert_eq!(clamp_page_size_value(42.0), PAGE_SIZE_MAX);
    assert_eq!(clamp_page_size_value(6.0), 6.0);
}
