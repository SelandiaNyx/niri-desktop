//! Unit tests for Home Card 2 (`"home-quick"`) display sanitization and toast error formatters.
//!
//! - **Owns**: Pure regression tests for `display_sanitize` (Bidi/control stripping, whitespace
//!   collapse before `is_control()`, trailing-space trim before `'…'`, and locale prefixes).
//! - **Does NOT own**: Quick tile descriptor/classifier tests (`quick_tiles/tests.rs`).

use niridesk_ipc::UiLocale;

use super::display_sanitize::{
    TOAST_ERROR_MAX_CHARS, format_dnd_toggle_error, format_night_light_save_error,
    format_perf_switch_error, sanitize_display_text,
};

#[test]
fn sanitize_display_text_strips_bidi_controls_collapses_ws_and_trims_before_ellipsis() {
    assert_eq!(sanitize_display_text("anything", 0), "");

    let hostile = "  \t\r\nHome\u{202E}WiFi\u{2066}\u{2069}\u{200F}\u{061C}\0\x07\u{0085}\u{009B}\t\n  5G\u{00A0}\u{00A0}Pro  ";
    assert_eq!(sanitize_display_text(hostile, 64), "HomeWiFi 5G Pro");

    // Controls only yield empty so callers can fall back to localized copy.
    assert_eq!(sanitize_display_text("\u{202E}\0\x07\r\n\t ", 32), "");

    // Exact boundary must not append ellipsis.
    assert_eq!(sanitize_display_text("abcdef", 6), "abcdef");

    // Truncation must trim any space immediately before the appended ellipsis.
    assert_eq!(sanitize_display_text("abcd efgh", 6), "abcd…");
    assert_eq!(sanitize_display_text("abcde fgh", 6), "abcde…");
}

#[test]
fn error_formatters_sanitize_untrusted_payload_and_preserve_single_language_prefix() {
    let raw_err = "disk\r\nfull\u{202E}\0\t".to_string() + &"x".repeat(TOAST_ERROR_MAX_CHARS + 50);

    for (loc, nl_prefix, perf_prefix, dnd_prefix, empty_fallback) in [
        (
            UiLocale::ZhCn,
            "保存夜灯设置失败：",
            "切换性能模式失败：",
            "切换勿扰模式失败：",
            "未知错误",
        ),
        (
            UiLocale::EnUs,
            "Failed saving Night Light: ",
            "Failed switching performance mode: ",
            "Failed toggling Do Not Disturb: ",
            "unknown error",
        ),
    ] {
        for (formatted, prefix) in [
            (format_night_light_save_error(&raw_err, loc), nl_prefix),
            (format_perf_switch_error(&raw_err, loc), perf_prefix),
            (format_dnd_toggle_error(&raw_err, loc), dnd_prefix),
        ] {
            let body = formatted
                .strip_prefix(prefix)
                .expect("toast message should preserve exact locale prefix");
            assert!(body.starts_with("disk full"));
            assert!(body.ends_with('…'));
            assert!(body.chars().count() <= TOAST_ERROR_MAX_CHARS);
            assert!(!body.contains(['\r', '\n', '\t', '\0', '\u{202E}']));
        }

        assert_eq!(
            format_night_light_save_error("\u{202E}\n\t", loc),
            format!("{nl_prefix}{empty_fallback}")
        );
        assert_eq!(
            format_perf_switch_error("", loc),
            format!("{perf_prefix}{empty_fallback}")
        );
        assert_eq!(
            format_dnd_toggle_error("\0\x07", loc),
            format!("{dnd_prefix}{empty_fallback}")
        );
    }
}
