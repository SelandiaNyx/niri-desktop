//! Focused unit tests for `packages_security::firewall_ports::ports_rules_refresh`.

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::FirewallBackendKind;

use super::empty_and_install::{
    empty_rules_message, firewall_state_badge_spec, sanitize_rule_display_text,
};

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
    assert_eq!(sanitize_rule_display_text(&"x".repeat(100), 16).len(), 16);
}
