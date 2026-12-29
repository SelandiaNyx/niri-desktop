//! Pure copy matrices plus unmapped GTK preview coverage. Retain the
//! shared diagnostic sanitizer regression cases, but never interpolate
//! untrusted manager text in service toasts. No session service is called.

use std::collections::HashSet;

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ServiceError,
    net_control::{RemoteField, RemoteIssue, RemoteServiceKind, RemoteValue},
};

use super::copy::{self, remote_service_confirm_copy, remote_service_tooltip};
use crate::domains::sanitize::sanitize_error_text as sanitize_remote_error;

const REMOTE_ERROR_MAX_CHARS: usize = 240;

type LocalePair = (UiLocale, DesignLocale);

const LOCALE_PAIRS: [LocalePair; 2] = [
    (UiLocale::ZhCn, DesignLocale::ZhCn),
    (UiLocale::EnUs, DesignLocale::EnUs),
];

/// Canonical 17 Unicode Bidi override/isolate and invisible zero-width format characters.
const ALL_17_BIDI_INVISIBLE: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Exact 18 non-ASCII, non-control Unicode `White_Space` characters.
const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_c0_del_c1_controls() -> Vec<char> {
    (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F_u32))
        .chain(0x80_u32..=0x9F)
        .filter_map(char::from_u32)
        .collect()
}

#[test]
fn remote_services_constants_satisfy_compile_time_invariants() {
    const {
        assert!(REMOTE_ERROR_MAX_CHARS == 240);
        assert!(ALL_17_BIDI_INVISIBLE.len() == 17);
        assert!(NON_CONTROL_UNICODE_WS_18.len() == 18);
        assert!(LOCALE_PAIRS.len() == 2);
        assert!(RemoteServiceKind::ALL.len() == 2);
    }
    assert_eq!(all_65_c0_del_c1_controls().len(), 65);
}

#[test]
fn sanitize_remote_error_strips_all_17_bidi_65_controls_and_collapses_unicode_ws() {
    let raw = " \u{202E}bad\r\n\tservice\u{0007}\u{2066}status\u{200F}\u{061C}  failed  ";
    assert_eq!(sanitize_remote_error(raw, 64), "bad servicestatus failed");

    // Exhaustive per-character checks for all 17 Bidi/invisible chars.
    for ch in ALL_17_BIDI_INVISIBLE {
        assert_eq!(
            sanitize_remote_error(&format!("alpha{ch}beta"), 64),
            "alphabeta",
            "wrapped bidi U+{:04X} leaked",
            ch as u32
        );
        assert_eq!(sanitize_remote_error(&ch.to_string(), 64), "");
    }

    // Exhaustive per-character checks for all 65 C0/DEL/C1 controls.
    for ctrl in all_65_c0_del_c1_controls() {
        assert!(ctrl.is_control(), "expected control U+{:04X}", ctrl as u32);
        let expected = if matches!(
            ctrl,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        ) {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(
            sanitize_remote_error(&format!("a{ctrl}b"), 16),
            expected,
            "control U+{:04X} mismatch",
            ctrl as u32
        );
        assert_eq!(sanitize_remote_error(&ctrl.to_string(), 16), "");
    }

    // Exhaustive per-character checks for all 18 non-control Unicode whitespace chars.
    for ws in NON_CONTROL_UNICODE_WS_18 {
        assert!(
            ws.is_whitespace() && !ws.is_control() && ws != ' ',
            "expected non-control Unicode ws U+{:04X}",
            ws as u32
        );
        assert_eq!(
            sanitize_remote_error(&format!("{ws}left{ws}{ws}right{ws}"), 32),
            "left right",
            "unicode ws U+{:04X} mismatch",
            ws as u32
        );
        assert_eq!(sanitize_remote_error(&ws.to_string(), 32), "");
    }

    let mut hostile = String::from("  alpha");
    hostile.extend(ALL_17_BIDI_INVISIBLE);
    hostile.push_str("\r\n\t\u{000B}\u{000C}\u{0085}");
    hostile.extend(NON_CONTROL_UNICODE_WS_18);
    hostile.push_str("beta");
    hostile.extend(all_65_c0_del_c1_controls());
    hostile.push_str("gamma  ");

    let clean = sanitize_remote_error(&hostile, 128);
    assert!(clean.starts_with("alpha beta"));
    assert!(clean.ends_with("gamma"));
    for ch in ALL_17_BIDI_INVISIBLE {
        assert!(!clean.contains(ch), "leaked bidi U+{:04X}", ch as u32);
    }
    for ch in all_65_c0_del_c1_controls() {
        assert!(!clean.contains(ch), "leaked ctrl U+{:04X}", ch as u32);
    }
    for ws in NON_CONTROL_UNICODE_WS_18 {
        assert!(!clean.contains(ws), "leaked unicode ws U+{:04X}", ws as u32);
    }

    // All-invisible / all-control / all-whitespace inputs collapse to empty string.
    let mut invisible_only = String::new();
    invisible_only.extend(ALL_17_BIDI_INVISIBLE);
    invisible_only.extend(all_65_c0_del_c1_controls());
    invisible_only.extend(NON_CONTROL_UNICODE_WS_18);
    assert_eq!(sanitize_remote_error(&invisible_only, 64), "");
    assert_eq!(sanitize_remote_error("", 64), "");
}

#[test]
fn sanitize_remote_error_truncates_utf8_scalars_and_handles_cap_boundaries() {
    assert_eq!(sanitize_remote_error("alpha beta gamma", 7), "alpha…");
    assert_eq!(sanitize_remote_error("ab   c", 3), "ab…");
    assert_eq!(sanitize_remote_error("abcdefg", 7), "abcdefg");
    assert_eq!(sanitize_remote_error("abcdefgh", 7), "abcdef…");
    assert_eq!(sanitize_remote_error("abcdef g", 7), "abcdef…");
    assert_eq!(sanitize_remote_error("abc", 0), "");
    assert_eq!(sanitize_remote_error("🚀你好", 0), "");
    assert_eq!(sanitize_remote_error("abc", 1), "…");
    assert_eq!(sanitize_remote_error("🚀x", 1), "…");
    assert_eq!(sanitize_remote_error(" a ", 1), "a");
    assert_eq!(sanitize_remote_error("a", 1), "a");
    assert_eq!(sanitize_remote_error("alpha", usize::MAX), "alpha");
    assert_eq!(sanitize_remote_error("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_remote_error("🚀🔥✨💎🎯", 3), "🚀🔥…");
    assert_eq!(sanitize_remote_error("🚀🔥✨", 3), "🚀🔥✨");

    let under = "错".repeat(REMOTE_ERROR_MAX_CHARS - 1);
    assert_eq!(sanitize_remote_error(&under, REMOTE_ERROR_MAX_CHARS), under);
    let exact = "错".repeat(REMOTE_ERROR_MAX_CHARS);
    assert_eq!(sanitize_remote_error(&exact, REMOTE_ERROR_MAX_CHARS), exact);
    let over = "错".repeat(REMOTE_ERROR_MAX_CHARS + 10);
    let truncated = sanitize_remote_error(&over, REMOTE_ERROR_MAX_CHARS);
    assert!(truncated.ends_with('…'));
    assert_eq!(truncated.chars().count(), REMOTE_ERROR_MAX_CHARS);

    let emoji_over = "🚀".repeat(REMOTE_ERROR_MAX_CHARS + 1);
    let emoji_trunc = sanitize_remote_error(&emoji_over, REMOTE_ERROR_MAX_CHARS);
    assert!(emoji_trunc.ends_with('…'));
    assert_eq!(emoji_trunc.chars().count(), REMOTE_ERROR_MAX_CHARS);

    // Idempotency across adversarial inputs and caps.
    let dirty = "  \u{202E}err\r\n\u{3000}detail\x07\u{FEFF}!  ";
    for cap in [0, 1, 2, 4, 8, REMOTE_ERROR_MAX_CHARS, usize::MAX] {
        let once = sanitize_remote_error(dirty, cap);
        let twice = sanitize_remote_error(&once, cap);
        assert_eq!(twice, once, "non-idempotent at cap={cap}");
    }
}

#[test]
fn badges_distinguish_activity_policy_missing_and_unknown_for_every_service() {
    for (locale, design) in LOCALE_PAIRS {
        for field in RemoteField::ALL {
            let mut names = HashSet::new();
            for state in [
                RemoteValue::On,
                RemoteValue::Off,
                RemoteValue::Unknown,
                RemoteValue::Missing,
            ] {
                let (_, text) = copy::badge(field, state, locale);
                assert!(names.insert(text));
                assert_eq!(validate_single_language_copy(design, text), Ok(()));
            }
            for kind in RemoteServiceKind::ALL {
                for agent in [true, false] {
                    for text in [
                        copy::title(kind, field, locale),
                        copy::description(kind, field, agent, locale),
                    ] {
                        assert_eq!(validate_single_language_copy(design, text), Ok(()));
                    }
                }
            }
        }
        assert_ne!(
            copy::description(RemoteServiceKind::Sshd, RemoteField::Running, true, locale),
            copy::description(RemoteServiceKind::Sshd, RemoteField::Running, false, locale)
        );
        let portal = copy::portal(locale);
        assert_eq!(validate_single_language_copy(design, portal), Ok(()));
        assert!(portal.contains(if locale == UiLocale::EnUs {
            "remote input"
        } else {
            "远程输入"
        }));
    }
}

#[test]
fn startup_runtime_headings_and_interruptions_cannot_be_interchanged() {
    for (locale, design) in LOCALE_PAIRS {
        let mut headings = HashSet::new();
        let mut messages = HashSet::new();
        for field in RemoteField::ALL {
            for service in RemoteServiceKind::ALL {
                for enabled in [true, false] {
                    let (title, body, action) = copy::confirmation(service, field, enabled, locale);
                    let result = copy::success(service, field, enabled, locale);
                    assert!(headings.insert(title));
                    assert!(messages.insert(result));
                    let tip = match field {
                        RemoteField::Running => {
                            copy::remote_service_tooltip(service, enabled, locale)
                        }
                        RemoteField::Startup => copy::startup_tip(service, enabled, locale),
                    };
                    for text in [title, body, action, result, tip] {
                        assert!(!text.is_empty());
                        assert_eq!(
                            validate_single_language_copy(design, text),
                            Ok(()),
                            "{text}"
                        );
                    }
                    if field == RemoteField::Running && !enabled {
                        assert!(body.contains(if locale == UiLocale::EnUs {
                            "Undo"
                        } else {
                            "撤销"
                        }));
                    }
                }
            }
        }
    }
}

#[test]
fn remote_service_copy_and_toasts_are_distinct_and_pass_single_language_audit() {
    let mut tips = HashSet::new();
    let mut headings = HashSet::new();
    let mut bodies = HashSet::new();
    let mut toasts = HashSet::new();
    for (ipc_loc, des_loc) in LOCALE_PAIRS {
        for svc in RemoteServiceKind::ALL {
            let tip_on = remote_service_tooltip(svc, true, ipc_loc);
            let tip_off = remote_service_tooltip(svc, false, ipc_loc);
            assert_ne!(tip_on, tip_off);
            tips.insert(tip_on);
            tips.insert(tip_off);

            let (h_on, b_on, a_on) = remote_service_confirm_copy(svc, true, ipc_loc);
            let (h_off, b_off, a_off) = remote_service_confirm_copy(svc, false, ipc_loc);
            assert_ne!(h_on, h_off);
            assert_ne!(b_on, b_off);
            assert_ne!(a_on, a_off);
            headings.insert(h_on);
            headings.insert(h_off);
            bodies.insert(b_on);
            bodies.insert(b_off);

            let toast_on = copy::success(svc, RemoteField::Running, true, ipc_loc);
            let toast_off = copy::success(svc, RemoteField::Running, false, ipc_loc);
            assert_ne!(toast_on, toast_off);
            toasts.insert(toast_on);
            toasts.insert(toast_off);

            for s in [
                tip_on, tip_off, h_on, b_on, a_on, h_off, b_off, a_off, toast_on, toast_off,
            ] {
                assert!(!s.is_empty());
                assert_eq!(validate_single_language_copy(des_loc, s), Ok(()));
            }
        }
    }
    let expected = RemoteServiceKind::ALL.len() * 2 * LOCALE_PAIRS.len();
    assert_eq!(tips.len(), expected);
    assert_eq!(headings.len(), expected);
    assert_eq!(bodies.len(), expected);
    assert_eq!(toasts.len(), expected);
}

#[test]
fn failure_reasons_never_echo_manager_text_or_conflate_cancel_with_denial() {
    use RemoteIssue::*;
    use ServiceError as E;
    let hostile = "PRIVATE\u{2067}secret\n".repeat(500);
    for (loc, design) in LOCALE_PAIRS {
        let mut unique = HashSet::new();
        for issue in [
            RemoteSession,
            SessionsUnknown,
            Connections,
            Missing,
            Custom,
            Activation,
            Unknown,
            Service(E::Cancelled),
            Service(E::Denied),
            Service(E::Timeout),
            Service(E::Snapshot),
            Service(E::Unverified),
            Service(E::Changed),
            Service(E::Alias(hostile.clone())),
            Service(E::Missing),
            Service(E::Fixed),
            Service(E::Incomplete),
        ] {
            let message = copy::reason(&issue, loc);
            assert_eq!(message, message.trim());
            assert!(!message.contains("PRIVATE"));
            assert!(
                !message
                    .chars()
                    .any(|ch| ALL_17_BIDI_INVISIBLE.contains(&ch) || ch.is_control())
            );
            assert!(message.chars().count() <= REMOTE_ERROR_MAX_CHARS);
            assert!(unique.insert(message));
            assert_eq!(validate_single_language_copy(design, message), Ok(()));
        }
    }
}

#[test]
fn sanitize_remote_error_preserves_scripts_and_trims_before_ellipsis() {
    // Combining marks and non-Bidi RTL letters survive while enclosing Bidi isolates are stripped.
    assert_eq!(
        sanitize_remote_error("\u{2067}cafe\u{0301}\u{2069} \u{202E}خطأ\u{202C}", 32),
        "cafe\u{0301} خطأ"
    );
    // ZWJ (U+200D) is in ALL_17_BIDI_INVISIBLE and is intentionally stripped.
    assert_eq!(sanitize_remote_error("a\u{200D}b", 16), "ab");

    // Trailing whitespace immediately before the truncation cut must not leave " …".
    assert_eq!(sanitize_remote_error("ab   cd", 4), "ab…");
    assert_eq!(sanitize_remote_error("ab\u{3000}\u{00A0}cd", 4), "ab…");

    // Mixed line breaks (CRLF, NEL, LS, PS) collapse cleanly to single ASCII spaces.
    assert_eq!(
        sanitize_remote_error("line1\r\nline2\u{0085}line3\u{2028}line4\u{2029}line5", 64),
        "line1 line2 line3 line4 line5"
    );

    // Distinctness of confirmation action labels across on/off states for every service & locale.
    for (ipc_loc, des_loc) in LOCALE_PAIRS {
        for svc in RemoteServiceKind::ALL {
            let (_, _, act_on) = remote_service_confirm_copy(svc, true, ipc_loc);
            let (_, _, act_off) = remote_service_confirm_copy(svc, false, ipc_loc);
            assert_ne!(act_on, act_off);
            assert_eq!(validate_single_language_copy(des_loc, act_on), Ok(()));
            assert_eq!(validate_single_language_copy(des_loc, act_off), Ok(()));
        }
    }
}

#[test]
fn unmapped_preview_is_narrow_has_no_service_buttons_and_releases_rows() {
    use crate::domains::DomainCoordinator;
    use crate::runtime::StudioRuntime;
    use gtk4::prelude::*;
    use niridesk_ipc::StudioTab;
    fn labels(widget: &gtk4::Widget, found: &mut Vec<(String, bool)>) {
        if let Some(button) = widget.downcast_ref::<gtk4::Button>()
            && let Some(label) = button.label()
        {
            found.push((label.to_string(), button.is_sensitive()));
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            labels(&widget, found);
        }
    }
    crate::run_on_adw_test_thread(|| {
        let overlay = libadwaita::ToastOverlay::new();
        let host = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(overlay, host.clone(), StudioTab::NetworkRemote);
        let (runtime, initial) = StudioRuntime::initialize_fast(true).unwrap();
        for (loc, _) in LOCALE_PAIRS {
            let card = super::build_remote_services_card(&runtime, &initial, &coord, loc);
            assert!(card.measure(gtk4::Orientation::Horizontal, -1).0 <= 728);
            let mut buttons = vec![];
            labels(card.upcast_ref(), &mut buttons);
            let refresh = niridesk_design::tr(loc, "刷新状态", "Refresh");
            let sharing = niridesk_design::tr(loc, "屏幕共享", "Screen sharing");
            assert!(buttons.contains(&(refresh.to_owned(), false)));
            assert!(buttons.contains(&(sharing.to_owned(), true)));
            for kind in RemoteServiceKind::ALL {
                for field in RemoteField::ALL {
                    for direction in [true, false] {
                        let (_, _, verb) = copy::confirmation(kind, field, direction, loc);
                        assert!(buttons.iter().all(|(text, _)| text != verb));
                    }
                }
            }
            let weak = card.downgrade();
            drop(card);
            assert!(weak.upgrade().is_none());
            eprintln!("REMOTE_PREVIEW_GTK_COMPLETED");
        }
    });
}
