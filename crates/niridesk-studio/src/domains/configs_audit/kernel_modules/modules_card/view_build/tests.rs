//! Unit tests for `modules_card::view_build` copy helpers and Bidi/control-char sanitization.
//!
//! What this file owns: pure headless tests (no GTK display required) covering display
//! sanitization, confirmation body paths, protected-module warnings, and single-language copy.
//! What this file does NOT own: widget integration tests requiring a live Wayland/GTK display.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;

use super::copy::{
    MODULE_ERROR_MAX_CHARS, format_autoload_confirm_body, format_blacklist_confirm_body,
    format_probe_error_msg, initial_count_badge, initial_visible_badge, invalid_module_name_msg,
    protected_module_blocked_msg, protected_module_hint_msg, sanitize_display_text,
};

#[test]
fn sanitize_display_text_strips_bidi_controls_collapses_ws_and_caps_chars() {
    let dirty = "  \u{202E}ntsync\u{2066}\x07\u{2069}\t\n\u{200F}ok\u{061C}\r\n  ";
    assert_eq!(sanitize_display_text(dirty, 64), "ntsync ok");
    assert_eq!(
        sanitize_display_text("foo\nbar\tbaz\rqux", 64),
        "foo bar baz qux"
    );
    assert_eq!(sanitize_display_text("hello world", 7), "hello…");
    assert_eq!(sanitize_display_text("hello world", 6), "hello…");
    assert_eq!(sanitize_display_text("hello", 5), "hello");
    assert_eq!(sanitize_display_text("hello", 0), "");
    assert_eq!(sanitize_display_text("hello", 1), "…");
}

#[test]
fn probe_error_msg_sanitizes_bidi_and_truncates_safely() {
    let injected = format!("boom\u{202E}\n{}\x1b[31m", "x".repeat(MODULE_ERROR_MAX_CHARS + 20));
    for loc in UiLocale::ALL {
        let msg = format_probe_error_msg(&injected, loc);
        assert!(!msg.contains('\u{202E}'));
        assert!(!msg.contains('\n'));
        assert!(!msg.contains('\x1b'));
        assert!(msg.ends_with('…'));
        assert!(msg.contains("boom"));
    }
}

#[test]
fn confirm_bodies_include_sanitized_module_name_and_target_paths() {
    for loc in UiLocale::ALL {
        let al = format_autoload_confirm_body("ntsync\u{202E}", loc);
        assert!(al.contains("ntsync"));
        assert!(!al.contains('\u{202E}'));
        assert!(al.contains(niridesk_sys::MODULES_LOAD_STUDIO_PATH));

        let bl = format_blacklist_confirm_body("pcspkr\u{2066}", loc);
        assert!(bl.contains("pcspkr"));
        assert!(!bl.contains('\u{2066}'));
        assert!(bl.contains(niridesk_sys::MODPROBE_BLACKLIST_STUDIO_PATH));
    }
}

#[test]
fn view_build_copy_passes_strict_single_language_audit() {
    for loc in UiLocale::ALL {
        for sample in [
            initial_count_badge(loc),
            initial_visible_badge(loc),
            protected_module_hint_msg(loc),
            invalid_module_name_msg(loc),
            protected_module_blocked_msg(loc),
        ] {
            validate_single_language_copy(loc, sample).unwrap_or_else(|e| {
                panic!("copy failed single-language audit for {loc:?}: {sample:?} ({e})")
            });
        }
        let (al_sample, bl_sample, err_sample) = if loc.is_zh() {
            // Dynamic module names / backend error payloads are user/system content; verify the
            // localized framing copy itself passes strict single-language audit.
            (
                format_autoload_confirm_body("", loc),
                format_blacklist_confirm_body("", loc),
                format_probe_error_msg("读取失败", loc),
            )
        } else {
            (
                format_autoload_confirm_body("ntsync", loc),
                format_blacklist_confirm_body("pcspkr", loc),
                format_probe_error_msg("permission denied", loc),
            )
        };
        for owned in [al_sample, bl_sample, err_sample] {
            validate_single_language_copy(loc, &owned).unwrap_or_else(|e| {
                panic!("copy failed single-language audit for {loc:?}: {owned:?} ({e})")
            });
        }
    }
}
