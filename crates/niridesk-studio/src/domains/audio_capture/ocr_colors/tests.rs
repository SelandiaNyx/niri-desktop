//! Unit tests for Domain 4 sub-tab `"ocr-colors"` copy purity and display-text sanitization.
//!
//! - **What this file owns**:
//!   - Single-language copy checks for OCR engine badges, swatch counters, and cancel errors.
//!   - Regression tests proving [`sanitize_ocr_display_text`] and [`format_pick_color_error`]
//!     strip control characters and Unicode Bidi controls, collapse whitespace, and cap length.
//! - **Does NOT own**: Live GTK/Wayland/IPC integration tests.

use niridesk_ipc::UiLocale;

use super::copy_and_sanitize::{
    MAX_ERROR_CHARS, PickColorErr, format_ocr_engine_badge, format_pick_color_error,
    format_swatch_count_badge, sanitize_ocr_display_text,
};

#[test]
fn ocr_and_swatch_badges_obey_single_language_copy() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = match loc {
            UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
            UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
        };
        for (native, tess, chi) in [
            (true, true, true),
            (true, true, false),
            (true, false, false),
            (false, true, true),
            (false, true, false),
            (false, false, false),
        ] {
            let (_kind, txt) = format_ocr_engine_badge(native, tess, chi, loc);
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, txt),
                Ok(())
            );
        }
        for n in [0, 5, 24] {
            let stxt = format_swatch_count_badge(n, loc);
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, &stxt),
                Ok(())
            );
        }
        let cancelled = format_pick_color_error(&PickColorErr::Cancelled, loc);
        assert_eq!(
            niridesk_design::validate_single_language_copy(d_loc, &cancelled),
            Ok(())
        );
    }
}

#[test]
fn sanitize_ocr_display_text_strips_bidi_controls_and_caps_length() {
    let raw = "  \u{202E}#1A\x002B\x1B[31m3C\u{2066}\r\n\t\u{200F}\u{061C}rgb(1,2,3)\u{0085}\u{009B}end\x7F  ";
    let cleaned = sanitize_ocr_display_text(raw, 64);
    assert_eq!(cleaned, "#1A2B[31m3C rgb(1,2,3) end");
    assert!(cleaned.chars().all(|c| !c.is_control()));

    // Valid `#RRGGBB` passes through unchanged for clipboard copying.
    assert_eq!(sanitize_ocr_display_text("#A1B2C3", 32), "#A1B2C3");

    // Truncates cleanly at `max_chars` with trailing ellipsis.
    let long = "x".repeat(40);
    let capped = sanitize_ocr_display_text(&long, 10);
    assert_eq!(capped.chars().count(), 10);
    assert!(capped.ends_with('…'));
    assert_eq!(sanitize_ocr_display_text(&long, 0), "");
    assert_eq!(sanitize_ocr_display_text(&long, 1), "…");
}

#[test]
fn pick_color_failed_error_sanitizes_control_and_bidi_payloads() {
    let payload = format!(
        "dbus\u{202E}\0\r\n\t error \x1B[1m{}",
        "A".repeat(MAX_ERROR_CHARS + 80)
    );
    let err = PickColorErr::Failed(payload);

    for (loc, prefix) in [
        (UiLocale::ZhCn, "屏幕取色失败："),
        (UiLocale::EnUs, "Color pick failed: "),
    ] {
        let formatted = format_pick_color_error(&err, loc);
        let body = formatted
            .strip_prefix(prefix)
            .expect("localized prefix must match");
        assert!(body.starts_with("dbus error [1mAAA"));
        assert!(body.ends_with('…'));
        assert_eq!(body.chars().count(), MAX_ERROR_CHARS);
        assert!(
            body.chars()
                .all(|c| !c.is_control() && !('\u{202A}'..='\u{202E}').contains(&c))
        );
    }
}
