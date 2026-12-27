//! Unit tests for pure copy, badge/subtitle mapping, and Bidi-safe error sanitization in
//! `network_remote::remote_services`.
//!
//! - **Owns**: Headless assertions covering compile-time constants, single-language copy purity,
//!   canonical 17 Bidi/invisible + 65 C0/DEL/C1 + Unicode whitespace sanitization, UTF-8 scalar-safe
//!   truncation, exhaustive badge/subtitle state matrices, and sanitized error toast formatters.
//! - **Does NOT own**: GTK display-server tests or live `pkexec`/systemd invocations.

use std::collections::HashSet;

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{RemoteSecurityReport, RemoteServiceKind, SystemOpsError};

use crate::domains::BadgeKind;

use super::copy::{
    REMOTE_ERROR_MAX_CHARS, format_portal_restart_error, format_remote_toggle_error,
    portal_badge_state, remote_service_confirm_copy, remote_service_toggled_toast,
    remote_service_tooltip, sanitize_error_or_unknown, sanitize_remote_error, ssh_badge_state,
    ssh_subtitle, tailscale_badge_state, tailscale_subtitle,
};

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

fn sample_report(
    sshd_active: bool,
    ssh_agent_socket_present: bool,
    tailscale_installed: bool,
    tailscale_active: bool,
) -> RemoteSecurityReport {
    RemoteSecurityReport {
        sshd_active,
        ssh_agent_socket_present,
        tailscale_installed,
        tailscale_active,
        ..RemoteSecurityReport::default()
    }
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
fn ssh_badge_state_covers_full_matrix_with_single_language_copy() {
    for installed in [None, Some(false), Some(true)] {
        for active in [false, true] {
            for agent in [false, true] {
                let rep = sample_report(active, agent, false, false);
                for (ipc_loc, des_loc) in LOCALE_PAIRS {
                    let (kind, label) = ssh_badge_state(&rep, installed, ipc_loc);
                    let expected_kind = match installed {
                        None => BadgeKind::Neutral,
                        Some(false) => BadgeKind::Warn,
                        Some(true) if active => BadgeKind::Ok,
                        Some(true) => BadgeKind::Neutral,
                    };
                    assert_eq!(kind, expected_kind);
                    assert_eq!(validate_single_language_copy(des_loc, label), Ok(()));
                }
                let en = ssh_badge_state(&rep, installed, UiLocale::EnUs).1;
                let zh = ssh_badge_state(&rep, installed, UiLocale::ZhCn).1;
                match installed {
                    None => assert_eq!((en, zh), ("Checking…", "检测中…")),
                    Some(false) => assert_eq!((en, zh), ("Not installed", "未安装")),
                    Some(true) if active => assert_eq!((en, zh), ("Active", "运行中")),
                    Some(true) if agent => assert_eq!((en, zh), ("Agent Only", "仅密钥代理")),
                    Some(true) => assert_eq!((en, zh), ("Standby", "待机")),
                }
            }
        }
    }
}

#[test]
fn tailscale_and_portal_badges_cover_full_matrix_with_single_language_copy() {
    for installed in [false, true] {
        for active in [false, true] {
            let rep = sample_report(false, false, installed, active);
            for (ipc_loc, des_loc) in LOCALE_PAIRS {
                let (kind, label) = tailscale_badge_state(&rep, ipc_loc);
                // Check `!tailscale_installed` before `tailscale_active` to match `ssh_badge_state`
                // and `rows.rs` (never show `Ok/Active` alongside the `Find Package` button).
                let expected_kind = if !installed {
                    BadgeKind::Warn
                } else if active {
                    BadgeKind::Ok
                } else {
                    BadgeKind::Neutral
                };
                assert_eq!(kind, expected_kind);
                assert_eq!(validate_single_language_copy(des_loc, label), Ok(()));
            }
        }
    }
    assert_eq!(
        tailscale_badge_state(&sample_report(false, false, false, true), UiLocale::EnUs),
        (BadgeKind::Warn, "Not installed")
    );
    assert_eq!(
        tailscale_badge_state(&sample_report(false, false, false, true), UiLocale::ZhCn),
        (BadgeKind::Warn, "未安装")
    );
    assert_eq!(
        tailscale_badge_state(&sample_report(false, false, true, true), UiLocale::EnUs),
        (BadgeKind::Ok, "Active")
    );
    assert_eq!(
        tailscale_badge_state(&sample_report(false, false, true, true), UiLocale::ZhCn),
        (BadgeKind::Ok, "已在线")
    );
    assert_eq!(
        tailscale_badge_state(&sample_report(false, false, false, false), UiLocale::EnUs),
        (BadgeKind::Warn, "Not installed")
    );
    assert_eq!(
        tailscale_badge_state(&sample_report(false, false, true, false), UiLocale::ZhCn),
        (BadgeKind::Neutral, "待机")
    );

    for (portal_ok, exp_kind, exp_en, exp_zh) in [
        (None, BadgeKind::Neutral, "Checking…", "检测中…"),
        (Some(false), BadgeKind::Warn, "Inactive", "未激活"),
        (Some(true), BadgeKind::Ok, "Active", "运行中"),
    ] {
        assert_eq!(portal_badge_state(portal_ok, UiLocale::EnUs), (exp_kind, exp_en));
        assert_eq!(portal_badge_state(portal_ok, UiLocale::ZhCn), (exp_kind, exp_zh));
        assert_eq!(validate_single_language_copy(DesignLocale::EnUs, exp_en), Ok(()));
        assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, exp_zh), Ok(()));
    }
}

#[test]
fn subtitles_cover_all_state_combinations_and_pass_single_language_audit() {
    for installed in [None, Some(false), Some(true)] {
        for active in [false, true] {
            for agent in [false, true] {
                let rep = sample_report(active, agent, installed.unwrap_or(false), active);
                for (ipc_loc, des_loc) in LOCALE_PAIRS {
                    let s_sub = ssh_subtitle(&rep, installed, ipc_loc);
                    assert!(!s_sub.is_empty());
                    assert_eq!(validate_single_language_copy(des_loc, &s_sub), Ok(()));
                }
            }
        }
    }
    for installed in [false, true] {
        for active in [false, true] {
            let rep = sample_report(false, false, installed, active);
            for (ipc_loc, des_loc) in LOCALE_PAIRS {
                let t_sub = tailscale_subtitle(&rep, ipc_loc);
                assert!(!t_sub.is_empty());
                assert_eq!(validate_single_language_copy(des_loc, &t_sub), Ok(()));
            }
        }
    }

    let rep_active = sample_report(true, true, true, true);
    let rep_missing = sample_report(false, false, false, false);
    assert!(ssh_subtitle(&rep_missing, Some(false), UiLocale::EnUs).contains("openssh"));
    assert!(ssh_subtitle(&rep_missing, Some(false), UiLocale::ZhCn).contains("openssh"));
    assert!(ssh_subtitle(&rep_active, Some(true), UiLocale::ZhCn).contains("已挂载"));
    assert!(ssh_subtitle(&rep_active, Some(true), UiLocale::EnUs).contains("Present"));
    assert!(tailscale_subtitle(&rep_missing, UiLocale::EnUs).contains("Not Installed"));
    assert!(tailscale_subtitle(&rep_missing, UiLocale::ZhCn).contains("未安装"));
    assert!(tailscale_subtitle(&rep_active, UiLocale::ZhCn).contains("已在线"));
    assert!(tailscale_subtitle(&rep_active, UiLocale::EnUs).contains("Online"));

    // Match `tailscale_badge_state`: mask `tailscale_active` behind `rep.tailscale_installed` so
    // an inconsistent `(!installed, active)` report never claims "Online" alongside "Not Installed".
    let rep_inconsistent = sample_report(false, false, false, true);
    let inc_en = tailscale_subtitle(&rep_inconsistent, UiLocale::EnUs);
    let inc_zh = tailscale_subtitle(&rep_inconsistent, UiLocale::ZhCn);
    assert!(inc_en.contains("Not Installed") && inc_en.contains("Standby"));
    assert!(!inc_en.contains("Online"));
    assert!(inc_zh.contains("未安装") && inc_zh.contains("未连接"));
    assert!(!inc_zh.contains("已在线"));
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

            let toast_on = remote_service_toggled_toast(svc, true, ipc_loc);
            let toast_off = remote_service_toggled_toast(svc, false, ipc_loc);
            assert_ne!(toast_on, toast_off);
            toasts.insert(toast_on);
            toasts.insert(toast_off);

            for s in [tip_on, tip_off, h_on, b_on, a_on, h_off, b_off, a_off, toast_on, toast_off] {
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
fn error_formatters_sanitize_hostile_payloads_bound_length_and_localize_fallbacks() {
    let mut invisible_only = String::new();
    invisible_only.extend(ALL_17_BIDI_INVISIBLE);
    invisible_only.extend(all_65_c0_del_c1_controls());
    invisible_only.extend(NON_CONTROL_UNICODE_WS_18);

    assert_eq!(sanitize_error_or_unknown("", UiLocale::ZhCn), "未知错误");
    assert_eq!(sanitize_error_or_unknown("", UiLocale::EnUs), "unknown error");
    assert_eq!(sanitize_error_or_unknown("   ", UiLocale::EnUs), "unknown error");
    let fallback_zh = sanitize_error_or_unknown(&invisible_only, UiLocale::ZhCn);
    let fallback_en = sanitize_error_or_unknown(&invisible_only, UiLocale::EnUs);
    assert_eq!(fallback_zh, "未知错误");
    assert_eq!(fallback_en, "unknown error");
    assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &fallback_zh), Ok(()));
    assert_eq!(validate_single_language_copy(DesignLocale::EnUs, &fallback_en), Ok(()));

    let hostile_variants = [
        SystemOpsError::CommandFailed("systemctl: unit\u{202E}\n\x1b[31mfailed\x1b[0m".into()),
        SystemOpsError::PermissionDenied("polkit\u{2066}\t\r\ncancelled\u{FEFF}".into()),
        SystemOpsError::Validation("invalid\u{061C}\u{0007}unit\u{3000}name".into()),
        SystemOpsError::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "denied\u{202E}\u{0085}\u{2007}socket",
        )),
    ];
    for err in &hostile_variants {
        for msg in [
            format_remote_toggle_error(err, UiLocale::ZhCn),
            format_remote_toggle_error(err, UiLocale::EnUs),
            format_portal_restart_error(err, UiLocale::ZhCn),
            format_portal_restart_error(err, UiLocale::EnUs),
        ] {
            for ch in ALL_17_BIDI_INVISIBLE {
                assert!(!msg.contains(ch), "leaked bidi U+{:04X}", ch as u32);
            }
            for ch in all_65_c0_del_c1_controls() {
                assert!(!msg.contains(ch), "leaked ctrl U+{:04X}", ch as u32);
            }
            for ws in NON_CONTROL_UNICODE_WS_18 {
                assert!(!msg.contains(ws), "leaked unicode ws U+{:04X}", ws as u32);
            }
        }
    }

    let empty_err = SystemOpsError::CommandFailed(String::new());
    let empty_toggle_zh = format_remote_toggle_error(&empty_err, UiLocale::ZhCn);
    let empty_portal_en = format_portal_restart_error(&empty_err, UiLocale::EnUs);
    assert!(empty_toggle_zh.starts_with("切换远程服务失败：") && empty_toggle_zh.ends_with("command failed:"));
    assert!(empty_portal_en.starts_with("Failed restarting desktop portal: "));
    assert_eq!(validate_single_language_copy(DesignLocale::EnUs, &empty_portal_en), Ok(()));

    let long_err = SystemOpsError::CommandFailed("错误".repeat(REMOTE_ERROR_MAX_CHARS + 50));
    let toggle_zh = format_remote_toggle_error(&long_err, UiLocale::ZhCn);
    let portal_en = format_portal_restart_error(&long_err, UiLocale::EnUs);
    assert!(toggle_zh.starts_with("切换远程服务失败："));
    assert!(portal_en.starts_with("Failed restarting desktop portal: "));
    assert!(toggle_zh.ends_with('…'));
    assert!(portal_en.ends_with('…'));
    assert_eq!(
        toggle_zh.trim_start_matches("切换远程服务失败：").chars().count(),
        REMOTE_ERROR_MAX_CHARS
    );
    assert_eq!(
        portal_en
            .trim_start_matches("Failed restarting desktop portal: ")
            .chars()
            .count(),
        REMOTE_ERROR_MAX_CHARS
    );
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

    // Confirm all-Bidi/whitespace PermissionDenied and Validation errors never leak invisible chars.
    let bidi_only = "\u{202E}\u{2066}\u{200B}\u{3000}\r\n";
    let perm_err = SystemOpsError::PermissionDenied(bidi_only.into());
    for (ipc_loc, des_loc) in LOCALE_PAIRS {
        let toggle_msg = format_remote_toggle_error(&perm_err, ipc_loc);
        let portal_msg = format_portal_restart_error(&perm_err, ipc_loc);
        assert!(!toggle_msg.is_empty() && !portal_msg.is_empty());
        for ch in ALL_17_BIDI_INVISIBLE {
            assert!(!toggle_msg.contains(ch), "leaked bidi U+{:04X}", ch as u32);
            assert!(!portal_msg.contains(ch), "leaked bidi U+{:04X}", ch as u32);
        }
        // Prefix + sanitized error text must remain free of trailing outer whitespace.
        assert_eq!(toggle_msg, toggle_msg.trim());
        assert_eq!(portal_msg, portal_msg.trim());
        let _ = des_loc;
    }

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
