//! Unit tests for `wallpapers::gallery::actions_import`.
//!
//! - **Covers**: Bidi/control sanitization edge cases and single-language purity across all
//!   import, open-folder, and duplicate-cleanup formatters.
//! - **Note**: existing gallery filter-chip tests remain untouched in `gallery/tests.rs`.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;

use super::copy_and_sanitize::{
    format_dedupe_confirm_copy, format_dedupe_result_message, format_dedupe_scan_error_message,
    format_import_error_message, format_import_outcome_message, format_open_dir_error_message,
    sanitize_import_display_text,
};

#[test]
fn sanitize_import_display_text_strips_bidi_controls_and_trims_before_ellipsis() {
    let dirty =
        "  \u{202E}wall/\u{2066}night\u{2069}\r\n\0\u{001B}\u{0085}\u{200E}\u{200F}\u{061C}   sky.png  ";
    let clean = sanitize_import_display_text(dirty, 240);
    assert_eq!(clean, "wall/night sky.png");
    assert!(!clean.chars().any(char::is_control));
    for forbidden in [
        '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{200E}', '\u{200F}', '\u{061C}',
    ] {
        assert!(!clean.contains(forbidden));
    }

    // Bare \r, \n, \t must collapse to ' ' BEFORE is_control() so words never glue together.
    assert_eq!(
        sanitize_import_display_text("line1\nline2\tcol\rend", 240),
        "line1 line2 col end"
    );
    // Truncation trims trailing space immediately before '…' and handles tiny bounds.
    assert_eq!(sanitize_import_display_text("hello world", 7), "hello…");
    assert_eq!(sanitize_import_display_text("hello world", 6), "hello…");
    assert_eq!(sanitize_import_display_text("hello", 5), "hello");
    assert_eq!(sanitize_import_display_text("hello", 1), "…");
    assert_eq!(sanitize_import_display_text("hello", 0), "");
}

#[test]
fn import_and_dedupe_copy_formatters_preserve_single_language_purity() {
    for loc in UiLocale::ALL {
        for newly_copied in [true, false] {
            for applied in [true, false] {
                let msg = format_import_outcome_message(newly_copied, applied, loc);
                assert_eq!(validate_single_language_copy(loc, msg), Ok(()));
            }
        }

        let sample_err = match loc {
            UiLocale::ZhCn => "文件路径异常\u{202E}\n请检查权限\t重试",
            UiLocale::EnUs => "Invalid file path\u{202E}\nCheck permissions\tretry",
        };
        for msg in [
            format_import_error_message(sample_err, loc),
            format_open_dir_error_message(sample_err, loc),
            format_dedupe_scan_error_message(sample_err, loc),
        ] {
            assert_eq!(validate_single_language_copy(loc, &msg), Ok(()));
            assert!(!msg.contains('\u{202E}'));
            assert!(!msg.contains('\n'));
            assert!(!msg.contains('\t'));
            match loc {
                UiLocale::ZhCn => assert!(msg.contains("文件路径异常 请检查权限 重试")),
                UiLocale::EnUs => assert!(msg.contains("Invalid file path Check permissions retry")),
            }
        }

        let (heading, body, accept) = format_dedupe_confirm_copy(3, 4_194_304, loc);
        assert_eq!(validate_single_language_copy(loc, &heading), Ok(()));
        assert_eq!(validate_single_language_copy(loc, &body), Ok(()));
        assert_eq!(validate_single_language_copy(loc, accept), Ok(()));

        for failed in [0, 2] {
            let res_msg = format_dedupe_result_message(3, failed, loc);
            assert_eq!(validate_single_language_copy(loc, &res_msg), Ok(()));
        }
    }
}
