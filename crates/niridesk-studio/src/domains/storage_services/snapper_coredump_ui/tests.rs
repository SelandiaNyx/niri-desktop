//! Unit tests for `snapper_coredump_ui` Bidi/control sanitization and localized formatting.
//!
//! - **What this file owns**: Pure host-independent tests verifying whitespace-first single-line
//!   sanitization, multiline coredump clipboard sanitization, error toast bounds, and single-
//!   language copy compliance across `UiLocale::ALL`.
//! - **Explicitly does NOT own**: GTK display/widget tests or Polkit subprocess tests.
//! - **Safety & degradation boundaries**: Runs cleanly in headless CI without GTK or Snapper.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;

use super::sanitize::{
    ERROR_DISPLAY_MAX_CHARS, format_coredump_tile, format_diff_header, format_error_toast,
    format_restore_confirm_body, format_snapper_tile, sanitize_display_text,
    sanitize_multiline_text,
};

#[test]
fn sanitize_display_text_strips_bidi_controls_and_collapses_whitespace_first() {
    let dirty = "  pre\u{202E}\n\tupgrade\r\n\x07\x1b\u{2066}check\u{2069}\u{061C}\u{200B}\u{FEFF}  ";
    assert_eq!(sanitize_display_text(dirty, 64), "pre upgrade check");
    assert_eq!(
        sanitize_display_text("\r\n\t\u{202E}\u{2066}\x00\x07\u{200B}", 64),
        ""
    );
    assert_eq!(sanitize_display_text("abcdef", 4), "abc…");
    assert_eq!(sanitize_display_text("abcdef", 1), "…");
    assert_eq!(sanitize_display_text("abcdef", 0), "");
    assert_eq!(sanitize_display_text("你好世界", 3), "你好…");
}

#[test]
fn sanitize_multiline_text_preserves_lines_while_stripping_bidi_and_escapes() {
    let raw = "PID: 42\r\nComm: \u{202E}bad\x07\x1b[31mapp\u{2066}\n\tFrame #0\r\n\n";
    let clean = sanitize_multiline_text(raw, 256);
    assert_eq!(clean, "PID: 42\nComm: bad[31mapp\n\tFrame #0");
    assert!(!clean.contains('\u{202E}'));
    assert!(!clean.contains('\u{2066}'));
    assert!(!clean.contains('\x1b'));
    assert!(!clean.contains('\r'));
    assert_eq!(sanitize_multiline_text("line1\nline2", 6), "line1…");
    assert_eq!(sanitize_multiline_text("line1", 0), "");
}

#[test]
fn format_error_toast_sanitizes_bounds_and_falls_back_when_empty() {
    let long_err = format!("err\u{202E}\t{}", "x".repeat(ERROR_DISPLAY_MAX_CHARS + 40));
    let toast = format_error_toast(&long_err, UiLocale::EnUs);
    assert_eq!(toast.chars().count(), ERROR_DISPLAY_MAX_CHARS);
    assert!(toast.ends_with('…'));
    assert!(!toast.contains('\u{202E}'));

    assert!(!format_error_toast("\u{202E}\x07\n\t", UiLocale::ZhCn).is_empty());
    assert!(!format_error_toast("\u{202E}\x07\n\t", UiLocale::EnUs).is_empty());
}

#[test]
fn formatted_copy_is_single_language_and_strips_bidi_from_restore_paths() {
    for loc in UiLocale::ALL {
        let diff_hdr = format_diff_header(loc, 7, 12);
        assert_eq!(
            validate_single_language_copy(loc, &diff_hdr),
            Ok(()),
            "diff header copy violation for {loc:?}: {diff_hdr:?}"
        );

        let snap_tile = format_snapper_tile(loc, "", 3);
        assert!(snap_tile.contains('3'));

        let core_tile = format_coredump_tile(loc, 2, "4 MB");
        assert!(core_tile.contains('2'));
        assert!(core_tile.contains("4 MB"));

        let restore_body = format_restore_confirm_body(loc, 9, "/etc/\u{202E}foo\nbar.conf");
        assert!(!restore_body.contains('\u{202E}'));
        assert!(!restore_body.contains('\n'));
        assert!(restore_body.contains("#9"));
        assert!(restore_body.contains("/etc/foo bar.conf"));
    }
}
