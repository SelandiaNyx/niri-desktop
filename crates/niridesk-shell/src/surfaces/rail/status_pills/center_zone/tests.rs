//! Focused unit tests for `rail::status_pills::center_zone`.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;

use super::{format_cast_pill_label_and_tooltip, sanitize_center_text};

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
