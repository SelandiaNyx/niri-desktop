//! Focused unit tests for `packages_security::firewall_ports::ports_rules_refresh`.
//!
//! - **Owns**: Pure-Rust tests for 4-state firewall badge/empty copy purity, canonical 17-char
//!   Bidi/control sanitization and scalar bounding, malformed port/rule input rejection, delete
//!   classification, and `ufw`/`firewalld` parser + Polkit argument builder edge cases.
//! - **Does NOT own**: Live GTK widget tests, async runtime tests, or `pkexec` execution.

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FirewallBackendKind, FirewallPortRule, build_apply_firewall_port_rule_args,
    build_delete_firewalld_port_rule_args, build_delete_ufw_rule_args, parse_firewalld_list_ports,
    parse_ufw_status_numbered, parse_ufw_user_rules,
};

use super::super::helpers::{
    FirewallPortInputError, FirewallRuleDeleteKind, classify_firewall_rule_delete,
    firewall_backend_badge_text, format_listening_endpoint, format_ports_exposure_badges,
    format_process_owner, parse_firewall_port_input, sort_listening_ports,
};
use super::empty_and_install::{
    empty_rules_message, firewall_state_badge_spec, sanitize_rule_display_text,
};
use niridesk_sys::ListeningPortInfo;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-ASCII, non-control Unicode whitespace scalar values (`char::is_whitespace() && !is_control() && != ' '`).
const ALL_18_NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

#[test]
fn firewall_state_badges_and_empty_messages_pass_single_language_audit() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        for backend in [
            FirewallBackendKind::None,
            FirewallBackendKind::Ufw,
            FirewallBackendKind::Firewalld,
        ] {
            for active in [false, true] {
                let (badge, _) = firewall_state_badge_spec(backend, active, loc);
                let msg = empty_rules_message(backend, active, loc);
                assert_eq!(validate_single_language_copy(d_loc, badge), Ok(()));
                assert_eq!(validate_single_language_copy(d_loc, msg), Ok(()));
            }
        }
    }
}

#[test]
fn sanitize_rule_display_text_strips_bidi_controls_and_caps_length() {
    assert_eq!(
        sanitize_rule_display_text("  443/tcp\u{202E}\u{0007}\t  ALLOW  ", 32),
        "443/tcp ALLOW"
    );
    let capped = sanitize_rule_display_text(&"x".repeat(100), 16);
    assert_eq!(capped.chars().count(), 16);
    assert!(capped.ends_with('…'));
}

#[test]
fn firewall_four_state_badges_empty_messages_and_errors_are_distinct_and_pure() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);

        // 1. Unavailable (`None` stays unavailable with no CSS tone even if `active` is true).
        let (unavail_off, cls_off) =
            firewall_state_badge_spec(FirewallBackendKind::None, false, loc);
        let (unavail_on, cls_on) = firewall_state_badge_spec(FirewallBackendKind::None, true, loc);
        assert_eq!(unavail_off, unavail_on);
        assert_eq!(cls_off, None);
        assert_eq!(cls_on, None);

        // UFW file state cannot prove that live rules are loaded.
        let (ufw_on, ufw_on_cls) = firewall_state_badge_spec(FirewallBackendKind::Ufw, true, loc);
        let (fwd_on, fwd_on_cls) =
            firewall_state_badge_spec(FirewallBackendKind::Firewalld, true, loc);
        assert_ne!(ufw_on, fwd_on);
        assert_eq!(ufw_on_cls, None);
        assert_eq!(fwd_on_cls, Some("nd-badge-ok"));

        // 3 & 4. Inactive (`Ufw` and `Firewalld` render warn badge and backend-specific guidance).
        let (ufw_off, ufw_off_cls) =
            firewall_state_badge_spec(FirewallBackendKind::Ufw, false, loc);
        let (fwd_off, fwd_off_cls) =
            firewall_state_badge_spec(FirewallBackendKind::Firewalld, false, loc);
        assert_ne!(ufw_off, fwd_off);
        assert_eq!(ufw_off_cls, None);
        assert_eq!(fwd_off_cls, Some("nd-badge-warn"));

        assert_ne!(unavail_off, ufw_on);
        assert_ne!(ufw_on, ufw_off);
        assert_ne!(unavail_off, ufw_off);

        let msg_ufw_off = empty_rules_message(FirewallBackendKind::Ufw, false, loc);
        let msg_fwd_off = empty_rules_message(FirewallBackendKind::Firewalld, false, loc);
        let msg_ufw_on = empty_rules_message(FirewallBackendKind::Ufw, true, loc);
        let msg_fwd_on = empty_rules_message(FirewallBackendKind::Firewalld, true, loc);
        let msg_none_off = empty_rules_message(FirewallBackendKind::None, false, loc);
        let msg_none_on = empty_rules_message(FirewallBackendKind::None, true, loc);

        assert!(msg_ufw_off.contains("UFW"));
        assert!(msg_fwd_off.contains("firewalld"));
        assert_ne!(msg_ufw_off, msg_fwd_off);
        assert_ne!(msg_ufw_off, msg_ufw_on);
        assert_ne!(msg_fwd_off, msg_fwd_on);
        assert_ne!(msg_ufw_on, msg_fwd_on);
        assert_eq!(msg_ufw_on, msg_none_off);
        assert_eq!(msg_none_off, msg_none_on);

        for bk in [
            FirewallBackendKind::None,
            FirewallBackendKind::Ufw,
            FirewallBackendKind::Firewalld,
        ] {
            assert_eq!(
                validate_single_language_copy(d_loc, firewall_backend_badge_text(bk, loc)),
                Ok(())
            );
        }

        let err_msgs = [
            FirewallPortInputError::Empty,
            FirewallPortInputError::RangeNotSupported,
            FirewallPortInputError::OutOfRange,
            FirewallPortInputError::InvalidSyntax,
        ]
        .map(|e| e.localized_message(loc));
        for (i, msg) in err_msgs.iter().enumerate() {
            assert_eq!(validate_single_language_copy(d_loc, msg), Ok(()));
            for other in &err_msgs[i + 1..] {
                assert_ne!(msg, other);
            }
        }
    }
}

#[test]
fn sanitize_rule_display_text_strips_all_17_bidi_c0_c1_and_respects_scalar_cap() {
    for ch in ALL_17_BIDI_CHARS {
        let wrapped = format!("a{ch}b");
        assert_eq!(
            sanitize_rule_display_text(&wrapped, 16),
            "ab",
            "char {ch:?}"
        );
        assert_eq!(sanitize_rule_display_text(&ch.to_string(), 16), "");
    }

    // `\r`/`\n`/`\t` and non-control Unicode spaces collapse to single ASCII `' '`.
    assert_eq!(
        sanitize_rule_display_text("80/tcp\r\n\t\u{00A0}\u{2003}\u{3000}ALLOW\nIN", 64),
        "80/tcp ALLOW IN"
    );
    // Whitespace controls (`\x0B`, `\x0C`, `\u{0085}`) collapse to `' '`; other C0/C1 controls drop.
    assert_eq!(
        sanitize_rule_display_text("a\x00\x07\x0B\x0C\x1B\x7F\u{0085}\u{009B}b", 64),
        "a b"
    );
    assert_eq!(
        sanitize_rule_display_text(" \r\n\t\u{00A0}\u{202E}\x07 ", 32),
        ""
    );
    assert_eq!(sanitize_rule_display_text("443/tcp", 0), "");

    // Truncation appends `'…'` and trims any trailing space immediately before it.
    assert_eq!(sanitize_rule_display_text("abc def", 4), "abc…");
    assert_eq!(sanitize_rule_display_text("abc def", 5), "abc…");
    // Invisible Bidi chars do not consume the scalar budget.
    assert_eq!(sanitize_rule_display_text("a\u{202E}\u{200B}b", 2), "ab");
    // Multi-byte CJK scalars are counted by `char`, never truncated mid-code-point.
    assert_eq!(sanitize_rule_display_text("防火墙规则限制", 3), "防火…");
    let capped_summary = sanitize_rule_display_text(&"限".repeat(200), 120);
    assert_eq!(capped_summary.chars().count(), 120);
    assert!(capped_summary.ends_with('…'));
}

#[test]
fn parse_firewall_port_input_handles_boundaries_and_malformed_strings() {
    assert_eq!(parse_firewall_port_input("1"), Ok(1));
    assert_eq!(parse_firewall_port_input("65535"), Ok(65535));
    assert_eq!(parse_firewall_port_input(" \t80\r\n "), Ok(80));
    assert_eq!(parse_firewall_port_input("0080"), Ok(80));

    for empty in ["", "   ", "\t\r\n"] {
        assert_eq!(
            parse_firewall_port_input(empty),
            Err(FirewallPortInputError::Empty)
        );
    }
    for range_like in ["80:90", "80-90", ":80", "80-", "-1", "8000-8000"] {
        assert_eq!(
            parse_firewall_port_input(range_like),
            Err(FirewallPortInputError::RangeNotSupported),
            "range_like={range_like:?}"
        );
    }
    for out_of_range in ["0", "0000", "65536", "4294967295", "4294967296"] {
        assert_eq!(
            parse_firewall_port_input(out_of_range),
            Err(FirewallPortInputError::OutOfRange),
            "out_of_range={out_of_range:?}"
        );
    }
    for invalid in [
        "80/tcp",
        "80\u{202E}",
        "80 81",
        "ssh",
        "80.0",
        "８０",
        "80;whoami",
    ] {
        assert_eq!(
            parse_firewall_port_input(invalid),
            Err(FirewallPortInputError::InvalidSyntax),
            "invalid={invalid:?}"
        );
    }
}

#[test]
fn classify_delete_and_polkit_arg_builders_reject_malformed_targets() {
    let mk_rule = |rule_num: Option<u32>, target: &str| FirewallPortRule {
        rule_num,
        target: target.to_string(),
        action: "ALLOW".to_string(),
        from: "Anywhere".to_string(),
    };

    // Backend `None` and unnumbered UFW rules never offer delete actions.
    assert_eq!(
        classify_firewall_rule_delete(FirewallBackendKind::None, &mk_rule(Some(1), "22/tcp")),
        FirewallRuleDeleteKind::None
    );
    assert_eq!(
        classify_firewall_rule_delete(FirewallBackendKind::Ufw, &mk_rule(None, "22/tcp")),
        FirewallRuleDeleteKind::None
    );
    // Classifier preserves `Some(0)`, while Polkit arg builder hard-rejects rule 0.
    assert_eq!(
        classify_firewall_rule_delete(FirewallBackendKind::Ufw, &mk_rule(Some(0), "22/tcp")),
        FirewallRuleDeleteKind::Ufw(0)
    );
    assert!(build_delete_ufw_rule_args(0).is_err());
    assert!(build_delete_ufw_rule_args(5).is_err());

    // Valid firewalld targets pass both classification and Polkit arg construction.
    for valid in [
        "443/tcp",
        "53/udp",
        "8000-8010/tcp",
        "service:ssh",
        "service:mdns",
    ] {
        assert_eq!(
            classify_firewall_rule_delete(FirewallBackendKind::Firewalld, &mk_rule(None, valid)),
            FirewallRuleDeleteKind::Firewalld(valid.to_string()),
            "valid={valid:?}"
        );
        assert!(build_delete_firewalld_port_rule_args(valid).is_ok());
    }

    // Malformed, out-of-range, unsupported-proto, and injection targets must be rejected.
    for bad in [
        "",
        "   ",
        "0/tcp",
        "65536/tcp",
        "80/TCP",
        "80/sctp",
        "80/icmp",
        "8010-8000/tcp",
        "1-2-3/tcp",
        "80-/tcp",
        "-80/tcp",
        "80/tcp;rm -rf /",
        "service:",
        "service:-bad",
        "service:.hidden",
        "service:foo;bar",
        "service:ssh\u{202E}",
    ] {
        assert_eq!(
            classify_firewall_rule_delete(FirewallBackendKind::Firewalld, &mk_rule(None, bad)),
            FirewallRuleDeleteKind::FirewalldUnsupported,
            "bad={bad:?}"
        );
        assert!(
            build_delete_firewalld_port_rule_args(bad).is_err(),
            "bad={bad:?}"
        );
    }

    // Apply-rule arg builder validates backend, port bounds, and lowercase tcp/udp proto.
    assert!(
        build_apply_firewall_port_rule_args(FirewallBackendKind::None, 80, "tcp", true).is_err()
    );
    assert!(build_apply_firewall_port_rule_args(FirewallBackendKind::Ufw, 0, "tcp", true).is_err());
    assert!(
        build_apply_firewall_port_rule_args(FirewallBackendKind::Ufw, 80, "TCP", true).is_err()
    );
    assert!(
        build_apply_firewall_port_rule_args(FirewallBackendKind::Ufw, 80, "sctp", true).is_err()
    );
    assert!(
        build_apply_firewall_port_rule_args(FirewallBackendKind::Firewalld, 443, "udp", false)
            .is_ok()
    );
    assert_eq!(
        build_apply_firewall_port_rule_args(FirewallBackendKind::Ufw, 443, "tcp", false)
            .expect("valid ufw deny"),
        vec!["ufw", "deny", "443/tcp"]
    );
}

#[test]
fn firewall_rule_parsers_skip_malformed_lines_and_sanitize_bidi_payloads() {
    let ufw_raw = "\
Status: ACTIVE
To                         Action      From
--                         ------      ----
[0] 22/tcp                 ALLOW IN    Anywhere
[abc] 80/tcp               ALLOW IN    Anywhere
[] 443/tcp                 ALLOW IN    Anywhere
[1] missing_action
[2]                        ALLOW IN    Anywhere
[3] 443/tcp\u{202E}\x07\t  ALLOW IN    10.0.0.0/8 # corporate vpn
[4] 8080/tcp               LIMIT IN    Anywhere (v6)
";
    let snap = parse_ufw_status_numbered(ufw_raw);
    assert_eq!(snap.backend, FirewallBackendKind::Ufw);
    assert!(snap.active);
    assert_eq!(snap.rules.len(), 2);
    assert_eq!(snap.rules[0].rule_num, Some(3));
    assert_eq!(snap.rules[0].target, "443/tcp");
    assert_eq!(snap.rules[0].action, "ALLOW IN");
    assert_eq!(snap.rules[0].from, "10.0.0.0/8");
    assert_eq!(snap.rules[1].rule_num, Some(4));
    assert_eq!(snap.rules[1].action, "LIMIT IN");
    assert_eq!(snap.rules[1].from, "Anywhere (v6)");

    let inactive_snap = parse_ufw_status_numbered("status: inactive\n");
    assert!(!inactive_snap.active);
    assert!(inactive_snap.rules.is_empty());

    let missing_status_snap = parse_ufw_status_numbered("garbage line only\n");
    assert!(!missing_status_snap.active);
    assert!(missing_status_snap.rules.is_empty());

    // `parse_ufw_user_rules` skips truncated tuples and numbers v4 then v6 sequentially.
    let v4 = "\
### tuple ### allow tcp 22
### tuple ### allow tcp 443 0.0.0.0/0 any 0.0.0.0/0 in
";
    let v6 = "### tuple ### deny udp 53 ::/0 any ::/0 in\n";
    let user_snap = parse_ufw_user_rules(v4, v6, true);
    assert!(user_snap.active);
    assert_eq!(user_snap.rules.len(), 2);
    assert_eq!(user_snap.rules[0].rule_num, Some(1));
    assert_eq!(user_snap.rules[0].target, "443/tcp");
    assert_eq!(user_snap.rules[0].action, "ALLOW IN");
    assert_eq!(user_snap.rules[1].rule_num, Some(2));
    assert_eq!(user_snap.rules[1].target, "53/udp (v6)");
    assert_eq!(user_snap.rules[1].action, "DENY IN");
    assert_eq!(user_snap.rules[1].from, "Anywhere (v6)");

    // `parse_firewalld_list_ports` accepts valid tcp/udp/sctp/dccp ports & ordered ranges only.
    let fwd_rules = parse_firewalld_list_ports(
        "22/tcp 53/udp 8000-8010/tcp 443/sctp 0/tcp 65536/tcp 9000-8000/tcp 1-2-3/tcp 80/icmp 80/TCP bad -1/tcp 22/tcp\u{202E}",
    );
    let targets: Vec<&str> = fwd_rules.iter().map(|r| r.target.as_str()).collect();
    assert_eq!(
        targets,
        vec!["22/tcp", "53/udp", "8000-8010/tcp", "443/sctp"]
    );
    assert!(
        fwd_rules
            .iter()
            .all(|r| r.rule_num.is_none() && r.action == "ALLOW")
    );
}

#[test]
fn sanitize_rule_display_text_exhaustively_covers_65_controls_18_ws_and_saturation() {
    let mut ctrl_count = 0_usize;
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        ctrl_count += 1;
        // Matches canonical `niridesk_sys::text_sanitize::sanitize_single_line`:
        // `is_whitespace()` is checked before `is_control()`, collapsing VT/FF/NEL too.
        let expected = if matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        ) {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(
            sanitize_rule_display_text(&format!("a{ch}b"), 16),
            expected,
            "ctrl {ch:?}"
        );
    }
    assert_eq!(ctrl_count, 65);

    for ws in ALL_18_NON_CONTROL_UNICODE_WS {
        assert!(ws.is_whitespace() && !ws.is_control(), "ws {ws:?}");
        assert_eq!(
            sanitize_rule_display_text(&format!("a{ws}b"), 16),
            "a b",
            "ws {ws:?}"
        );
        assert_eq!(
            sanitize_rule_display_text(&format!("{ws}a{ws}"), 16),
            "a",
            "ws trim {ws:?}"
        );
    }

    assert_eq!(sanitize_rule_display_text("🦀🔥", 1), "…");
    assert_eq!(sanitize_rule_display_text("ok\u{202E}!", usize::MAX), "ok!");
    assert_eq!(
        sanitize_rule_display_text("a\u{200B}\u{202E}b\x07", 2),
        "ab"
    );
    assert_eq!(sanitize_rule_display_text("a b", 2), "a…");
}

#[test]
fn parse_firewall_port_input_handles_unicode_ws_overflow_and_leading_zeros() {
    assert_eq!(parse_firewall_port_input("\u{00A0}80\u{3000}"), Ok(80));
    assert_eq!(parse_firewall_port_input("000000000000080"), Ok(80));
    for overflow in ["99999999999999999999999", "18446744073709551615", "65536"] {
        assert_eq!(
            parse_firewall_port_input(overflow),
            Err(FirewallPortInputError::OutOfRange),
            "overflow={overflow:?}"
        );
    }
    for invalid in ["+80", "٨٠", "\u{202E}443", "443\u{200B}", "80\x00"] {
        assert_eq!(
            parse_firewall_port_input(invalid),
            Err(FirewallPortInputError::InvalidSyntax),
            "invalid={invalid:?}"
        );
    }
}

#[test]
fn listening_port_helpers_handle_ipv6_owner_fallbacks_sorting_and_locale_purity() {
    let mk_port = |local_addr: &str,
                   port: u16,
                   proto: &str,
                   is_public_bind: bool,
                   name: &str,
                   pid: Option<u32>| {
        ListeningPortInfo {
            proto: proto.into(),
            local_addr: local_addr.into(),
            port,
            is_public_bind,
            process_name: name.into(),
            pid,
        }
    };

    assert_eq!(
        format_listening_endpoint(&mk_port("0.0.0.0", 0, "tcp", true, "", None)),
        "0.0.0.0:0"
    );
    assert_eq!(
        format_listening_endpoint(&mk_port("::", 65535, "tcp", true, "", None)),
        "[::]:65535"
    );
    assert_eq!(
        format_listening_endpoint(&mk_port("[::1]", 443, "udp", false, "", None)),
        "[::1]:443"
    );
    assert_eq!(
        format_listening_endpoint(&mk_port("fe80::1", 53, "udp", false, "", None)),
        "[fe80::1]:53"
    );

    let mut ports = vec![
        mk_port("127.0.0.1", 80, "tcp", false, "nginx", Some(10)),
        mk_port("0.0.0.0", 443, "udp", true, "quic", Some(20)),
        mk_port("0.0.0.0", 443, "tcp", true, "nginx", Some(11)),
        mk_port("::", 22, "tcp", true, "sshd", Some(1)),
    ];
    sort_listening_ports(&mut ports);
    let ordered: Vec<(bool, u16, &str)> = ports
        .iter()
        .map(|p| (p.is_public_bind, p.port, p.proto.as_str()))
        .collect();
    assert_eq!(
        ordered,
        vec![
            (true, 22, "tcp"),
            (true, 443, "tcp"),
            (true, 443, "udp"),
            (false, 80, "tcp"),
        ]
    );

    assert_eq!(
        format_process_owner(
            &mk_port("0.0.0.0", 22, "tcp", true, "   ", Some(42)),
            UiLocale::EnUs
        ),
        ("PID 42".into(), true)
    );
    assert_eq!(
        format_process_owner(
            &mk_port("0.0.0.0", 22, "tcp", true, "sshd", None),
            UiLocale::ZhCn
        ),
        ("sshd".into(), true)
    );
    assert_eq!(
        format_process_owner(
            &mk_port("0.0.0.0", 22, "tcp", true, "sshd", Some(7)),
            UiLocale::EnUs
        ),
        ("sshd · PID 7".into(), true)
    );

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        let (owner, known) =
            format_process_owner(&mk_port("0.0.0.0", 22, "tcp", true, "", None), loc);
        assert!(!known);
        assert_eq!(validate_single_language_copy(d_loc, &owner), Ok(()));
        let (pub_badge, loop_badge) = format_ports_exposure_badges(usize::MAX, 0, loc);
        assert_eq!(validate_single_language_copy(d_loc, &pub_badge), Ok(()));
        assert_eq!(validate_single_language_copy(d_loc, &loop_badge), Ok(()));
    }
}

#[test]
fn firewall_arg_builders_and_parsers_handle_max_boundaries_and_empty_inputs() {
    assert!(build_delete_ufw_rule_args(1).is_err());
    assert!(build_delete_ufw_rule_args(u32::MAX).is_err());
    assert!(build_apply_firewall_port_rule_args(FirewallBackendKind::Ufw, 1, "tcp", true).is_ok());
    assert!(
        build_apply_firewall_port_rule_args(FirewallBackendKind::Ufw, 65535, "udp", false).is_ok()
    );
    assert!(
        build_apply_firewall_port_rule_args(FirewallBackendKind::Firewalld, 65535, "tcp", true)
            .is_ok()
    );

    for raw in ["", "   \r\n\t  "] {
        let ufw = parse_ufw_status_numbered(raw);
        assert!(!ufw.active && ufw.rules.is_empty());
        assert!(parse_ufw_user_rules(raw, raw, false).rules.is_empty());
        assert!(parse_firewalld_list_ports(raw).is_empty());
    }

    let ufw_edge = format!(
        "Status: active\n[{}] 1/tcp ALLOW IN 10.0.0.1\n[99999999999999] 22/tcp ALLOW IN Anywhere\n[1] 65535/udp\u{202E}\x07 DENY IN Anywhere\u{200B}\n",
        u32::MAX
    );
    let parsed_ufw = parse_ufw_status_numbered(&ufw_edge);
    assert!(parsed_ufw.active);
    assert_eq!(parsed_ufw.rules.len(), 2);
    assert_eq!(parsed_ufw.rules[0].rule_num, Some(u32::MAX));
    assert_eq!(parsed_ufw.rules[1].target, "65535/udp");
    assert_eq!(parsed_ufw.rules[1].from, "Anywhere");

    let fwd_edge = parse_firewalld_list_ports("1/tcp 65535/udp 80/dccp 80/dccp 65535-65535/tcp");
    let fwd_targets: Vec<&str> = fwd_edge.iter().map(|r| r.target.as_str()).collect();
    assert_eq!(
        fwd_targets,
        vec![
            "1/tcp",
            "65535/udp",
            "80/dccp",
            "80/dccp",
            "65535-65535/tcp"
        ]
    );
}
