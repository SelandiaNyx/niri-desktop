//! NetworkManager saved profiles, WireGuard dump/sysfs probes, and Bidi/CRLF injection tests.

use std::fs;

use super::super::*;
use super::unique_tmp_dir;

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

    // Active items sorted first alphabetically (`Home:5G\Guest` before `Office OpenVPN`)
    assert_eq!(conns[0].name, "Home:5G\\Guest");
    assert!(conns[0].autoconnect);
    assert!(conns[0].is_active);
    assert!(!conns[0].is_vpn_or_tunnel);
    assert_eq!(conns[0].device.as_deref(), Some("wlan0"));

    assert_eq!(conns[1].name, "Office OpenVPN");
    assert!(conns[1].is_active);
    assert!(conns[1].is_vpn_or_tunnel);
    assert_eq!(conns[1].device, None);

    assert_eq!(conns[2].name, "Corp WireGuard");
    assert!(!conns[2].autoconnect);
    assert!(!conns[2].is_active);
    assert!(conns[2].is_vpn_or_tunnel);
}

#[test]
fn validates_nmcli_uuid_name_and_refuses_active_delete_cleanly() {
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

    let up_args = build_nmcli_connection_toggle_args(good_uuid, true).unwrap();
    assert_eq!(up_args, vec!["connection", "up", "uuid", good_uuid]);
    let ac_args = build_nmcli_autoconnect_args(good_uuid, false).unwrap();
    assert_eq!(
        ac_args,
        vec![
            "connection",
            "modify",
            "uuid",
            good_uuid,
            "connection.autoconnect",
            "no"
        ]
    );

    let active_profile = NmSavedConnection {
        name: "Active Tunnel".into(),
        uuid: good_uuid.into(),
        conn_type: "wireguard".into(),
        autoconnect: false,
        device: Some("wg0".into()),
        state: Some("activated".into()),
        is_active: true,
        is_vpn_or_tunnel: true,
    };
    assert!(build_nmcli_delete_args(&active_profile).is_err());

    let inactive_profile = NmSavedConnection {
        is_active: false,
        state: None,
        device: None,
        ..active_profile
    };
    let del_args = build_nmcli_delete_args(&inactive_profile).unwrap();
    assert_eq!(del_args, vec!["connection", "delete", "uuid", good_uuid]);
}

#[test]
fn parses_wireguard_dump_without_secrets_and_merges_sysfs_fallback() {
    let dump = "\
wg0\tSECRET_PRIVATE_KEY_NEVER_STORED\tPUBLIC_IFACE_KEY_1\t51820\toff
wg0\tPEER_PUB_A\tSECRET_PSK\t203.0.113.10:51820\t10.8.0.0/24,fd00::/64\t1700000000\t1048576\t524288\t25
wg0\tPEER_PUB_B\t(none)\t(none)\t(none)\t0\t0\t0\toff
";
    let wg_list = parse_wg_show_dump(dump);
    assert_eq!(wg_list.len(), 1);
    assert_eq!(wg_list[0].interface, "wg0");
    assert_eq!(wg_list[0].public_key.as_deref(), Some("PUBLIC_IFACE_KEY_1"));
    assert_eq!(wg_list[0].listen_port, Some(51820));
    assert!(!wg_list[0].telemetry_limited);
    assert_eq!(wg_list[0].peers.len(), 2);
    assert_eq!(
        wg_list[0].peers[0].endpoint.as_deref(),
        Some("203.0.113.10:51820")
    );
    assert_eq!(
        wg_list[0].peers[0].allowed_ips,
        vec!["10.8.0.0/24", "fd00::/64"]
    );
    assert_eq!(wg_list[0].peers[0].rx_bytes, 1_048_576);
    assert_eq!(wg_list[0].peers[0].persistent_keepalive, Some(25));
    assert_eq!(wg_list[0].peers[1].latest_handshake_epoch, None);
    assert_eq!(wg_list[0].peers[1].persistent_keepalive, None);

    // Sysfs fallback in temp dir (DEVTYPE=wireguard + IFF_UP flags)
    let tmp = unique_tmp_dir("wg-sysfs");
    let wg0_dir = tmp.join("wg0");
    let wg1_dir = tmp.join("wg1");
    let eth0_dir = tmp.join("eth0");
    fs::create_dir_all(&wg0_dir).unwrap();
    fs::create_dir_all(&wg1_dir).unwrap();
    fs::create_dir_all(&eth0_dir).unwrap();

    fs::write(
        wg0_dir.join("uevent"),
        "INTERFACE=wg0\nDEVTYPE=wireguard\n",
    )
    .unwrap();
    fs::write(wg0_dir.join("operstate"), "unknown\n").unwrap();
    fs::write(wg0_dir.join("flags"), "0xd1\n").unwrap();

    fs::write(
        wg1_dir.join("uevent"),
        "INTERFACE=wg1\nDEVTYPE=wireguard\n",
    )
    .unwrap();
    fs::write(wg1_dir.join("operstate"), "unknown\n").unwrap();
    fs::write(wg1_dir.join("flags"), "0x90\n").unwrap();

    fs::write(eth0_dir.join("uevent"), "INTERFACE=eth0\n").unwrap();

    let sysfs_list = probe_wireguard_sysfs_in(&tmp);
    assert_eq!(sysfs_list.len(), 2);
    assert_eq!(sysfs_list[0].interface, "wg0");
    assert_eq!(sysfs_list[0].operstate, "up");
    assert!(sysfs_list[0].telemetry_limited);
    assert_eq!(sysfs_list[1].interface, "wg1");
    assert_eq!(sysfs_list[1].operstate, "down");

    let merged = merge_wireguard_probes(wg_list, sysfs_list);
    assert_eq!(merged.len(), 2);
    assert!(!merged[0].telemetry_limited);
    assert_eq!(merged[0].peers.len(), 2);
    assert!(merged[1].telemetry_limited);
    assert_eq!(merged[1].operstate, "down");

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn rejects_bidi_crlf_and_parser_differential_injection_in_net_advanced() {
    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    for ch in bidi_all.chars() {
        let bad_url = format!("http://user{ch}:pw@127.0.0.1:7890");
        assert!(validate_proxy_url(&bad_url).is_err(), "bidi U+{:04X}", ch as u32);
        let bad_entry = CustomHostEntry {
            ip: "127.0.0.1".into(),
            hostnames: vec!["dev.local".into()],
            comment: Some(format!("note{ch}")),
        };
        assert!(validate_custom_host_entry(&bad_entry).is_err(), "bidi U+{:04X}", ch as u32);
    }
    assert!(validate_proxy_url("http://user@evil.example@127.0.0.1:7890").is_err());
    assert!(validate_no_proxy_list(".127.0.0.1").is_err());

    let parsed = parse_proxy_environment_d_conf("HTTP_PROXY=\"http://127.0.0.1:7890\u{202E}\x07\"\n");
    assert_eq!(parsed.http_proxy, "http://127.0.0.1:7890");

    let poison_dump = "\
../evil\tPRIV\tPUB\t51820\toff
-wg0\tPRIV\tPUB\t51820\toff
wg0\tPRIV\tPUB\x1b\t51820\toff
wg0\tGOOD_PEER\tPSK\t203.0.113.1:51820\x07\t10.0.0.0/24,bad\u{202E}cidr\t0\t1\t2\toff
wg0\tBAD\u{202E}PEER\tPSK\t203.0.113.2:51820\t10.0.0.1/32\t0\t1\t2\toff
";
    let wg = parse_wg_show_dump(poison_dump);
    assert_eq!(wg.len(), 1);
    assert_eq!(wg[0].interface, "wg0");
    assert_eq!(wg[0].public_key, None);
    assert_eq!(wg[0].peers.len(), 1);
    assert_eq!(wg[0].peers[0].public_key, "GOOD_PEER");
    assert_eq!(wg[0].peers[0].endpoint, None);
    assert_eq!(wg[0].peers[0].allowed_ips, vec!["10.0.0.0/24"]);
}

#[test]
fn wireguard_dump_never_leaks_secrets_and_handles_edge_cases() {
    let (priv_a, priv_b, psk_a) = ("WG_PRIV_CANARY_XY99", "WG_PRIV_CANARY_PF88", "WG_PSK_CANARY_ZZ88");
    let (iface_15, iface_16) = ("wg0123456789abc", "wg0123456789abcd");
    let dump = format!(
        "wg1\tPEER_FIRST\t{psk_a}\t198.51.100.7:51820\t10.9.0.0/24, , (none), fd01::/64\t1700000001\tnotnum\t999999999999999999999999\t65535\textra\r\n\
         wg1\t{priv_b}\tPUB_WG1_OLD\t0\toff\r\n\
         wg1\t{priv_a}\tPUB_WG1_NEW\t1\toff\r\n\
         {iface_15}\t{priv_a}\t(none)\t65535\toff\r\n\
         {iface_16}\t{priv_a}\tPUB_TOO_LONG\t51820\toff\r\n\
         wg 0\t{priv_a}\tPUB_SPACE\t51820\toff\r\n\
         wg\x07\t{priv_a}\tPUB_CTRL\t51820\toff\r\n\
         wg\u{202E}0\t{priv_a}\tPUB_BIDI\t51820\toff\r\n\
         \t{priv_a}\tPUB_EMPTY\t51820\toff\r\n\
         wg2\t{priv_a}\tPUB_PORT_OVER\t65536\toff\r\n\
         wg2\t\t{psk_a}\t(none)\t\t0\t1\t2\t0\r\n\
         wg2\t(none)\t{psk_a}\t(none)\t\t0\t1\t2\t0\r\n\
         wg2\tPEER_EDGE\t{psk_a}\t(none)\t\tabc\t10\t20\t70000\r\n\
         wg2\tPEER_KA1\t{psk_a}\t(none)\t(none)\t0\t0\t0\t1\r\n\
         short\tline\tonly\tfour\r\n\
         six\tcols\tare\tnot\tvalid\there\r\n\
         eight\tcols\tare\talso\tnot\tvalid\tat\tall\r\n"
    );

    let wg = parse_wg_show_dump(&dump);
    let (debug_repr, json_repr) = (format!("{wg:?}"), serde_json::to_string(&wg).unwrap());
    for secret in [priv_a, priv_b, psk_a] {
        assert!(!debug_repr.contains(secret) && !json_repr.contains(secret));
    }
    assert_eq!(wg.len(), 3);
    assert_eq!((wg[0].interface.as_str(), wg[0].public_key.as_deref(), wg[0].listen_port), (iface_15, None, Some(65535)));
    assert!(wg[0].peers.is_empty());

    let p0 = &wg[1].peers[0];
    assert_eq!((wg[1].interface.as_str(), wg[1].public_key.as_deref(), wg[1].listen_port), ("wg1", Some("PUB_WG1_NEW"), Some(1)));
    assert_eq!(wg[1].peers.len(), 1);
    assert_eq!((p0.public_key.as_str(), p0.latest_handshake_epoch, p0.rx_bytes, p0.tx_bytes, p0.persistent_keepalive), ("PEER_FIRST", Some(1_700_000_001), 0, 0, Some(65535)));
    assert_eq!(p0.allowed_ips, vec!["10.9.0.0/24", "fd01::/64"]);

    assert_eq!((wg[2].interface.as_str(), wg[2].listen_port, wg[2].peers.len()), ("wg2", None, 2));
    assert_eq!((wg[2].peers[0].public_key.as_str(), wg[2].peers[0].latest_handshake_epoch, wg[2].peers[0].persistent_keepalive), ("PEER_EDGE", None, None));
    assert!(wg[2].peers[0].allowed_ips.is_empty());
    assert_eq!(wg[2].peers[1].persistent_keepalive, Some(1));

    let tmp = unique_tmp_dir("wg-sysfs-edge");
    assert!(probe_wireguard_sysfs_in(&tmp.join("does-not-exist")).is_empty());
    for (name, uevent, oper, flags) in [
        ("lo", "DEVTYPE=wireguard\n", "up", None),
        ("wg_b", "DEVTYPE=WireGuard\n", "down", Some("0xd1\n")),
        ("wg_a", "DEVTYPE=wireguard\n", "unknown", Some("123\n")),
        ("wg_c", "DEVTYPE=wireguard\n", "unknown", Some("0xzzzz\n")),
    ] {
        let d = tmp.join(name);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("uevent"), uevent).unwrap();
        fs::write(d.join("operstate"), oper).unwrap();
        if let Some(f) = flags { fs::write(d.join("flags"), f).unwrap(); }
    }
    let sf = probe_wireguard_sysfs_in(&tmp);
    let _ = fs::remove_dir_all(&tmp);
    assert_eq!(
        sf.iter().map(|i| (i.interface.as_str(), i.operstate.as_str())).collect::<Vec<_>>(),
        vec![("wg_a", "unknown"), ("wg_b", "down"), ("wg_c", "unknown")]
    );
    let merged = merge_wireguard_probes(
        vec![WireGuardInterfaceInfo { interface: "wg_b".into(), operstate: "up".into(), telemetry_limited: false, ..Default::default() }],
        sf,
    );
    assert_eq!((merged[1].operstate.as_str(), merged[1].telemetry_limited), ("down", false));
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
    assert_eq!((conns[0].name.as_str(), conns[0].autoconnect, conns[0].is_active, conns[0].is_vpn_or_tunnel), ("A:B\\C\\x\\", true, true, false));
    assert_eq!((conns[1].name.as_str(), conns[1].autoconnect, conns[1].is_active, conns[1].is_vpn_or_tunnel), ("beta", true, true, true));
    assert_eq!((conns[2].name.as_str(), conns[2].autoconnect, conns[2].is_active, conns[2].state.as_deref()), ("Alpha", true, false, Some("disconnected\\")));
    assert_eq!((conns[3].name.as_str(), conns[3].autoconnect, conns[3].is_vpn_or_tunnel), ("alpha", false, true));

    let upper = "22222222-2222-4222-8222-AABBCCDDEEFF";
    assert_eq!(validate_nm_uuid(&format!("  {upper}  ")).unwrap(), upper.to_ascii_lowercase());
    assert!(validate_nm_uuid("22222222_2222-4222-8222-222222222222").is_err());
    assert!(validate_nm_uuid("22222222-2222-4222-8222-2222222222220").is_err());
    assert!(validate_nm_profile_name(&"n".repeat(256)).is_ok());
    assert!(validate_nm_profile_name(&"n".repeat(257)).is_err());
    assert!(validate_nm_profile_name(" -bad").is_err());
    assert!(validate_nm_profile_name("bad\0name").is_err());

    for (conn_type, state) in [("LOOPBACK", None), ("wireguard", Some("activating")), ("wireguard", Some("deactivating"))] {
        let p = NmSavedConnection {
            name: "Edge".into(), uuid: upper.into(), conn_type: conn_type.into(),
            is_active: false, state: state.map(ToString::to_string), ..Default::default()
        };
        assert!(build_nmcli_delete_args(&p).is_err());
    }
}
