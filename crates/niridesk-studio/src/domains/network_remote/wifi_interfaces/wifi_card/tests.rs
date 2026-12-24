//! Focused unit tests for `network_remote::wifi_interfaces::wifi_card`.

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{DnsPreset, NetworkInterfaceSummary};

use super::weak_widgets::{
    format_wifi_hardware_subtitle, infer_effective_dns_preset, sanitize_nm_display_name,
};

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

fn mock_iface(gateway: Option<&str>, dns: &[&str]) -> NetworkInterfaceSummary {
    NetworkInterfaceSummary {
        device: "wlan0".to_string(),
        kind: "wifi".to_string(),
        state: "connected".to_string(),
        connection: "HomeWiFi".to_string(),
        mac: Some("00:11:22:33:44:55".to_string()),
        ipv4_addrs: vec!["192.168.1.10/24".to_string()],
        ipv6_addrs: Vec::new(),
        gateway: gateway.map(str::to_string),
        dns_servers: dns.iter().map(|s| (*s).to_string()).collect(),
    }
}

#[test]
fn infer_effective_dns_preset_handles_known_router_dhcp_and_custom_multi_dns() {
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(Some("192.168.1.1"), &["1.1.1.1", "1.0.0.1"])),
        Some(DnsPreset::Cloudflare)
    );
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(Some("192.168.1.1"), &[])),
        Some(DnsPreset::AutomaticDhcp)
    );
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(Some("192.168.1.1"), &["192.168.1.1"])),
        Some(DnsPreset::AutomaticDhcp)
    );
    // Custom multi-server DNS must not be mislabelled as AutomaticDhcp.
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(Some("192.168.1.1"), &["10.0.0.2", "10.0.0.3"])),
        None
    );
}

#[test]
fn wifi_card_display_helpers_sanitize_bidi_and_enforce_single_language_copy() {
    assert_eq!(
        sanitize_nm_display_name("  Home\u{202E}\u{0007}\t\n  5G  "),
        "Home 5G"
    );
    assert_eq!(sanitize_nm_display_name(&"a".repeat(80)).chars().count(), 64);

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        for hw in [true, false] {
            let sub = format_wifi_hardware_subtitle(hw, 7, loc);
            assert_eq!(
                validate_single_language_copy(d_loc, &sub),
                Ok(()),
                "mixed language in subtitle for {loc:?}: {sub}"
            );
        }
    }
}
