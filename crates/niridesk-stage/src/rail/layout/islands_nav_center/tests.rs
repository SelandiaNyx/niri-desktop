//! Pure unit tests for `rail::layout::islands_nav_center`.

use super::{measure_capsule_span, sanitize_rail_text};

#[test]
fn sanitize_rail_text_strips_bidi_controls_and_caps_length() {
    assert_eq!(sanitize_rail_text("  CPU\u{202E}\u{0007}\n42%  ", 16), "CPU42%");
    assert_eq!(sanitize_rail_text("甲乙丙丁戊己", 3), "甲乙丙");
    assert_eq!(sanitize_rail_text("\u{2066}\u{2069}\t", 8), "");
}

#[test]
fn measure_capsule_span_is_bounded_and_overflow_safe_on_huge_input() {
    assert_eq!(measure_capsule_span("anything", true), 24);
    assert_eq!(measure_capsule_span("", false), 44);
    assert_eq!(measure_capsule_span("ab", false), 44);

    let huge = "中".repeat(100_000);
    assert_eq!(measure_capsule_span(&huge, false), 112);

    let bidi_only = "\u{202E}".repeat(100);
    assert_eq!(measure_capsule_span(&bidi_only, false), 44);
}
