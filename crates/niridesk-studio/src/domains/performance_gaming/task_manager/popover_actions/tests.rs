//! Unit tests for `task_manager::popover_actions` sanitization, localized formatting, and
//! confirmation guard predicates.
//!
//! - **Owns**: Pure host-independent unit tests covering Unicode Bidi/control stripping,
//!   message formatting across `UiLocale::{ZhCn, EnUs}`, and confirmation-gate invariants.
//! - **Does NOT own**: Live GTK widget tests or syscall execution against host PIDs.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;

use super::feedback::{
    ACTION_ERROR_MAX_CHARS, format_affinity_err_msg, format_affinity_ok_msg,
    format_kill_confirm_heading, format_kill_err_msg, format_kill_ok_msg,
    format_pause_confirm_heading, format_renice_cancelled_msg, format_renice_confirm_heading,
    format_renice_err_msg, format_renice_ok_msg, format_state_err_msg, format_state_ok_msg,
    sanitize_action_name, sanitize_action_text,
};
use super::priority::requires_renice_confirmation;
use super::signals::requires_state_confirmation;

#[test]
fn sanitize_action_text_strips_bidi_and_controls_and_truncates() {
    let spoofed = " \u{202E}evil\nname\t\u{2066}x\u{0007}\u{200F} \r\n end ";
    assert_eq!(sanitize_action_text(spoofed, 80), "evil name x end");
    assert_eq!(sanitize_action_text("abcd efgh", 6), "abcd…");
    assert_eq!(sanitize_action_text("hello", 0), "");
    assert_eq!(sanitize_action_text("a\u{000B}b\u{000C}c\u{0085}d", 80), "a b c d");
    assert_eq!(sanitize_action_name("\u{202E}\n\t\u{0000}", 4242), "PID 4242");

    let long_err = "x".repeat(ACTION_ERROR_MAX_CHARS + 50);
    let trimmed = sanitize_action_text(&long_err, ACTION_ERROR_MAX_CHARS);
    assert_eq!(trimmed.chars().count(), ACTION_ERROR_MAX_CHARS);
    assert!(trimmed.ends_with('…'));
}

#[test]
fn popover_action_formatters_sanitize_inputs_and_respect_locale() {
    let raw_name = "app\u{202E}\nfake\u{2069}";
    let raw_err = "denied\u{202E}\r\nby\u{0007}kernel";

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let aff_ok = format_affinity_ok_msg(loc, 77, "P-cores\u{202E}", 4);
        assert!(!aff_ok.contains('\u{202E}'));
        assert!(aff_ok.contains("77") && aff_ok.contains("4"));

        let aff_err = format_affinity_err_msg(loc, raw_err);
        assert!(!aff_err.contains('\u{202E}') && !aff_err.contains('\u{0007}'));
        assert!(aff_err.contains("denied bykernel"));

        let aff_empty = format_affinity_err_msg(loc, "\u{202E}\n");
        let renice_empty = format_renice_err_msg(loc, "\u{2066}");
        let state_empty = format_state_err_msg(loc, "");
        let kill_empty = format_kill_err_msg(loc, "\t\r\n");
        for msg in [aff_empty, renice_empty, state_empty, kill_empty] {
            match loc {
                UiLocale::ZhCn => assert!(msg.contains("未知错误"), "got: {msg}"),
                UiLocale::EnUs => assert!(msg.contains("unknown error"), "got: {msg}"),
            }
        }

        let renice_ok = format_renice_ok_msg(loc, 77, -5);
        assert!(renice_ok.contains("-5") && renice_ok.contains("77"));
        let renice_cancel = format_renice_cancelled_msg(loc);
        assert_eq!(validate_single_language_copy(loc, &renice_cancel), Ok(()));

        for heading in [
            format_renice_confirm_heading(loc, raw_name, 77, -5),
            format_pause_confirm_heading(loc, raw_name, 77),
            format_kill_confirm_heading(loc, raw_name, 77),
        ] {
            assert!(!heading.contains('\u{202E}') && !heading.contains('\u{2069}'));
            assert!(heading.contains("app fake") && heading.contains("77"));
        }

        let pause_ok = format_state_ok_msg(loc, 77, true);
        let resume_ok = format_state_ok_msg(loc, 77, false);
        let kill_ok = format_kill_ok_msg(loc, 77);
        assert!(pause_ok.contains("77") && resume_ok.contains("77") && kill_ok.contains("77"));
        assert_ne!(pause_ok, resume_ok);
    }
}

#[test]
fn destructive_confirmation_guards_require_prompt_for_risky_actions() {
    assert!(requires_renice_confirmation(-20));
    assert!(requires_renice_confirmation(-5));
    assert!(requires_renice_confirmation(-1));
    assert!(!requires_renice_confirmation(0));
    assert!(!requires_renice_confirmation(10));
    assert!(!requires_renice_confirmation(19));

    assert!(requires_state_confirmation(true));
    assert!(!requires_state_confirmation(false));
}
