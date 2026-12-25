//! Unit tests for `window_build` chrome sanitization and badge formatting invariants.
//!
//! - **Owns**: Headless unit tests covering Bidi/control/whitespace sanitization before
//!   `format_niri_version_badge` (no display server required).
//! - **Does NOT own**: Layout/history tests in `window::tests`.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;

use super::sanitize::sanitize_niri_version_input;
use crate::window::nav_history::format_niri_version_badge;

#[test]
fn sanitize_niri_version_collapses_whitespace_and_strips_bidi_before_control() {
    // Line breaks, tabs, NBSP, and ideographic space must collapse to a single ASCII space
    // BEFORE control stripping so adjacent tokens never fuse together.
    let hostile = "  \u{202E}0.1.10\r\n\t\u{00A0}\u{3000}(abc\x07\x1b123)\u{200F}\u{2066}\u{FEFF}\u{061C}  ";
    let clean = sanitize_niri_version_input(hostile);
    assert_eq!(clean, "0.1.10 (abc123)");

    // Pure control/Bidi input collapses to empty string.
    assert_eq!(
        sanitize_niri_version_input("\r\n\t\u{202E}\u{2069}\x00\x07\u{200B}"),
        ""
    );

    // Ordinary version strings remain untouched.
    assert_eq!(sanitize_niri_version_input("0.1.10 (deadbeef)"), "0.1.10 (deadbeef)");
}

#[test]
fn format_niri_version_badge_after_sanitize_stays_single_language_and_clean() {
    let hostile = "\u{202E}\x1b0.1.10\r\nspoofed\t\u{200E}";
    let cleaned = sanitize_niri_version_input(hostile);
    for loc in UiLocale::ALL {
        let badge = format_niri_version_badge(Some(&cleaned), loc);
        assert_eq!(badge, "Niri 0.1.10");
        assert!(!badge.chars().any(char::is_control));
        assert_eq!(validate_single_language_copy(loc, &badge), Ok(()));

        // Empty-after-sanitize input gracefully falls back to the neutral Wayland badge.
        let fallback_src = sanitize_niri_version_input("\u{202E}\r\n\x07");
        let fallback = format_niri_version_badge(Some(&fallback_src), loc);
        assert_eq!(fallback, "Niri Wayland");
        assert_eq!(validate_single_language_copy(loc, &fallback), Ok(()));
    }
}
