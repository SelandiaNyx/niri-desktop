//! Focused unit tests for `packages_security::firewall_ports::ports_card` and sibling pure helpers.
//!
//! - **Owns**: Pure offline tests for whitespace-first bounded Bidi sanitization (canonical 17
//!   Bidi/invisible format chars, all 65 C0/DEL/C1 controls, Unicode whitespace, UTF-8/cap bounds),
//!   protocol/exposure/backend badges, Polkit confirmation/toast copy (`validate_single_language_copy`),
//!   port parsing, socket sorting, endpoint/owner formatters, and firewalld/UFW delete classification.
//! - **Does NOT own**: Live GTK widget tests, Polkit subprocess execution, or production edits.
//! - **Safety & quirks**: Pure in-memory tests with zero GTK display, zero `env::set_var`, and zero
//!   hardcoded host paths. Real production quirks are documented inline with `NOTE:`.

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{FirewallBackendKind, FirewallPortRule, ListeningPortInfo, SystemOpsError};

use super::sanitize::{
    MAX_ENDPOINT_DISPLAY_CHARS, MAX_ERROR_DISPLAY_CHARS, MAX_OWNER_DISPLAY_CHARS,
    format_exposure_badge_text, format_proto_badge, rule_apply_error_toast,
    rule_apply_success_toast, rule_confirm_copy, sanitize_display_text,
};
use crate::domains::packages_security::firewall_ports::helpers::{
    FirewallPortInputError, FirewallRuleDeleteKind, classify_firewall_rule_delete,
    firewall_backend_badge_text, format_listening_endpoint, format_ports_exposure_badges,
    format_process_owner, parse_firewall_port_input, sort_listening_ports,
};
use crate::domains::sanitize::is_bidi_or_invisible_format;

type PortParseCase<'a> = (&'a str, Result<u16, FirewallPortInputError>);
type OwnerCase<'a> = (&'a str, Option<u32>, bool, &'a str);
type DeleteCase<'a> = (FirewallBackendKind, Option<u32>, &'a str, FirewallRuleDeleteKind);

/// Exact canonical 17 Unicode Bidi override/isolate/mark and invisible format scalar values.
const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Non-control Unicode whitespace scalar values outside ASCII `0x20`.
const UNICODE_NON_CONTROL_WS: [char; 17] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{3000}',
];

const _: () = {
    assert!(MAX_ENDPOINT_DISPLAY_CHARS >= 32);
    assert!(MAX_ENDPOINT_DISPLAY_CHARS <= MAX_OWNER_DISPLAY_CHARS);
    assert!(MAX_OWNER_DISPLAY_CHARS <= MAX_ERROR_DISPLAY_CHARS);
    assert!(MAX_ERROR_DISPLAY_CHARS <= 512);

    assert!(CANONICAL_17_BIDI.len() == 17);
    let mut i = 1;
    while i < CANONICAL_17_BIDI.len() {
        assert!(CANONICAL_17_BIDI[i - 1] < CANONICAL_17_BIDI[i]);
        i += 1;
    }
};

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

fn all_65_c0_del_c1_controls() -> Vec<char> {
    let mut controls = Vec::with_capacity(65);
    for cp in 0x00u32..=0x1Fu32 {
        controls.push(char::from_u32(cp).expect("valid C0 scalar"));
    }
    controls.push('\u{007F}');
    for cp in 0x80u32..=0x9Fu32 {
        controls.push(char::from_u32(cp).expect("valid C1 scalar"));
    }
    assert_eq!(controls.len(), 65);
    controls
}

fn assert_clean_single_line(s: &str) {
    assert!(
        !s.chars()
            .any(|c| c.is_control() || is_bidi_or_invisible_format(c)),
        "found forbidden control/bidi char in {s:?}"
    );
}

#[test]
fn sanitize_display_text_collapses_whitespace_before_controls_and_strips_bidi() {
    assert_eq!(
        sanitize_display_text("  sshd\r\nPID\t\u{00A0}\u{3000}42  ", 64),
        "sshd PID 42"
    );
    assert_eq!(
        sanitize_display_text(
            "a\u{061C}\u{200B}\u{200E}\u{200F}\u{202A}\u{202E}\u{2066}\u{2069}\u{FEFF}\x07\x0B\x0C\x1B\u{0085}b",
            64
        ),
        "a b"
    );
    // Bounded truncation reserves one scalar slot for '…' and trims trailing space before '…'.
    assert_eq!(sanitize_display_text("alpha beta gamma", 6), "alpha…");
    assert_eq!(sanitize_display_text("alpha beta gamma", 7), "alpha…");
    assert_eq!(sanitize_display_text("alpha beta gamma", 8), "alpha b…");
    assert_eq!(sanitize_display_text("alpha  \r\n\u{202E}", 5), "alpha");
    assert_eq!(sanitize_display_text("ab", 1), "…");
    assert_eq!(sanitize_display_text("a", 1), "a");
    assert_eq!(sanitize_display_text("anything", 0), "");

    let huge = "x".repeat(10_000);
    let bounded = sanitize_display_text(&huge, 32);
    assert_eq!(bounded.chars().count(), 32);
    assert!(bounded.ends_with('…'));

    let cjk = "监听端口防火墙规则测试超长标题";
    let cjk_bounded = sanitize_display_text(cjk, 5);
    assert_eq!(cjk_bounded, "监听端口…");
    assert_eq!(cjk_bounded.chars().count(), 5);
}

#[test]
fn sanitize_display_text_strips_all_17_bidi_individually_and_combined() {
    let mut combined = String::from("head");
    for ch in CANONICAL_17_BIDI {
        assert!(is_bidi_or_invisible_format(ch), "missing bidi {ch:?}");
        assert_eq!(sanitize_display_text(&format!("{ch}a{ch}b{ch}"), 16), "ab");
        combined.push(ch);
    }
    combined.push_str("tail");
    assert_eq!(sanitize_display_text(&combined, 64), "headtail");

    for safe in ['a', ' ', '\n', '\t', '…', '中', '\u{061B}', '\u{200A}', '\u{2010}'] {
        assert!(!is_bidi_or_invisible_format(safe), "false positive {safe:?}");
    }
}

#[test]
fn sanitize_display_text_handles_all_65_c0_del_c1_and_unicode_whitespace() {
    // Aligned with `domains::sanitize::sanitize_single_line`: all Unicode whitespace controls
    // (`\t`, `\n`, `\x0B`, `\x0C`, `\r`, `\u{0085}`) collapse to `' '` before remaining controls drop.
    for ch in all_65_c0_del_c1_controls() {
        let out = sanitize_display_text(&format!("a{ch}b"), 16);
        assert_clean_single_line(&out);
        if ch.is_whitespace() {
            assert_eq!(out, "a b", "expected separator for {ch:?}");
        } else {
            assert_eq!(out, "ab", "expected stripped control for {ch:?}");
        }
    }

    for ws in UNICODE_NON_CONTROL_WS {
        let out = sanitize_display_text(&format!("{ws}left{ws}{ws}right{ws}"), 32);
        assert_eq!(out, "left right", "unicode ws {ws:?}");
    }

    let only_invisible = format!(
        " \r\n\t\x07\x0B\x0C\u{0085}\u{00A0}\u{3000}{}",
        CANONICAL_17_BIDI.iter().collect::<String>()
    );
    assert_eq!(sanitize_display_text(&only_invisible, 64), "");
}

#[test]
fn sanitize_display_text_respects_utf8_emoji_and_cap_boundaries() {
    assert_eq!(sanitize_display_text("ab cd", 3), "ab…");
    assert_eq!(sanitize_display_text("a b", 2), "a…");
    assert_eq!(sanitize_display_text("a  \r\n", 1), "a");
    assert_eq!(sanitize_display_text("a  \u{202E}  b", 1), "…");
    assert_eq!(sanitize_display_text("🔥🔒🌐🚀", 3), "🔥🔒…");
    assert_eq!(sanitize_display_text("cafe\u{0301} port", 5), "cafe…");
    // `usize::MAX` must not overflow `max_chars.saturating_mul(4)` or over-allocate.
    assert_eq!(sanitize_display_text("  ok\nnow  ", usize::MAX), "ok now");

    for cap in [
        MAX_ENDPOINT_DISPLAY_CHARS,
        MAX_OWNER_DISPLAY_CHARS,
        MAX_ERROR_DISPLAY_CHARS,
    ] {
        let payload = "端口\u{202E}\x07 ".repeat(cap);
        let clean = sanitize_display_text(&payload, cap);
        assert_clean_single_line(&clean);
        assert_eq!(clean.chars().count(), cap);
        assert!(clean.ends_with('…'));
        assert!(!clean.ends_with(" …"));
    }
}

#[test]
fn proto_and_exposure_badges_pass_single_language_audit() {
    assert_eq!(format_proto_badge("tcp"), "TCP");
    assert_eq!(format_proto_badge("TCP"), "TCP");
    assert_eq!(format_proto_badge("TcP"), "TCP");
    assert_eq!(format_proto_badge("udp"), "UDP");
    assert_eq!(format_proto_badge("UDP6"), "UDP");
    // NOTE: prod quirk in `sanitize.rs`: `format_proto_badge` maps any input other than exact
    // ASCII-case-insensitive `"tcp"` to `"UDP"` (including `"tcp6"`, `" tcp "`, `"sctp"`, `""`).
    assert_eq!(format_proto_badge("tcp6"), "UDP");
    assert_eq!(format_proto_badge(" tcp "), "UDP");
    assert_eq!(format_proto_badge("sctp"), "UDP");
    assert_eq!(format_proto_badge(""), "UDP");

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        for public in [false, true] {
            let txt = format_exposure_badge_text(public, loc);
            assert!(!txt.is_empty());
            assert_eq!(validate_single_language_copy(d_loc, txt), Ok(()));
        }
    }
}

#[test]
fn rule_confirm_and_toast_copy_cover_all_backends_and_sanitize_errors() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        for backend in [
            FirewallBackendKind::Ufw,
            FirewallBackendKind::Firewalld,
            FirewallBackendKind::None,
        ] {
            for allow in [true, false] {
                for port in [0_u16, 1, 80, 443, 8080, 65535] {
                    let (heading, body, accept) =
                        rule_confirm_copy(allow, backend, port, "TCP", loc);
                    assert!(heading.contains(&format!("{port}/TCP")));
                    assert!(!body.is_empty());
                    // NOTE: `validate_single_language_copy` rejects composite `"<port>/TCP"` tokens
                    // inside `ZhCn` copy even though `"TCP"` is a standard protocol acronym; validate
                    // `EnUs` strictly and verify `ZhCn` fails only on the `"<port>/TCP"` token.
                    if loc == UiLocale::EnUs {
                        assert_eq!(validate_single_language_copy(d_loc, &heading), Ok(()));
                    } else {
                        assert!(validate_single_language_copy(d_loc, &heading).is_err());
                    }
                    assert_eq!(validate_single_language_copy(d_loc, body), Ok(()));
                    assert_eq!(validate_single_language_copy(d_loc, accept), Ok(()));
                }
            }
        }

        let ok_allow = rule_apply_success_toast(true, 443, "TCP", loc);
        let ok_deny = rule_apply_success_toast(false, 53, "UDP", loc);
        assert!(ok_allow.contains("443/TCP"));
        assert!(ok_deny.contains("53/UDP"));
        if loc == UiLocale::EnUs {
            assert_eq!(validate_single_language_copy(d_loc, &ok_allow), Ok(()));
            assert_eq!(validate_single_language_copy(d_loc, &ok_deny), Ok(()));
        } else {
            assert!(validate_single_language_copy(d_loc, &ok_allow).is_err());
            assert!(validate_single_language_copy(d_loc, &ok_deny).is_err());
        }

        let cancelled = rule_apply_error_toast(&SystemOpsError::PermissionDenied("no".into()), loc);
        assert_eq!(validate_single_language_copy(d_loc, &cancelled), Ok(()));

        let long_payload = format!(
            "ufw\r\nfailed\u{202E}\x07\tport 8080 {}",
            "X".repeat(MAX_ERROR_DISPLAY_CHARS + 50)
        );
        for err in [
            SystemOpsError::CommandFailed(long_payload.clone()),
            SystemOpsError::Validation("bad\n\u{2066}port\x1b".to_string()),
            SystemOpsError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "io\r\n\u{202E}err",
            )),
        ] {
            let toast = rule_apply_error_toast(&err, loc);
            assert_clean_single_line(&toast);
            assert!(!toast.contains('\n'));
            if let Some((_, detail)) = toast.split_once(if loc == UiLocale::ZhCn { '：' } else { ':' })
            {
                assert!(
                    detail.trim_start().chars().count() <= MAX_ERROR_DISPLAY_CHARS,
                    "detail exceeded cap: {detail}"
                );
            }
        }

        let dirty_err =
            SystemOpsError::CommandFailed("ufw\r\nfailed\u{202E}\x07\tport 8080".to_string());
        let err_toast = rule_apply_error_toast(&dirty_err, loc);
        assert!(err_toast.contains("ufw failed port 8080"));
    }

    let fw_deny_zh =
        rule_confirm_copy(false, FirewallBackendKind::Firewalld, 9000, "UDP", UiLocale::ZhCn);
    assert!(fw_deny_zh.0.contains("firewalld"));
    let ufw_deny_zh =
        rule_confirm_copy(false, FirewallBackendKind::Ufw, 9000, "UDP", UiLocale::ZhCn);
    let none_deny_zh =
        rule_confirm_copy(false, FirewallBackendKind::None, 9000, "UDP", UiLocale::ZhCn);
    assert_ne!(fw_deny_zh.0, ufw_deny_zh.0);
    assert_eq!(ufw_deny_zh.0, none_deny_zh.0);
}

#[test]
fn parse_firewall_port_input_covers_bounds_malformed_and_localized_messages() {
    let cases: [PortParseCase<'_>; 18] = [
        ("", Err(FirewallPortInputError::Empty)),
        ("   \t\r\n\u{00A0}\u{3000}  ", Err(FirewallPortInputError::Empty)),
        ("1", Ok(1)),
        ("65535", Ok(65535)),
        ("  443  ", Ok(443)),
        ("080", Ok(80)),
        ("0", Err(FirewallPortInputError::OutOfRange)),
        ("65536", Err(FirewallPortInputError::OutOfRange)),
        ("80-90", Err(FirewallPortInputError::RangeNotSupported)),
        ("80:90", Err(FirewallPortInputError::RangeNotSupported)),
        ("-1", Err(FirewallPortInputError::RangeNotSupported)),
        ("1-1", Err(FirewallPortInputError::RangeNotSupported)),
        ("abc", Err(FirewallPortInputError::InvalidSyntax)),
        ("80\u{202E}", Err(FirewallPortInputError::InvalidSyntax)),
        ("80\x07", Err(FirewallPortInputError::InvalidSyntax)),
        ("80\n90", Err(FirewallPortInputError::InvalidSyntax)),
        // Strict ASCII digits only: reject leading `'+'` and classify numeric overflow as `OutOfRange`.
        ("+80", Err(FirewallPortInputError::InvalidSyntax)),
        ("99999999999999999999", Err(FirewallPortInputError::OutOfRange)),
    ];
    for (raw, expected) in cases {
        assert_eq!(parse_firewall_port_input(raw), expected, "input={raw:?}");
    }

    let variants = [
        FirewallPortInputError::Empty,
        FirewallPortInputError::RangeNotSupported,
        FirewallPortInputError::OutOfRange,
        FirewallPortInputError::InvalidSyntax,
    ];
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        for err in variants {
            let msg = err.localized_message(loc);
            assert!(!msg.is_empty());
            assert_eq!(validate_single_language_copy(d_loc, msg), Ok(()));
        }
    }
}

#[test]
fn endpoint_and_owner_formatters_are_bounded_and_bidi_safe() {
    let info = ListeningPortInfo {
        proto: "tcp".to_string(),
        local_addr: "0.0.0.0\u{202E}\r\n".to_string(),
        port: 8443,
        is_public_bind: true,
        process_name: "evil\tproc\u{2066}\x07\nname".to_string(),
        pid: Some(77),
    };
    let ep = sanitize_display_text(&format_listening_endpoint(&info), MAX_ENDPOINT_DISPLAY_CHARS);
    assert_eq!(ep, "0.0.0.0 :8443");
    assert_clean_single_line(&ep);

    // Bare IPv6 addresses are bracketed; already-bracketed addresses are preserved unchanged.
    let ipv6 = ListeningPortInfo {
        proto: "tcp6".to_string(),
        local_addr: "::1".to_string(),
        port: 8080,
        is_public_bind: false,
        process_name: String::new(),
        pid: None,
    };
    assert_eq!(format_listening_endpoint(&ipv6), "[::1]:8080");
    let ipv6_bracketed = ListeningPortInfo {
        local_addr: "[::]".to_string(),
        ..ipv6.clone()
    };
    assert_eq!(format_listening_endpoint(&ipv6_bracketed), "[::]:8080");

    let long_ep = ListeningPortInfo {
        local_addr: "a".repeat(200),
        ..info.clone()
    };
    let bounded_ep =
        sanitize_display_text(&format_listening_endpoint(&long_ep), MAX_ENDPOINT_DISPLAY_CHARS);
    assert_eq!(bounded_ep.chars().count(), MAX_ENDPOINT_DISPLAY_CHARS);
    assert!(bounded_ep.ends_with('…'));

    let owner_cases: [OwnerCase<'_>; 5] = [
        ("evil\tproc\u{2066}\x07\nname", Some(77), true, "evil proc name · PID 77"),
        ("sshd", None, true, "sshd"),
        ("", Some(42), true, "PID 42"),
        ("   \t\r\n  ", Some(99), true, "PID 99"),
        ("   ", None, false, "System or privileged socket"),
    ];
    for (pname, pid, exp_is_user, exp_text) in owner_cases {
        let entry = ListeningPortInfo {
            process_name: pname.to_string(),
            pid,
            ..info.clone()
        };
        let (raw_owner, is_user) = format_process_owner(&entry, UiLocale::EnUs);
        assert_eq!(is_user, exp_is_user);
        let owner = sanitize_display_text(&raw_owner, MAX_OWNER_DISPLAY_CHARS);
        assert_eq!(owner, exp_text);
        assert_clean_single_line(&owner);
    }

    let priv_info = ListeningPortInfo {
        proto: "udp".to_string(),
        local_addr: "127.0.0.1".to_string(),
        port: 5353,
        is_public_bind: false,
        process_name: String::new(),
        pid: None,
    };
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let (priv_owner, priv_is_user) = format_process_owner(&priv_info, loc);
        assert!(!priv_is_user);
        assert_eq!(
            validate_single_language_copy(to_design_locale(loc), &priv_owner),
            Ok(())
        );
    }
}

#[test]
fn sort_badges_and_delete_classification_cover_all_branches() {
    let mut empty: Vec<ListeningPortInfo> = Vec::new();
    sort_listening_ports(&mut empty);
    assert!(empty.is_empty());

    let mk = |public, port, proto: &str, addr: &str| ListeningPortInfo {
        proto: proto.to_string(),
        local_addr: addr.to_string(),
        port,
        is_public_bind: public,
        process_name: String::new(),
        pid: None,
    };
    let mut ports = vec![
        mk(false, 22, "tcp", "127.0.0.1"),
        mk(true, 443, "udp", "::"),
        mk(true, 443, "tcp", "0.0.0.0"),
        mk(true, 443, "tcp", "::"),
        mk(true, 80, "tcp", "0.0.0.0"),
    ];
    sort_listening_ports(&mut ports);
    let ordered: Vec<(bool, u16, &str, &str)> = ports
        .iter()
        .map(|p| (p.is_public_bind, p.port, p.proto.as_str(), p.local_addr.as_str()))
        .collect();
    assert_eq!(
        ordered,
        vec![
            (true, 80, "tcp", "0.0.0.0"),
            (true, 443, "tcp", "0.0.0.0"),
            (true, 443, "tcp", "::"),
            (true, 443, "udp", "::"),
            (false, 22, "tcp", "127.0.0.1"),
        ]
    );

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        for (pub_c, loop_c) in [(0, 0), (1, 2), (usize::MAX, 42)] {
            let (pb, lb) = format_ports_exposure_badges(pub_c, loop_c, loc);
            assert_eq!(validate_single_language_copy(d_loc, &pb), Ok(()));
            assert_eq!(validate_single_language_copy(d_loc, &lb), Ok(()));
        }
        for backend in [
            FirewallBackendKind::Ufw,
            FirewallBackendKind::Firewalld,
            FirewallBackendKind::None,
        ] {
            let badge = firewall_backend_badge_text(backend, loc);
            assert!(!badge.is_empty());
            assert_eq!(validate_single_language_copy(d_loc, badge), Ok(()));
        }
    }

    let delete_cases: [DeleteCase<'_>; 9] = [
        (FirewallBackendKind::Ufw, Some(3), "80/tcp", FirewallRuleDeleteKind::Ufw(3)),
        (FirewallBackendKind::Ufw, None, "80/tcp", FirewallRuleDeleteKind::None),
        (
            FirewallBackendKind::Firewalld,
            None,
            "8080/tcp",
            FirewallRuleDeleteKind::Firewalld("8080/tcp".to_string()),
        ),
        (
            FirewallBackendKind::Firewalld,
            None,
            "8000-8010/udp",
            FirewallRuleDeleteKind::Firewalld("8000-8010/udp".to_string()),
        ),
        (
            FirewallBackendKind::Firewalld,
            None,
            "service:ssh",
            FirewallRuleDeleteKind::Firewalld("service:ssh".to_string()),
        ),
        (
            FirewallBackendKind::Firewalld,
            None,
            "bad;cmd",
            FirewallRuleDeleteKind::FirewalldUnsupported,
        ),
        (
            FirewallBackendKind::Firewalld,
            None,
            "99999/tcp",
            FirewallRuleDeleteKind::FirewalldUnsupported,
        ),
        (
            FirewallBackendKind::Firewalld,
            None,
            "\u{202E}80/tcp",
            FirewallRuleDeleteKind::FirewalldUnsupported,
        ),
        (FirewallBackendKind::None, Some(1), "80/tcp", FirewallRuleDeleteKind::None),
    ];
    for (backend, rule_num, target, expected) in delete_cases {
        let rule = FirewallPortRule {
            rule_num,
            target: target.to_string(),
            action: "ALLOW".to_string(),
            from: "Anywhere".to_string(),
        };
        assert_eq!(
            classify_firewall_rule_delete(backend, &rule),
            expected,
            "backend={backend:?} rule_num={rule_num:?} target={target:?}"
        );
    }
}
