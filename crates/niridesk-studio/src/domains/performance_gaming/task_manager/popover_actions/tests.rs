//! Unit tests for `task_manager::popover_actions` sanitization, localized formatting, and
//! confirmation guard predicates.
//!
//! - **Owns**: Pure host-independent unit tests covering Unicode Bidi/control stripping,
//!   scalar-bounded truncation, message formatting across `UiLocale::{ZhCn, EnUs}`, and
//!   confirmation-gate invariants.
//! - **Does NOT own**: Live GTK widget tests or syscall execution against host PIDs.
//! - **Safety invariants**: Zero hardcoded host paths, zero `env::set_var`, zero GTK display
//!   requirement.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;

use super::feedback::{
    ACTION_ERROR_MAX_CHARS, ACTION_NAME_MAX_CHARS, format_affinity_err_msg, format_affinity_ok_msg,
    format_kill_confirm_heading, format_kill_err_msg, format_kill_ok_msg,
    format_pause_confirm_heading, format_renice_cancelled_msg, format_renice_confirm_heading,
    format_renice_err_msg, format_renice_ok_msg, format_state_err_msg, format_state_ok_msg,
    sanitize_action_name, sanitize_action_text,
};
use super::priority::requires_renice_confirmation;
use super::signals::requires_state_confirmation;

type ErrFmtFn = fn(UiLocale, &str) -> String;
type ConfirmHeadingFn = fn(UiLocale, &str, i32) -> String;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

fn assert_no_bidi_or_controls(text: &str) {
    for ch in text.chars() {
        assert!(!ch.is_control(), "unexpected control char {ch:?} in {text:?}");
        assert!(
            !ALL_17_BIDI_CHARS.contains(&ch),
            "unexpected Bidi/format char {ch:?} in {text:?}"
        );
    }
}

#[test]
fn const_guard_predicates_and_limits_hold() {
    const {
        assert!(ACTION_NAME_MAX_CHARS > 0);
        assert!(ACTION_ERROR_MAX_CHARS >= ACTION_NAME_MAX_CHARS);
        assert!(requires_renice_confirmation(i32::MIN));
        assert!(requires_renice_confirmation(-20));
        assert!(requires_renice_confirmation(-1));
        assert!(!requires_renice_confirmation(0));
        assert!(!requires_renice_confirmation(1));
        assert!(!requires_renice_confirmation(19));
        assert!(!requires_renice_confirmation(i32::MAX));
        assert!(requires_state_confirmation(true));
        assert!(!requires_state_confirmation(false));
    }

    for nice in -20..=19 {
        assert_eq!(requires_renice_confirmation(nice), nice < 0);
    }
}

#[test]
fn sanitize_action_text_strips_bidi_and_controls_and_truncates() {
    let spoofed = " \u{202E}evil\nname\t\u{2066}x\u{0007}\u{200F} \r\n end ";
    assert_eq!(sanitize_action_text(spoofed, 80), "evil name x end");
    assert_eq!(sanitize_action_text("abcd efgh", 6), "abcd…");
    assert_eq!(sanitize_action_text("hello", 0), "");
    assert_eq!(sanitize_action_text("hello", 1), "…");
    assert_eq!(sanitize_action_text("a", 1), "a");
    assert_eq!(sanitize_action_text("a\u{000B}b\u{000C}c\u{0085}d", 80), "a b c d");
    assert_eq!(sanitize_action_text("a\u{00A0}b\u{3000}c", 80), "a b c");
    assert_eq!(sanitize_action_text("alpha \x07", 5), "alpha");
    assert_eq!(sanitize_action_name("\u{202E}\n\t\u{0000}", 4242), "PID 4242");

    let mut hostile = String::from("lead");
    hostile.extend(ALL_17_BIDI_CHARS);
    hostile.push_str("\x00\x07\x1b\x7f\u{009F}tail");
    assert_eq!(sanitize_action_text(&hostile, 80), "leadtail");

    assert_eq!(sanitize_action_text("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_action_text("🚀🔥✨🎯", 3), "🚀🔥…");

    let long_err = "x".repeat(ACTION_ERROR_MAX_CHARS + 50);
    let trimmed = sanitize_action_text(&long_err, ACTION_ERROR_MAX_CHARS);
    assert_eq!(trimmed.chars().count(), ACTION_ERROR_MAX_CHARS);
    assert!(trimmed.ends_with('…'));
}

#[test]
fn sanitize_action_name_boundaries_and_pid_fallbacks() {
    let mut invisible_only = String::from(" \r\n\t\x00\x07\x1b\x7f ");
    invisible_only.extend(ALL_17_BIDI_CHARS);

    for pid in [0, 1, 4242, -1, i32::MAX, i32::MIN] {
        let expected = format!("PID {pid}");
        assert_eq!(sanitize_action_name("", pid), expected);
        assert_eq!(sanitize_action_name("   \t\r\n  ", pid), expected);
        assert_eq!(sanitize_action_name(&invisible_only, pid), expected);
    }

    let exact_ascii = "a".repeat(ACTION_NAME_MAX_CHARS);
    assert_eq!(sanitize_action_name(&exact_ascii, 9), exact_ascii);
    assert!(!sanitize_action_name(&exact_ascii, 9).ends_with('…'));

    let over_ascii = "a".repeat(ACTION_NAME_MAX_CHARS + 1);
    let over_ascii_clean = sanitize_action_name(&over_ascii, 9);
    assert_eq!(over_ascii_clean.chars().count(), ACTION_NAME_MAX_CHARS);
    assert!(over_ascii_clean.ends_with('…'));

    let exact_cjk = "程".repeat(ACTION_NAME_MAX_CHARS);
    assert_eq!(sanitize_action_name(&exact_cjk, 9), exact_cjk);

    let over_cjk = "程".repeat(ACTION_NAME_MAX_CHARS + 5);
    let over_cjk_clean = sanitize_action_name(&over_cjk, 9);
    assert_eq!(over_cjk_clean.chars().count(), ACTION_NAME_MAX_CHARS);
    assert!(over_cjk_clean.ends_with('…'));

    let spaced_over = format!("{} tail", "w".repeat(ACTION_NAME_MAX_CHARS - 1));
    let spaced_clean = sanitize_action_name(&spaced_over, 9);
    assert!(spaced_clean.ends_with('…'));
    assert!(!spaced_clean.ends_with(" …"));
    assert!(spaced_clean.chars().count() <= ACTION_NAME_MAX_CHARS);
}

#[test]
fn error_formatters_fallback_truncate_and_stay_single_line() {
    let formatters: [(&str, ErrFmtFn); 4] = [
        ("affinity", format_affinity_err_msg),
        ("renice", format_renice_err_msg),
        ("state", format_state_err_msg),
        ("kill", format_kill_err_msg),
    ];

    let mut invisible = String::from("\t\r\n\x07\x1b");
    invisible.extend(ALL_17_BIDI_CHARS);

    let exact_err = "e".repeat(ACTION_ERROR_MAX_CHARS);
    let over_cjk = "错".repeat(ACTION_ERROR_MAX_CHARS + 30);
    let multiline = "denied\u{202E}\r\nby\t\u{0007}kernel\u{2066}";

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for (kind, fmt_fn) in formatters {
            for empty_like in ["", "   ", "\t\r\n", invisible.as_str()] {
                let msg = fmt_fn(loc, empty_like);
                assert_no_bidi_or_controls(&msg);
                match loc {
                    UiLocale::ZhCn => assert!(msg.contains("未知错误"), "{kind}: {msg}"),
                    UiLocale::EnUs => assert!(msg.contains("unknown error"), "{kind}: {msg}"),
                }
            }

            let exact_msg = fmt_fn(loc, &exact_err);
            assert_no_bidi_or_controls(&exact_msg);
            assert!(exact_msg.contains(&exact_err), "{kind}: {exact_msg}");
            assert!(!exact_msg.ends_with('…'), "{kind}: {exact_msg}");

            let over_msg = fmt_fn(loc, &over_cjk);
            assert_no_bidi_or_controls(&over_msg);
            assert!(over_msg.ends_with('…'), "{kind}: {over_msg}");
            let tail_len = over_msg.chars().filter(|&c| c == '错').count();
            assert_eq!(tail_len, ACTION_ERROR_MAX_CHARS - 1, "{kind}: {over_msg}");

            let multi_msg = fmt_fn(loc, multiline);
            assert_no_bidi_or_controls(&multi_msg);
            assert!(multi_msg.contains("denied by kernel"), "{kind}: {multi_msg}");
        }
    }
}

#[test]
fn affinity_ok_formatter_sanitizes_truncates_and_handles_edge_counts() {
    let over_label = "核".repeat(ACTION_NAME_MAX_CHARS + 12);
    let exact_label = "P".repeat(ACTION_NAME_MAX_CHARS);
    let mut dirty_label = String::from("P-cores");
    dirty_label.extend(ALL_17_BIDI_CHARS);
    dirty_label.push_str("\n\t\x07ht");

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for (pid, threads) in [(0, 0), (1, 1), (77, 4), (i32::MAX, 1024)] {
            let msg = format_affinity_ok_msg(loc, pid, &dirty_label, threads);
            assert_no_bidi_or_controls(&msg);
            assert!(msg.contains(&pid.to_string()));
            assert!(msg.contains(&threads.to_string()));
            assert!(msg.contains("P-cores ht"));
        }

        let exact_msg = format_affinity_ok_msg(loc, 42, &exact_label, 8);
        assert!(exact_msg.contains(&exact_label));
        assert!(!exact_msg.contains('…'));

        let over_msg = format_affinity_ok_msg(loc, 42, &over_label, 8);
        assert_no_bidi_or_controls(&over_msg);
        assert!(over_msg.contains('…'));
        assert_eq!(
            over_msg.chars().filter(|&c| c == '核').count(),
            ACTION_NAME_MAX_CHARS - 1
        );

        let mut invisible = String::from(" \t\r\n\x00\x07\x1b ");
        invisible.extend(ALL_17_BIDI_CHARS);
        for empty_like in ["", "   ", "\u{202E}\n\t", invisible.as_str()] {
            let empty_msg = format_affinity_ok_msg(loc, 77, empty_like, 4);
            assert_no_bidi_or_controls(&empty_msg);
            assert!(!empty_msg.contains("  "), "double space in {empty_msg:?}");
            assert_eq!(validate_single_language_copy(loc, &empty_msg), Ok(()));
            match loc {
                UiLocale::ZhCn => {
                    assert_eq!(empty_msg, "已将进程 PID 77 绑定至 所选核心（作用于 4 个线程）。");
                    assert!(!empty_msg.contains("至 （"), "blank target slot in {empty_msg:?}");
                }
                UiLocale::EnUs => {
                    assert_eq!(empty_msg, "Pinned PID 77 to selected CPUs (4 threads).");
                    assert!(!empty_msg.contains("to  ("), "blank target slot in {empty_msg:?}");
                }
            }
        }
    }
}

#[test]
fn renice_formatters_cover_sign_formatting_and_confirm_headings() {
    let cases = [
        (i32::MIN, "-2147483648"),
        (-20, "-20"),
        (-5, "-5"),
        (-1, "-1"),
        (0, "0"),
        (1, "+1"),
        (10, "+10"),
        (19, "+19"),
        (i32::MAX, "+2147483647"),
    ];

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let cancel = format_renice_cancelled_msg(loc);
        assert_no_bidi_or_controls(&cancel);
        assert_eq!(validate_single_language_copy(loc, &cancel), Ok(()));

        for (nice, expected_str) in cases {
            let ok_msg = format_renice_ok_msg(loc, 108, nice);
            assert_no_bidi_or_controls(&ok_msg);
            assert!(ok_msg.contains("108"), "{ok_msg}");
            assert!(ok_msg.contains(expected_str), "expected {expected_str} in {ok_msg}");
            if nice == 0 {
                assert!(!ok_msg.contains("+0") && !ok_msg.contains("-0"), "{ok_msg}");
            }

            let heading_fallback = format_renice_confirm_heading(loc, "\u{202E}\t\x07", 108, nice);
            assert_no_bidi_or_controls(&heading_fallback);
            assert!(heading_fallback.contains("PID 108"), "{heading_fallback}");
            assert!(heading_fallback.contains(expected_str), "{heading_fallback}");
            match loc {
                UiLocale::ZhCn => assert!(heading_fallback.ends_with('？'), "{heading_fallback}"),
                UiLocale::EnUs => assert!(heading_fallback.ends_with('?'), "{heading_fallback}"),
            }
        }

        let over_name = "N".repeat(ACTION_NAME_MAX_CHARS + 20);
        let heading_over = format_renice_confirm_heading(loc, &over_name, 55, -5);
        assert_no_bidi_or_controls(&heading_over);
        assert!(heading_over.contains('…'));
        assert_eq!(
            heading_over.chars().filter(|&c| c == 'N').count(),
            ACTION_NAME_MAX_CHARS - 1
        );
    }
}

#[test]
fn state_and_kill_formatters_cover_both_locales_and_fallbacks() {
    let headings: [(&str, ConfirmHeadingFn); 2] = [
        ("pause", format_pause_confirm_heading),
        ("kill", format_kill_confirm_heading),
    ];

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let pause_ok = format_state_ok_msg(loc, 77, true);
        let resume_ok = format_state_ok_msg(loc, 77, false);
        let kill_ok = format_kill_ok_msg(loc, 77);
        for msg in [&pause_ok, &resume_ok, &kill_ok] {
            assert_no_bidi_or_controls(msg);
            assert!(msg.contains("77"), "{msg}");
        }
        assert_ne!(pause_ok, resume_ok);
        assert_ne!(pause_ok, kill_ok);
        assert_ne!(resume_ok, kill_ok);

        match loc {
            UiLocale::ZhCn => {
                assert!(pause_ok.contains("已暂停"));
                assert!(resume_ok.contains("已恢复"));
                assert!(kill_ok.contains("强制终止"));
            }
            UiLocale::EnUs => {
                assert!(pause_ok.contains("SIGSTOP"));
                assert!(resume_ok.contains("SIGCONT"));
                assert!(kill_ok.contains("SIGKILL"));
            }
        }

        let over_cjk = "名".repeat(ACTION_NAME_MAX_CHARS + 15);
        for (kind, heading_fn) in headings {
            let fallback = heading_fn(loc, "\u{2066}\r\n\x00", 321);
            assert_no_bidi_or_controls(&fallback);
            assert!(fallback.contains("PID 321"), "{kind}: {fallback}");

            let dirty = heading_fn(loc, "foo\u{202E}\r\nbar\u{2069}", 321);
            assert_no_bidi_or_controls(&dirty);
            assert!(dirty.contains("foo bar") && dirty.contains("321"), "{kind}: {dirty}");

            let trimmed = heading_fn(loc, &over_cjk, 321);
            assert_no_bidi_or_controls(&trimmed);
            assert!(trimmed.contains('…'), "{kind}: {trimmed}");
            assert_eq!(
                trimmed.chars().filter(|&c| c == '名').count(),
                ACTION_NAME_MAX_CHARS - 1,
                "{kind}: {trimmed}"
            );
            match loc {
                UiLocale::ZhCn => assert!(trimmed.ends_with('？'), "{kind}: {trimmed}"),
                UiLocale::EnUs => assert!(trimmed.ends_with('?'), "{kind}: {trimmed}"),
            }
        }
    }
}

#[test]
fn popover_action_formatters_sanitize_inputs_and_respect_locale() {
    let raw_name = "app\u{202E}\nfake\u{2069}";
    let raw_err = "denied\u{202E}\r\nby\u{0007}kernel";

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let aff_ok = format_affinity_ok_msg(loc, 77, "P-cores\u{202E}", 4);
        assert_no_bidi_or_controls(&aff_ok);
        assert!(aff_ok.contains("77") && aff_ok.contains('4'));

        let aff_err = format_affinity_err_msg(loc, raw_err);
        assert_no_bidi_or_controls(&aff_err);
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
            assert_no_bidi_or_controls(&heading);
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
