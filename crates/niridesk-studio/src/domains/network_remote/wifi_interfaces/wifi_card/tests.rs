//! Pure-Rust unit tests for `network_remote::wifi_interfaces::wifi_card` helpers:
//! DNS preset inference, NM display/error text sanitization, and locale-pure subtitles.

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{DnsPreset, NetworkInterfaceSummary};

use super::weak_widgets::{
    format_wifi_hardware_subtitle, infer_effective_dns_preset, sanitize_nm_display_name,
    sanitize_nm_error_text,
};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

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
fn infer_effective_dns_preset_matches_all_five_presets_v4_v6_and_dual_stack() {
    for preset in [
        DnsPreset::Cloudflare,
        DnsPreset::Quad9,
        DnsPreset::Google,
        DnsPreset::AliDns,
    ] {
        let v4 = preset.ipv4_servers();
        let v6 = preset.ipv6_servers();
        assert_eq!(
            infer_effective_dns_preset(&mock_iface(Some("192.168.1.1"), v4)),
            Some(preset),
            "ipv4 match failed for {preset:?}"
        );
        assert_eq!(
            infer_effective_dns_preset(&mock_iface(None, v6)),
            Some(preset),
            "ipv6-only match failed for {preset:?}"
        );
        let mut dual = v4.to_vec();
        dual.extend_from_slice(v6);
        assert_eq!(
            infer_effective_dns_preset(&mock_iface(Some("192.168.1.1"), &dual)),
            Some(preset),
            "dual-stack match failed for {preset:?}"
        );
    }

    // Empty DNS list infers AutomaticDhcp even without a gateway address.
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(None, &[])),
        Some(DnsPreset::AutomaticDhcp)
    );
}

#[test]
fn infer_effective_dns_preset_rejects_leaks_unparseable_and_gateway_mismatch() {
    // ISP IPv6 leak alongside preset IPv4 must NOT match the preset.
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(
            Some("192.168.1.1"),
            &["1.1.1.1", "1.0.0.1", "2001:db8::53"]
        )),
        None
    );
    // Zone-scoped ISP IPv6 leak must NOT match either.
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(
            Some("192.168.1.1"),
            &["8.8.8.8", "fe80::1%wlan0"]
        )),
        None
    );
    // Single unknown DNS without a gateway cannot be assumed to be DHCP.
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(None, &["192.168.1.1"])),
        None
    );
    // Single DNS that differs from the gateway is custom, not AutomaticDhcp.
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(Some("192.168.1.1"), &["192.168.1.254"])),
        None
    );
    // Reversed primary/secondary order does not match preset primary.
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(Some("192.168.1.1"), &["1.0.0.1", "1.1.1.1"])),
        None
    );
    // Unparseable garbage entry fails matching cleanly.
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(Some("192.168.1.1"), &["1.1.1.1", "not-an-ip"])),
        None
    );
    // Mixed presets do not match either preset.
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(Some("192.168.1.1"), &["1.1.1.1", "8.8.8.8"])),
        None
    );
    // Gateway repeated twice is not a single-gateway DHCP match.
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(
            Some("192.168.1.1"),
            &["192.168.1.1", "192.168.1.1"]
        )),
        None
    );
}

#[test]
fn infer_effective_dns_preset_handles_whitespace_entries() {
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(
            Some("192.168.1.1"),
            &[" 1.1.1.1 ", "\t1.0.0.1\n"]
        )),
        Some(DnsPreset::Cloudflare)
    );
    // Single blank string with a non-empty gateway is not reported as AutomaticDhcp.
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(Some("192.168.1.1"), &[""])),
        None
    );
    // Empty or whitespace-only gateway and DNS pairs must not match AutomaticDhcp.
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(Some(""), &[""])),
        None
    );
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(Some("   "), &["\t\n"])),
        None
    );
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(Some(" \t "), &["   "])),
        None
    );
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(Some(""), &["192.168.1.1"])),
        None
    );
    // Surrounding whitespace on DNS and/or gateway still matches single-gateway AutomaticDhcp.
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(Some("192.168.1.1"), &[" 192.168.1.1 "])),
        Some(DnsPreset::AutomaticDhcp)
    );
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(Some(" 192.168.1.1\n"), &["\t192.168.1.1 "])),
        Some(DnsPreset::AutomaticDhcp)
    );
    assert_eq!(
        infer_effective_dns_preset(&mock_iface(Some("  192.168.1.1 "), &["192.168.1.1"])),
        Some(DnsPreset::AutomaticDhcp)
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

#[test]
fn sanitize_nm_display_name_strips_all_17_bidi_and_non_ws_controls() {
    for ch in ALL_17_BIDI {
        assert_eq!(
            sanitize_nm_display_name(&format!("SSID{ch}5G")),
            "SSID5G",
            "failed stripping bidi {ch:?}"
        );
        assert_eq!(
            sanitize_nm_display_name(&ch.to_string()),
            "",
            "bidi-only input should collapse to empty for {ch:?}"
        );
    }
    for ctrl in ['\x00', '\x07', '\x1B', '\x7F', '\u{0080}', '\u{009F}'] {
        assert_eq!(
            sanitize_nm_display_name(&format!("Lab{ctrl}Net")),
            "LabNet",
            "failed stripping control {ctrl:?}"
        );
    }
}

#[test]
fn sanitize_nm_display_name_collapses_whitespace_and_trims_after_cap() {
    assert_eq!(sanitize_nm_display_name(""), "");
    assert_eq!(sanitize_nm_display_name("   \t\r\n\u{00A0}\u{3000}  "), "");
    assert_eq!(
        sanitize_nm_display_name("  Cafe\r\n\t\u{00A0}\u{3000}Guest  "),
        "Cafe Guest"
    );
    assert_eq!(sanitize_nm_display_name("a\rb\nc\td"), "a b c d");

    // Truncation landing exactly on a space trims the trailing space (no ellipsis appended).
    let raw = format!("{} rest", "x".repeat(63));
    let out = sanitize_nm_display_name(&raw);
    assert_eq!(out.chars().count(), 63);
    assert!(!out.ends_with(' '));
    assert!(!out.ends_with('…'));

    // Multi-byte CJK and emoji are bounded by Unicode scalar count, never byte index.
    let cjk = "网络热点".repeat(25);
    let clean_cjk = sanitize_nm_display_name(&cjk);
    assert_eq!(clean_cjk.chars().count(), 64);
    assert!(!clean_cjk.ends_with('…'));

    let emoji = "📡".repeat(80);
    assert_eq!(sanitize_nm_display_name(&emoji).chars().count(), 64);
}

#[test]
fn sanitize_nm_display_name_preserves_exact_64_scalar_boundaries() {
    let s63 = "a".repeat(63);
    let s64 = "a".repeat(64);
    let s65 = "a".repeat(65);
    assert_eq!(sanitize_nm_display_name(&s63), s63);
    assert_eq!(sanitize_nm_display_name(&s64), s64);
    assert_eq!(sanitize_nm_display_name(&s65), s64);

    // Stripped Bidi/control chars do not consume the 64-scalar budget.
    let with_bidi = format!("\u{202E}\u{FEFF}\x07{s64}");
    assert_eq!(sanitize_nm_display_name(&with_bidi), s64);
}

#[test]
fn sanitize_nm_error_text_caps_at_200_and_strips_hostile_sequences() {
    assert_eq!(sanitize_nm_error_text(""), "");
    assert_eq!(sanitize_nm_error_text("  \r\n\t\u{202E}\x07  "), "");

    let e200 = "e".repeat(200);
    let e250 = "e".repeat(250);
    assert_eq!(sanitize_nm_error_text(&e200), e200);
    assert_eq!(sanitize_nm_error_text(&e250).chars().count(), 200);

    // Space right at char 200 must be trimmed cleanly without trailing space or ellipsis.
    let space_edge = format!("{} tail", "e".repeat(199));
    let trimmed = sanitize_nm_error_text(&space_edge);
    assert_eq!(trimmed.chars().count(), 199);
    assert!(!trimmed.ends_with(' '));
    assert!(!trimmed.ends_with('…'));

    // Multi-line error with Bidi/control characters collapses cleanly onto one line.
    assert_eq!(
        sanitize_nm_error_text("nmcli failed:\r\n\t\u{202E}Secrets\x07 required  \n  now"),
        "nmcli failed: Secrets required now"
    );

    // Multi-byte CJK error is scalar-bounded at 200.
    let cjk_err = "连接失败".repeat(80);
    assert_eq!(sanitize_nm_error_text(&cjk_err).chars().count(), 200);
}

#[test]
fn format_wifi_hardware_subtitle_both_locales_states_and_boundary_counts() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        for count in [0_usize, 1, 42, usize::MAX] {
            let ready = format_wifi_hardware_subtitle(true, count, loc);
            let blocked = format_wifi_hardware_subtitle(false, count, loc);
            assert_ne!(ready, blocked, "ready and blocked subtitles must differ");
            assert!(ready.contains(&count.to_string()), "missing count in {ready:?}");
            assert!(blocked.contains(&count.to_string()), "missing count in {blocked:?}");
            assert_eq!(validate_single_language_copy(d_loc, &ready), Ok(()));
            assert_eq!(validate_single_language_copy(d_loc, &blocked), Ok(()));
        }
    }
}
