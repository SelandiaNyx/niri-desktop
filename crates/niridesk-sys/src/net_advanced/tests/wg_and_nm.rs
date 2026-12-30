//! NetworkManager saved profiles, key-free network telemetry, and Bidi/CRLF injection tests.

use super::super::*;

#[test]
fn parses_nmcli_saved_connections_with_escaped_colons_and_skips_loopback() {
    let sample = "\
lo:11111111-1111-1111-1111-111111111111:loopback:no:lo:activated
Home\\:5G\\\\Guest:22222222-2222-4222-8222-222222222222:802-11-wireless:yes:wlan0:activated
Corp WireGuard:33333333-3333-4333-8333-333333333333:wireguard:no:--:--
Office OpenVPN:44444444-4444-4444-8444-444444444444:vpn:yes:--:activating
";
    let conns = parse_nmcli_connections(sample);
    assert_eq!(conns.len(), 3);

    // Only an activated profile sorts first. Activating is transitional.
    assert_eq!(conns[0].name, "Home:5G\\Guest");
    assert!(conns[0].autoconnect);
    assert!(conns[0].is_active);
    assert!(!conns[0].is_vpn_or_tunnel);
    assert_eq!(conns[0].device.as_deref(), Some("wlan0"));

    assert_eq!(conns[1].name, "Corp WireGuard");
    assert!(!conns[1].autoconnect);
    assert!(!conns[1].is_active);
    assert!(conns[1].is_vpn_or_tunnel);
    assert_eq!(conns[2].name, "Office OpenVPN");
    assert!(!conns[2].is_active);
    assert!(conns[2].is_vpn_or_tunnel);
    assert_eq!(conns[2].state.as_deref(), Some("activating"));
    assert_eq!(conns[2].device, None);
}

#[test]
fn validates_nmcli_uuid_and_name_without_constructing_a_command() {
    let good_uuid = "22222222-2222-4222-8222-222222222222";
    assert_eq!(validate_nm_uuid(good_uuid).unwrap(), good_uuid);
    assert!(validate_nm_uuid("").is_err());
    assert!(validate_nm_uuid("-not-a-uuid").is_err());
    assert!(validate_nm_uuid("22222222-2222-4222-8222-22222222222").is_err());
    assert!(validate_nm_uuid("zzzzzzzz-2222-4222-8222-222222222222").is_err());

    assert!(validate_nm_profile_name("Home Wi-Fi").is_ok());
    assert!(validate_nm_profile_name("").is_err());
    assert!(validate_nm_profile_name("-bad-flag").is_err());
    assert!(validate_nm_profile_name("bad\nname").is_err());
}

#[test]
fn rejects_bidi_crlf_and_parser_differential_injection_in_net_advanced() {
    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    for ch in bidi_all.chars() {
        let bad_url = format!("http://user{ch}:pw@127.0.0.1:7890");
        assert!(
            validate_proxy_url(&bad_url).is_err(),
            "bidi U+{:04X}",
            ch as u32
        );
        let bad_entry = CustomHostEntry {
            ip: "127.0.0.1".into(),
            hostnames: vec!["dev.local".into()],
            comment: Some(format!("note{ch}")),
        };
        assert!(
            validate_custom_host_entry(&bad_entry).is_err(),
            "bidi U+{:04X}",
            ch as u32
        );
    }
    assert!(validate_proxy_url("http://user@evil.example@127.0.0.1:7890").is_err());
    assert!(validate_no_proxy_list(".127.0.0.1").is_err());

    let parsed =
        parse_proxy_environment_d_conf("HTTP_PROXY=\"http://127.0.0.1:7890\u{202E}\x07\"\n");
    assert_eq!(parsed.http_proxy, "http://127.0.0.1:7890");

    for name in ["../bad", "-wg0", "wg\u{202E}", "a\x07", "one\r\nmore"] {
        assert!(!is_valid_wg_iface(name));
    }
}

#[test]
fn nmcli_connections_and_validators_cover_edge_cases() {
    let raw = "\
short:line\r\n\
:11111111-1111-4111-8111-111111111111:802-3-ethernet:yes:eth0:activated\r\n\
nolink::802-3-ethernet:yes:eth0:activated\r\n\
lo:11111111-1111-4111-8111-111111111111:LOOPBACK:no:lo:activated\r\n\
A\\:B\\\\C\\x\\\\:aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa:802-3-ethernet:YES:eth0:ACTIVATED (externally)\r\n\
beta:bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb:TUN:true:--:deactivating\r\n\
Alpha:cccccccc-cccc-4ccc-8ccc-cccccccccccc:WireGuard:1:--:disconnected\\\r\n\
alpha:dddddddd-dddd-4ddd-8ddd-dddddddddddd:VPN:0:--:disconnected\r\n";

    let conns = parse_nmcli_connections(raw);
    assert_eq!(conns.len(), 4);
    assert_eq!(
        (
            conns[0].name.as_str(),
            conns[0].autoconnect,
            conns[0].is_active,
            conns[0].is_vpn_or_tunnel
        ),
        ("A:B\\C\\x\\", true, true, false)
    );
    assert_eq!(
        (
            conns[1].name.as_str(),
            conns[1].autoconnect,
            conns[1].is_active,
            conns[1].state.as_deref()
        ),
        ("Alpha", true, false, Some("disconnected\\"))
    );
    assert_eq!(
        (
            conns[2].name.as_str(),
            conns[2].autoconnect,
            conns[2].is_vpn_or_tunnel
        ),
        ("alpha", false, true)
    );
    assert_eq!(
        (
            conns[3].name.as_str(),
            conns[3].autoconnect,
            conns[3].is_active,
            conns[3].is_vpn_or_tunnel
        ),
        ("beta", true, false, false)
    );

    let upper = "22222222-2222-4222-8222-AABBCCDDEEFF";
    assert_eq!(
        validate_nm_uuid(&format!("  {upper}  ")).unwrap(),
        upper.to_ascii_lowercase()
    );
    assert!(validate_nm_uuid("22222222_2222-4222-8222-222222222222").is_err());
    assert!(validate_nm_uuid("22222222-2222-4222-8222-2222222222220").is_err());
    assert!(validate_nm_profile_name(&"n".repeat(256)).is_ok());
    assert!(validate_nm_profile_name(&"n".repeat(257)).is_err());
    assert!(validate_nm_profile_name(" -bad").is_err());
    assert!(validate_nm_profile_name("bad\0name").is_err());
}
