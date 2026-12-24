//! Unit tests for capture overlay toolbar text sanitization and font-size clamping.

use super::toast_and_scan::{
    MAX_INLINE_TEXT_CHARS, compute_annotation_font_size, sanitize_inline_annotation_text,
};

#[test]
fn inline_annotation_text_sanitizes_bidi_controls_and_caps_length() {
    let dirty = "  hello\u{202E}\u{0000}\n\tworld\u{2066}   test\u{061C}  ";
    assert_eq!(sanitize_inline_annotation_text(dirty), "helloworld test");

    let long: String = "a".repeat(MAX_INLINE_TEXT_CHARS + 50);
    assert_eq!(
        sanitize_inline_annotation_text(&long).chars().count(),
        MAX_INLINE_TEXT_CHARS
    );
}

#[test]
fn annotation_font_size_guards_non_finite_stroke_width() {
    assert_eq!(compute_annotation_font_size(f64::NAN), 24.0);
    assert_eq!(compute_annotation_font_size(f64::INFINITY), 24.0);
    assert_eq!(compute_annotation_font_size(-5.0), 14.0);
    assert_eq!(compute_annotation_font_size(40.0), 36.0);
    assert_eq!(compute_annotation_font_size(4.0), 24.0);
}
