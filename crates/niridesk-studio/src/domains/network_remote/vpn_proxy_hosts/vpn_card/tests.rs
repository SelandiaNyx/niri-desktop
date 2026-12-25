//! Focused unit tests for `network_remote::vpn_proxy_hosts::vpn_card`.

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{NmSavedConnection, WireGuardInterfaceInfo};

use super::helpers::{
    count_active_vpn_tunnels, format_autoconnect_error_toast, format_autoconnect_toast,
    format_disconnect_heading, format_listen_port_badge, format_tunnel_toggle_error_toast,
    format_tunnel_toggle_toast, format_vpn_active_badge, sanitize_vpn_display_text,
    sanitize_vpn_or_dash,
};

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

#[test]
fn sanitize_vpn_display_text_collapses_ws_before_control_strips_bidi_and_trims_ellipsis() {
    let dirty = "  \u{202E}wg0\r\n\t\u{0007}\u{001B}\u{0085}\u{2066}office\u{2069}\u{200E}\u{200F}\u{061C}   tunnel  ";
    let clean = sanitize_vpn_display_text(dirty, 64);
    assert_eq!(clean, "wg0 office tunnel");
    assert!(!clean.chars().any(char::is_control));
    for bidi in [
        '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{200E}', '\u{200F}', '\u{061C}',
    ] {
        assert!(!clean.contains(bidi));
    }

    // Truncation must trim trailing space immediately before '…'.
    let truncated = sanitize_vpn_display_text("alpha beta gamma", 7);
    assert_eq!(truncated, "alpha…");
    assert!(!truncated.contains(" …"));
    assert_eq!(sanitize_vpn_display_text(" \u{202E}\n\t ", 32), "");
    assert_eq!(sanitize_vpn_or_dash(" \u{202E}\n\t ", 32), "—");
    assert_eq!(sanitize_vpn_display_text("abc", 0), "");
}

#[test]
fn vpn_card_deduplication_and_localized_copy_helpers_stay_clean() {
    let wg = vec![
        WireGuardInterfaceInfo {
            interface: "WG0".into(),
            operstate: "UP".into(),
            listen_port: Some(51820),
            public_key: None,
            peers: Vec::new(),
            telemetry_limited: true,
        },
        WireGuardInterfaceInfo {
            interface: "wg1".into(),
            operstate: "down".into(),
            listen_port: None,
            public_key: None,
            peers: Vec::new(),
            telemetry_limited: true,
        },
    ];
    let nm = vec![
        NmSavedConnection {
            uuid: "1111-aaaa".into(),
            name: "wg0-nm".into(),
            conn_type: "wireguard".into(),
            device: Some("wg0".into()),
            state: Some("activated".into()),
            autoconnect: true,
            is_active: true,
            is_vpn_or_tunnel: true,
        },
        NmSavedConnection {
            uuid: "2222-bbbb".into(),
            name: "NoDevVPN".into(),
            conn_type: "vpn".into(),
            device: None,
            state: Some("activated".into()),
            autoconnect: false,
            is_active: true,
            is_vpn_or_tunnel: true,
        },
        NmSavedConnection {
            uuid: "3333-cccc".into(),
            name: "Wired".into(),
            conn_type: "802-3-ethernet".into(),
            device: Some("eth0".into()),
            state: Some("activated".into()),
            autoconnect: true,
            is_active: true,
            is_vpn_or_tunnel: false,
        },
    ];
    // wg0 deduplicated across kernel+NM, wg1 down ignored, Wired ignored, NoDevVPN counted by UUID.
    assert_eq!(count_active_vpn_tunnels(&wg, &nm), 2);

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        let safe_name = sanitize_vpn_or_dash("  Office\u{202E}\nVPN  ", 64);
        assert_eq!(safe_name, "Office VPN");
        let err_raw = "dbus\u{202E}\r\n\tfailed";

        for text in [
            format_vpn_active_badge(2, loc),
            format_listen_port_badge(51820, loc),
            format_autoconnect_toast(&safe_name, true, loc),
            format_autoconnect_toast(&safe_name, false, loc),
            format_autoconnect_error_toast(err_raw, loc),
            format_tunnel_toggle_toast(&safe_name, true, loc),
            format_tunnel_toggle_toast(&safe_name, false, loc),
            format_tunnel_toggle_error_toast(err_raw, loc),
            format_disconnect_heading(&safe_name, loc),
        ] {
            assert!(!text.contains('\u{202E}'));
            assert!(!text.chars().any(char::is_control));
            // Verify localized templates remain single-language when given neutral/localized content.
            let pure = text.replace(&safe_name, "").replace("dbus failed", "");
            assert_eq!(
                validate_single_language_copy(d_loc, &pure),
                Ok(()),
                "copy failed audit for {loc:?}: {pure:?}"
            );
        }
    }
}
