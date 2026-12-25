//! Unit tests for `app_popover` display-text sanitization and desktop ID validation.
//!
//! - **Owns**: Pure unit tests requiring no GTK display server or host files.
//! - **Does NOT own**: Live Wayland popover rendering or `niridesk-sys` filesystem tests.

use super::sanitize::{sanitize_display_text, validate_app_desktop_id};

#[test]
fn sanitize_display_text_collapses_controls_strips_bidi_and_trims_before_ellipsis() {
    // CR/LF/TAB and Unicode whitespace runs must collapse to a single space BEFORE is_control(),
    // while Bidi overrides and remaining control characters are stripped cleanly.
    let dirty = "  Alpha\r\n\t\u{202E}Beta\u{0007}\u{2066}  \u{00A0}Gamma\u{061C}\u{200F}\n ";
    assert_eq!(sanitize_display_text(dirty, 64), "Alpha Beta Gamma");

    // Truncation must trim any trailing space immediately before inserting `'…'`.
    assert_eq!(sanitize_display_text("Hello   World", 7), "Hello…");
    assert_eq!(sanitize_display_text("Hi there", 4), "Hi…");

    // Exact fit with trailing whitespace/control/Bidi characters must NOT spuriously truncate.
    assert_eq!(
        sanitize_display_text("Hello World  \r\n\t\u{202E}", 11),
        "Hello World"
    );

    // Degenerate caps behave predictably.
    assert_eq!(sanitize_display_text("Anything", 0), "");
    assert_eq!(sanitize_display_text("AB", 1), "…");
    assert_eq!(sanitize_display_text("A", 1), "A");
}

#[test]
fn validate_app_desktop_id_accepts_valid_and_rejects_traversal_or_control() {
    for valid in [
        "org.mozilla.firefox.desktop",
        "Waydroid.desktop",
        "waydroid.com.bilibili.azurlane.desktop",
    ] {
        assert!(
            validate_app_desktop_id(valid).is_ok(),
            "expected valid desktop_id: {valid:?}"
        );
    }

    for invalid in [
        "",
        ".desktop",
        " leading.desktop",
        "trailing.desktop ",
        "../escape.desktop",
        "sub/app.desktop",
        "sub\\app.desktop",
        "bad\nid.desktop",
        "bad\0id.desktop",
        "not-a-desktop-file.txt",
    ] {
        assert!(
            validate_app_desktop_id(invalid).is_err(),
            "expected invalid desktop_id to be rejected: {invalid:?}"
        );
    }
}
