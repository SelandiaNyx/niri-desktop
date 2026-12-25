//! Unit tests for `configs_audit::backup_reset::portable_bundle`.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::PortableFileCategory;

use super::copy_and_sanitize::{
    format_bundle_category_badge, format_bundle_export_error, format_bundle_import_error,
    format_bundle_preview_error, sanitize_bundle_display_text,
};

#[test]
fn sanitize_bundle_display_text_strips_bidi_controls_and_trims_before_ellipsis() {
    let dirty = "  \u{202E}niri/\u{2066}config\u{2069}\r\n\0\u{001B}\u{0085}\u{200E}\u{200F}\u{061C}   file.kdl  ";
    let clean = sanitize_bundle_display_text(dirty, 160);
    assert_eq!(clean, "niri/config file.kdl");
    assert!(!clean.chars().any(char::is_control));
    for forbidden in [
        '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{200E}', '\u{200F}', '\u{061C}',
    ] {
        assert!(!clean.contains(forbidden));
    }

    // Truncation trims trailing space before '…' and honors max_chars == 0.
    assert_eq!(sanitize_bundle_display_text("hello world", 7), "hello…");
    assert_eq!(sanitize_bundle_display_text("hello world", 6), "hello…");
    assert_eq!(sanitize_bundle_display_text("hello", 5), "hello");
    assert_eq!(sanitize_bundle_display_text("hello", 0), "");
    assert_eq!(sanitize_bundle_display_text("hello", 1), "…");
    // Bare \r, \n, \t must collapse to ' ' so adjacent words never glue together.
    assert_eq!(sanitize_bundle_display_text("line1\nline2\tcol\rend", 160), "line1 line2 col end");
}

#[test]
fn bundle_error_and_category_formatters_preserve_single_language_purity() {
    for loc in UiLocale::ALL {
        for cat in [
            Some(PortableFileCategory::NiriConfig),
            Some(PortableFileCategory::DesktopConfig),
            Some(PortableFileCategory::NiriDeskState),
            None,
        ] {
            validate_single_language_copy(loc, format_bundle_category_badge(cat, loc)).unwrap();
        }
        let sample_err = match loc {
            UiLocale::ZhCn => "路径校验失败\u{202E}\n请检查压缩包内容",
            UiLocale::EnUs => "Path check failed\u{202E}\nCheck archive contents",
        };
        for msg in [
            format_bundle_export_error(sample_err, loc),
            format_bundle_preview_error(sample_err, loc),
            format_bundle_import_error(sample_err, loc),
        ] {
            validate_single_language_copy(loc, &msg).unwrap();
            assert!(!msg.contains('\u{202E}'));
            assert!(!msg.contains('\n'));
            match loc {
                UiLocale::ZhCn => assert!(msg.contains("路径校验失败 请检查压缩包内容")),
                UiLocale::EnUs => assert!(msg.contains("Path check failed Check archive contents")),
            }
        }
    }
}
