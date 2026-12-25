//! Focused unit tests for `packages_security::firewall_ports::ports_card`.
//!
//! - **Owns**: Pure tests for whitespace-first bounded Bidi sanitization, protocol/exposure badge
//!   helpers, Polkit confirmation/toast copy (single-language audit), and listening-socket formatter
//!   integration with adversarial input.
//! - **Does NOT own**: Live GTK widget tests or Polkit subprocess execution.

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{FirewallBackendKind, ListeningPortInfo, SystemOpsError};

use super::sanitize::{
    MAX_ENDPOINT_DISPLAY_CHARS, MAX_OWNER_DISPLAY_CHARS, format_exposure_badge_text,
    format_proto_badge, rule_apply_error_toast, rule_apply_success_toast, rule_confirm_copy,
    sanitize_display_text,
};
use crate::domains::packages_security::firewall_ports::helpers::{
    format_listening_endpoint, format_process_owner,
};

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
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
        "ab"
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
fn proto_and_exposure_badges_pass_single_language_audit() {
    assert_eq!(format_proto_badge("tcp"), "TCP");
    assert_eq!(format_proto_badge("TCP"), "TCP");
    assert_eq!(format_proto_badge("udp"), "UDP");
    assert_eq!(format_proto_badge("UDP6"), "UDP");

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
                let (heading, body, accept) = rule_confirm_copy(allow, backend, 8080, "TCP", loc);
                assert!(heading.contains("8080/TCP"));
                assert!(!body.is_empty());
                assert_eq!(validate_single_language_copy(d_loc, body), Ok(()));
                assert_eq!(validate_single_language_copy(d_loc, accept), Ok(()));
            }
        }

        let ok_allow = rule_apply_success_toast(true, 443, "TCP", loc);
        let ok_deny = rule_apply_success_toast(false, 53, "UDP", loc);
        assert!(ok_allow.contains("443/TCP"));
        assert!(ok_deny.contains("53/UDP"));

        let cancelled = rule_apply_error_toast(&SystemOpsError::PermissionDenied("no".into()), loc);
        assert_eq!(validate_single_language_copy(d_loc, &cancelled), Ok(()));

        let dirty_err =
            SystemOpsError::CommandFailed("ufw\r\nfailed\u{202E}\x07\tport 8080".to_string());
        let err_toast = rule_apply_error_toast(&dirty_err, loc);
        assert!(!err_toast.contains('\u{202E}'));
        assert!(!err_toast.contains('\x07'));
        assert!(!err_toast.contains('\n'));
        assert!(err_toast.contains("ufw failed port 8080"));
    }

    let fw_deny_zh = rule_confirm_copy(false, FirewallBackendKind::Firewalld, 9000, "UDP", UiLocale::ZhCn);
    assert!(fw_deny_zh.0.contains("firewalld"));
    let ufw_deny_zh = rule_confirm_copy(false, FirewallBackendKind::Ufw, 9000, "UDP", UiLocale::ZhCn);
    assert_ne!(fw_deny_zh.0, ufw_deny_zh.0);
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
    assert!(!ep.contains('\u{202E}'));

    let (raw_owner, is_user) = format_process_owner(&info, UiLocale::EnUs);
    assert!(is_user);
    let owner = sanitize_display_text(&raw_owner, MAX_OWNER_DISPLAY_CHARS);
    assert_eq!(owner, "evil proc name · PID 77");
    assert!(!owner.contains('\u{2066}'));
    assert!(!owner.contains('\x07'));

    let priv_info = ListeningPortInfo {
        proto: "udp".to_string(),
        local_addr: "127.0.0.1".to_string(),
        port: 5353,
        is_public_bind: false,
        process_name: String::new(),
        pid: None,
    };
    let (priv_owner, priv_is_user) = format_process_owner(&priv_info, UiLocale::ZhCn);
    assert!(!priv_is_user);
    assert_eq!(priv_owner, "系统内核或特权套接字");
}
