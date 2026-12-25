//! Focused unit tests for `network_remote::wifi_interfaces::list_builders`.

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;

use super::helpers::{
    WifiErrorKind, extract_primary_ipv4, format_wifi_error, format_wifi_overflow_caption,
    format_wifi_ssid_display, interface_icon_name, sanitize_wifi_display_text, wifi_band_label,
    wifi_signal_icon_name,
};

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

#[test]
fn sanitize_wifi_display_text_collapses_ws_before_control_strips_bidi_and_truncates() {
    let dirty = "  alpha\r\n\t\u{061C}\u{200E}\u{200F}\u{202A}\u{202E}\u{2066}\u{2069}\u{0007}beta  ";
    let clean = sanitize_wifi_display_text(dirty, 64);
    assert_eq!(clean, "alpha beta");
    for bidi in [
        '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}',
        '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{0007}',
    ] {
        assert!(!clean.contains(bidi), "char {bidi:?} leaked through sanitizer");
    }

    assert_eq!(sanitize_wifi_display_text("hello   world", 7), "hello…");
    assert_eq!(sanitize_wifi_display_text("hello   world", 8), "hello w…");
    assert_eq!(sanitize_wifi_display_text(" \u{202E}\n\t ", 32), "");
    assert_eq!(sanitize_wifi_display_text("abc", 0), "");
}

#[test]
fn format_wifi_ssid_display_tags_real_ssids_and_handles_hidden_fallback() {
    let (real, is_real) = format_wifi_ssid_display("  Home\u{202E}\n5G  ", UiLocale::EnUs);
    assert_eq!(real, "Home 5G");
    assert!(is_real);

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        let (hidden, is_real_hidden) = format_wifi_ssid_display(" \u{202E}\t\n ", loc);
        assert!(!is_real_hidden);
        assert!(!hidden.is_empty());
        assert_eq!(validate_single_language_copy(d_loc, &hidden), Ok(()));
    }
}

#[test]
fn list_builder_classifiers_cidr_strip_and_localized_copy_are_consistent() {
    assert_eq!(interface_icon_name("wifi"), "network-wireless-symbolic");
    assert_eq!(interface_icon_name("wireguard"), "network-vpn-symbolic");
    assert_eq!(interface_icon_name("vpn"), "network-vpn-symbolic");
    assert_eq!(interface_icon_name("tun"), "network-vpn-symbolic");
    assert_eq!(
        interface_icon_name("ethernet"),
        "network-wired-activated-symbolic"
    );

    assert_eq!(
        wifi_signal_icon_name(75),
        "network-wireless-signal-excellent-symbolic"
    );
    assert_eq!(
        wifi_signal_icon_name(50),
        "network-wireless-signal-good-symbolic"
    );
    assert_eq!(
        wifi_signal_icon_name(49),
        "network-wireless-signal-ok-symbolic"
    );

    assert_eq!(wifi_band_label(5955), "6GHz");
    assert_eq!(wifi_band_label(5180), "5GHz");
    assert_eq!(wifi_band_label(2412), "2.4GHz");

    assert_eq!(extract_primary_ipv4(" 192.168.1.42/24 "), "192.168.1.42");
    assert_eq!(extract_primary_ipv4("10.0.0.5"), "10.0.0.5");

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        let overflow = format_wifi_overflow_caption(3, loc);
        assert_eq!(validate_single_language_copy(d_loc, &overflow), Ok(()));

        for kind in [
            WifiErrorKind::Disconnect,
            WifiErrorKind::OpenConnect,
            WifiErrorKind::PskConnect,
        ] {
            let msg = format_wifi_error("dbus\u{202E}\nerror", kind, loc);
            assert!(!msg.contains('\u{202E}'));
            assert!(msg.contains("dbus error"));
            // English backend payload is intentionally tested only for ZhCn wrapper cleanliness.
            if loc == UiLocale::EnUs {
                assert_eq!(validate_single_language_copy(d_loc, &msg), Ok(()));
            }
        }
        let zh_clean = format_wifi_error("连接超时", WifiErrorKind::OpenConnect, UiLocale::ZhCn);
        assert_eq!(
            validate_single_language_copy(DesignLocale::ZhCn, &zh_clean),
            Ok(())
        );
    }
}
