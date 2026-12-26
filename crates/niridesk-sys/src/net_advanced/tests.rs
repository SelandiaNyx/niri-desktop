//! Unit Tests for `net_advanced` (NM Profiles, WireGuard Dump/Sysfs, Proxy Drop-in & `/etc/hosts`).

use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::system_ops::write_staged_polkit_file;

use super::*;

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let p = env::temp_dir().join(format!(
        "niridesk-netadv-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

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
fn validates_writes_reads_and_isolates_proxy_environment_d_dropin() {
    assert_eq!(
        validate_proxy_url("http://127.0.0.1:7890").unwrap(),
        "http://127.0.0.1:7890"
    );
    assert_eq!(
        validate_proxy_url("SOCKS5H://[::1]:1080").unwrap(),
        "socks5h://[::1]:1080"
    );
    assert_eq!(
        validate_proxy_url("https://user:pass@proxy.corp.local:8443/").unwrap(),
        "https://user:pass@proxy.corp.local:8443/"
    );

    for bad_url in [
        "ftp://127.0.0.1:21",
        "http://127.0.0.1",
        "http://127.0.0.1:0",
        "http://127.0.0.1:70000",
        "http://bad host:8080",
        "http://127.0.0.1:7890/path",
        "http://127.0.0.1:7890\nEVIL=1",
        "http://127.0.0.1:7890;rm",
    ] {
        assert!(
            validate_proxy_url(bad_url).is_err(),
            "expected proxy URL validation failure for {bad_url:?}"
        );
    }

    assert_eq!(
        validate_no_proxy_list("localhost, 127.0.0.1, ::1, .corp.local, 10.0.0.0/8").unwrap(),
        "localhost,127.0.0.1,::1,.corp.local,10.0.0.0/8"
    );
    assert!(validate_no_proxy_list("localhost,,127.0.0.1").is_err());
    assert!(validate_no_proxy_list("bad host").is_err());
    assert!(validate_no_proxy_list("localhost\nEVIL=1").is_err());

    let tmp = unique_tmp_dir("proxy");
    let env_dir = tmp.join("environment.d");
    fs::create_dir_all(&env_dir).unwrap();
    let sibling = env_dir.join("10-user-custom.conf");
    fs::write(&sibling, "EDITOR=nvim\n").unwrap();

    let target = env_dir.join("60-niridesk-proxy.conf");
    let cfg = SystemProxyConfig {
        enabled: true,
        http_proxy: "http://127.0.0.1:7890".into(),
        https_proxy: "http://127.0.0.1:7890".into(),
        all_proxy: "socks5://127.0.0.1:7891".into(),
        no_proxy: "localhost, 127.0.0.1, ::1".into(),
    };
    apply_system_proxy_config_at(&target, &cfg).unwrap();
    assert!(target.is_file());
    let raw = fs::read_to_string(&target).unwrap();
    assert!(raw.contains("HTTP_PROXY=http://127.0.0.1:7890\n"));
    assert!(raw.contains("http_proxy=http://127.0.0.1:7890\n"));
    assert!(raw.contains("HTTPS_PROXY=http://127.0.0.1:7890\n"));
    assert!(raw.contains("ALL_PROXY=socks5://127.0.0.1:7891\n"));
    assert!(raw.contains("no_proxy=localhost,127.0.0.1,::1\n"));

    let parsed = probe_system_proxy_config_at(&target);
    assert!(parsed.enabled);
    assert_eq!(parsed.http_proxy, "http://127.0.0.1:7890");
    assert_eq!(parsed.all_proxy, "socks5://127.0.0.1:7891");
    assert_eq!(parsed.no_proxy, "localhost,127.0.0.1,::1");

    // Disabling removes ONLY 60-niridesk-proxy.conf and leaves sibling untouched
    let disabled = SystemProxyConfig {
        enabled: false,
        ..cfg
    };
    apply_system_proxy_config_at(&target, &disabled).unwrap();
    assert!(!target.exists());
    assert_eq!(fs::read_to_string(&sibling).unwrap(), "EDITOR=nvim\n");

    // Cannot enable with all proxy URLs empty
    assert!(
        apply_system_proxy_config_at(
            &target,
            &SystemProxyConfig {
                enabled: true,
                http_proxy: String::new(),
                https_proxy: String::new(),
                all_proxy: String::new(),
                no_proxy: "localhost".into(),
            }
        )
        .is_err()
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn lossless_hosts_marker_patch_and_polkit_args_work_cleanly() {
    assert_eq!(validate_hosts_ip("127.0.0.1").unwrap(), "127.0.0.1");
    assert_eq!(validate_hosts_ip("2001:db8:0:0::1").unwrap(), "2001:db8::1");
    assert!(validate_hosts_ip("999.0.0.1").is_err());
    assert!(validate_hosts_ip("127.0.0.1/24").is_err());

    assert_eq!(
        validate_hosts_hostname("api.dev.local").unwrap(),
        "api.dev.local"
    );
    assert!(validate_hosts_hostname("-bad.local").is_err());
    assert!(validate_hosts_hostname("bad..local").is_err());
    assert!(validate_hosts_hostname("bad host").is_err());

    let base_hosts = "\
# Static table lookup for hostnames.
# See hosts(5) for details.
127.0.0.1\tlocalhost
::1\t\tlocalhost
192.168.1.50\tnas.home # manual entry
";
    let entries = vec![
        CustomHostEntry {
            ip: "127.0.0.1".into(),
            hostnames: vec!["api.local".into(), "web.local".into()],
            comment: Some("local dev".into()),
        },
        CustomHostEntry {
            ip: "::1".into(),
            hostnames: vec!["ipv6-dev.local".into()],
            comment: None,
        },
    ];

    let patched = patch_etc_hosts_block(base_hosts, &entries).unwrap();
    assert!(patched.starts_with(base_hosts));
    assert!(patched.contains("# BEGIN NIRIDESK HOSTS\n"));
    assert!(patched.contains("127.0.0.1 api.local web.local # local dev\n"));
    assert!(patched.contains("::1 ipv6-dev.local\n"));
    assert!(patched.contains("# END NIRIDESK HOSTS\n"));

    let parsed_entries = parse_niridesk_hosts_block(&patched).unwrap();
    assert_eq!(parsed_entries, entries);
    assert_eq!(count_external_hosts_entries(&patched), 3);

    // Update block in place while preserving trailing manual entry added later
    let with_tail = format!("{patched}\n10.0.0.99 extra-manual\n");
    let updated = patch_etc_hosts_block(
        &with_tail,
        &[CustomHostEntry {
            ip: "10.10.0.5".into(),
            hostnames: vec!["db.internal".into()],
            comment: None,
        }],
    )
    .unwrap();
    assert!(updated.contains("192.168.1.50\tnas.home # manual entry\n"));
    assert!(updated.contains("10.0.0.99 extra-manual\n"));
    assert!(!updated.contains("api.local"));
    assert!(updated.contains("10.10.0.5 db.internal\n"));
    assert_eq!(count_external_hosts_entries(&updated), 4);

    // Removing all custom entries leaves all original lines intact
    let cleared = patch_etc_hosts_block(&patched, &[]).unwrap();
    assert_eq!(cleared, base_hosts);

    // Unclosed / unmatched markers are safely rejected instead of corrupting /etc/hosts
    let broken = format!("{base_hosts}\n{HOSTS_BEGIN_MARKER}\n127.0.0.1 broken.local\n");
    assert!(patch_etc_hosts_block(&broken, &entries).is_err());

    // Probe file in temp dir + Polkit arg check
    let tmp = unique_tmp_dir("hosts");
    let hosts_tmp = tmp.join("hosts");
    fs::write(&hosts_tmp, &patched).unwrap();
    let snap = probe_etc_hosts_entries_at(&hosts_tmp).unwrap();
    assert!(snap.hosts_file_exists);
    assert_eq!(snap.custom_entries, entries);
    assert_eq!(snap.system_entries_count, 3);

    let missing_snap = probe_etc_hosts_entries_at(&tmp.join("missing-hosts")).unwrap();
    assert!(!missing_snap.hosts_file_exists);
    assert!(missing_snap.custom_entries.is_empty());

    let staged = write_staged_polkit_file(patched.as_bytes()).unwrap();
    let polkit_args = build_hosts_polkit_args(&staged.file_path).unwrap();
    assert_eq!(polkit_args[0], "install");
    assert_eq!(polkit_args[1], "-Dm0644");
    assert_eq!(polkit_args[3], ETC_HOSTS_PATH);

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
fn rejects_symlinked_proxy_dropin_on_read() {
    let tmp = unique_tmp_dir("proxy-symlink");
    let env_dir = tmp.join("environment.d");
    fs::create_dir_all(&env_dir).unwrap();

    let real_target = env_dir.join("real-proxy.conf");
    let link_path = env_dir.join("60-niridesk-proxy.conf");
    let cfg = SystemProxyConfig {
        enabled: true,
        http_proxy: "http://127.0.0.1:7890".into(),
        https_proxy: String::new(),
        all_proxy: String::new(),
        no_proxy: "localhost,127.0.0.1".into(),
    };
    apply_system_proxy_config_at(&real_target, &cfg).unwrap();
    let regular = probe_system_proxy_config_at(&real_target);

    std::os::unix::fs::symlink(&real_target, &link_path).unwrap();
    let via_link = probe_system_proxy_config_at(&link_path);
    let write_rejected = apply_system_proxy_config_at(&link_path, &cfg).is_err();
    let remove_rejected = apply_system_proxy_config_at(
        &link_path,
        &SystemProxyConfig {
            enabled: false,
            ..cfg
        },
    )
    .is_err();
    let target_intact = fs::read_to_string(&real_target)
        .unwrap()
        .contains("HTTP_PROXY=http://127.0.0.1:7890\n");

    let _ = fs::remove_dir_all(&tmp);

    assert!(regular.enabled);
    assert_eq!(regular.http_proxy, "http://127.0.0.1:7890");
    assert!(!via_link.enabled);
    assert!(via_link.http_proxy.is_empty());
    assert!(via_link.https_proxy.is_empty());
    assert!(via_link.all_proxy.is_empty());
    assert_eq!(via_link.no_proxy, "localhost,127.0.0.1,::1");
    assert!(write_rejected);
    assert!(remove_rejected);
    assert!(target_intact);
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

#[test]
fn proxy_url_no_proxy_and_dropin_codec_cover_edge_cases() {
    use std::os::unix::fs::PermissionsExt;

    assert!(validate_proxy_url("   ").unwrap().is_empty());
    for scheme in ["HTTP", "Https", "SOCKS4", "socks4a", "SoCkS5", "socks5h"] {
        assert_eq!(validate_proxy_url(&format!("{scheme}://127.0.0.1:1080")).unwrap(), format!("{}://127.0.0.1:1080", scheme.to_ascii_lowercase()));
    }
    assert_eq!(validate_proxy_url("http://[2001:db8::1]:1").unwrap(), "http://[2001:db8::1]:1");
    assert_eq!(validate_proxy_url("http://127.0.0.1:65535").unwrap(), "http://127.0.0.1:65535");
    assert!(validate_proxy_url(&format!("http://{}@127.0.0.1:8080", "u".repeat(490))).is_ok());
    assert!(validate_proxy_url(&format!("http://{}@127.0.0.1:8080", "u".repeat(491))).is_err());
    for bad in [
        "127.0.0.1:8080", "http:///", "http://127.0.0.1:8080//", "http://@127.0.0.1:8080",
        "http://user@:8080", "http://[::1:8080", "http://[notv6]:8080", "http://[::1]",
        "http://-bad:8080", "http://127.0.0.1:", "http://127.0.0.1:+80", "http://127.0.0.1:65536",
        "http://127.0.0.1:8080?x=1", "http://127.0.0.1:8080\"x", "http://127.0.0.1:8080$x", "http://127.0.0.1:8080`id`",
    ] {
        assert!(validate_proxy_url(bad).is_err(), "expected err for {bad:?}");
    }

    assert!(validate_no_proxy_list("   ").unwrap().is_empty());
    assert_eq!(
        validate_no_proxy_list("*, LocalHost, localhost, [::1], 10.0.0.0/8, 192.168.1.0/32, fd00::/128, .corp.local:443, 127.0.0.1:3128").unwrap(),
        "*,LocalHost,[::1],10.0.0.0/8,192.168.1.0/32,fd00::/128,.corp.local:443,127.0.0.1:3128"
    );
    for bad in ["10.0.0.0/33", "fd00::/129", "10.0.0.0/abc", "10.0.0.0/", "localhost:0", "localhost:65536", ".::1", ",localhost", "localhost,"] {
        assert!(validate_no_proxy_list(bad).is_err(), "expected err for {bad:?}");
    }
    assert!(validate_no_proxy_list(&format!("{}:8080", "a".repeat(1020))).is_err());

    let parsed = parse_proxy_environment_d_conf(
        "# comment\nNO_EQUALS_LINE\nOTHER=ignored\nhttp_proxy=http://127.0.0.1:1001\n\
         HTTP_PROXY='http://127.0.0.1:1002'\nhttps_proxy=\"http://127.0.0.1:1003\"\n\
         ALL_PROXY=\"socks5://127.0.0.1:1004\nNO_PROXY=localhost\u{200B}\x07\n",
    );
    assert!(parsed.enabled);
    assert_eq!(parsed.http_proxy, "http://127.0.0.1:1002");
    assert_eq!(parsed.https_proxy, "http://127.0.0.1:1003");
    assert_eq!(parsed.all_proxy, "\"socks5://127.0.0.1:1004");
    assert_eq!(parsed.no_proxy, "localhost");
    assert!(!parse_proxy_environment_d_conf("NO_PROXY=localhost\n").enabled);

    let rendered = render_proxy_environment_d_conf(&SystemProxyConfig {
        enabled: false, http_proxy: "http://127.0.0.1:7890".into(), ..Default::default()
    }).unwrap();
    assert!(rendered.contains("HTTP_PROXY=http://127.0.0.1:7890\n") && !rendered.contains("HTTPS_PROXY=") && !rendered.contains("NO_PROXY="));
    assert!(render_proxy_environment_d_conf(&SystemProxyConfig::default()).is_err());
    assert!(render_proxy_environment_d_conf(&SystemProxyConfig {
        http_proxy: "http://127.0.0.1:7890".into(), no_proxy: "bad host".into(), ..Default::default()
    }).is_err());

    let tmp = unique_tmp_dir("proxy-edge");
    let target = tmp.join("60-niridesk-proxy.conf");
    let missing = probe_system_proxy_config_at(&target);
    assert!(!missing.enabled);
    assert_eq!(missing.no_proxy, "localhost,127.0.0.1,::1");
    assert!(apply_system_proxy_config_at(&target, &missing).is_ok());
    apply_system_proxy_config_at(&target, &SystemProxyConfig { enabled: true, http_proxy: "http://127.0.0.1:7890".into(), ..Default::default() }).unwrap();
    let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
    let _ = fs::remove_dir_all(&tmp);
    assert_eq!(mode, 0o600);
}

#[test]
fn hosts_validation_crlf_marker_errors_and_malformed_lines() {
    let mk = |hosts: Vec<String>, comment: Option<String>| CustomHostEntry { ip: "127.0.0.1".into(), hostnames: hosts, comment };

    assert!(validate_hosts_ip("   ").is_err());
    assert_eq!(validate_hosts_ip("  2001:0db8::1  ").unwrap(), "2001:db8::1");
    assert!(validate_hosts_ip("fe80::1%eth0").is_err());

    let lbl63 = "a".repeat(63);
    assert_eq!(validate_hosts_hostname("localhost").unwrap(), "localhost");
    assert!(validate_hosts_hostname(&lbl63).is_ok());
    assert!(validate_hosts_hostname(&"a".repeat(64)).is_err());
    assert!(validate_hosts_hostname(&format!("{lbl63}.{lbl63}.{lbl63}.{}", "b".repeat(61))).is_ok());
    assert!(validate_hosts_hostname(&format!("{lbl63}.{lbl63}.{lbl63}.{}", "b".repeat(62))).is_err());
    for bad in [".a.local", "a.local.", "a-.local", "api_dev.local", "本地.test"] {
        assert!(validate_hosts_hostname(bad).is_err(), "expected err for {bad:?}");
    }

    assert_eq!(parse_hostnames_input("API.local  api.local\tweb.local").unwrap(), vec!["API.local", "web.local"]);
    for bad in ["", "   ", "a\nb", "a\rb", "a\0b", "a #c"] { assert!(parse_hostnames_input(bad).is_err()); }

    let ok_16: Vec<String> = (0..16).map(|i| format!("h{i}.local")).collect();
    let bad_17: Vec<String> = (0..17).map(|i| format!("h{i}.local")).collect();
    assert!(validate_custom_host_entry(&mk(vec![], None)).is_err());
    assert!(validate_custom_host_entry(&mk(bad_17, None)).is_err());
    assert_eq!(validate_custom_host_entry(&mk(ok_16, Some("  #  note  ".into()))).unwrap().comment.as_deref(), Some("note"));
    assert_eq!(validate_custom_host_entry(&mk(vec!["a.local".into()], Some("  ###  ".into()))).unwrap().comment, None);
    assert!(validate_custom_host_entry(&mk(vec!["a.local".into()], Some("c".repeat(120)))).is_ok());
    for bad_c in ["c".repeat(121), "a\nb".into(), "a\rb".into(), "a\tb".into(), "a\x07b".into()] {
        assert!(validate_custom_host_entry(&mk(vec!["a.local".into()], Some(bad_c))).is_err());
    }

    let sample = CustomHostEntry { ip: "10.0.0.5".into(), hostnames: vec!["dev.local".into()], comment: None };
    assert!(patch_etc_hosts_block("", &[]).unwrap().is_empty());
    assert!(patch_etc_hosts_block("", std::slice::from_ref(&sample)).unwrap().starts_with(HOSTS_BEGIN_MARKER));
    assert!(patch_etc_hosts_block("127.0.0.1 localhost", std::slice::from_ref(&sample)).unwrap().contains("localhost\n\n# BEGIN NIRIDESK HOSTS\n"));
    assert!(!patch_etc_hosts_block("127.0.0.1 localhost\n\n", std::slice::from_ref(&sample)).unwrap().contains("\n\n\n"));

    let crlf_base = "127.0.0.1\tlocalhost\r\n::1\tlocalhost\r\n";
    let crlf_patched = patch_etc_hosts_block(crlf_base, std::slice::from_ref(&sample)).unwrap();
    assert!(crlf_patched.starts_with(crlf_base));
    assert_eq!(patch_etc_hosts_block(&crlf_patched, &[]).unwrap(), crlf_base);
    let crlf_mid = "127.0.0.1\tlocalhost\r\n# BEGIN NIRIDESK HOSTS\r\n10.0.0.1 old.local\r\n# END NIRIDESK HOSTS\r\n192.168.1.9\tkeep.local\r\n";
    assert_eq!(parse_niridesk_hosts_block(crlf_mid).unwrap().len(), 1);
    let crlf_updated = patch_etc_hosts_block(crlf_mid, std::slice::from_ref(&sample)).unwrap();
    assert!(crlf_updated.starts_with("127.0.0.1\tlocalhost\r\n") && crlf_updated.ends_with("192.168.1.9\tkeep.local\r\n"));
    assert_eq!(patch_etc_hosts_block(crlf_mid, &[]).unwrap(), "127.0.0.1\tlocalhost\r\n192.168.1.9\tkeep.local\r\n");

    let no_eof_nl = "127.0.0.1 localhost\n# BEGIN NIRIDESK HOSTS\n10.0.0.1 a.local\n# END NIRIDESK HOSTS";
    assert_eq!(parse_niridesk_hosts_block(no_eof_nl).unwrap().len(), 1);
    assert_eq!(patch_etc_hosts_block(no_eof_nl, &[]).unwrap(), "127.0.0.1 localhost\n");

    let dup_begin = format!("{HOSTS_BEGIN_MARKER}\n{HOSTS_BEGIN_MARKER}\n{HOSTS_END_MARKER}\n");
    let end_first = format!("{HOSTS_END_MARKER}\n{HOSTS_BEGIN_MARKER}\n");
    let dup_end = format!("{HOSTS_BEGIN_MARKER}\n{HOSTS_END_MARKER}\n{HOSTS_END_MARKER}\n");
    let unclosed = format!("127.0.0.1 localhost\n{HOSTS_BEGIN_MARKER}\n10.0.0.1 orphan.local\n");
    for broken in [&dup_begin, &end_first, &dup_end, &unclosed] {
        assert!(parse_niridesk_hosts_block(broken).is_err() && patch_etc_hosts_block(broken, std::slice::from_ref(&sample)).is_err());
    }
    assert_eq!(count_external_hosts_entries(&unclosed), 2);

    let messy = format!("{HOSTS_BEGIN_MARKER}\n\n# comment\nnot-an-ip a.local\n127.0.0.1\n127.0.0.1 bad_host good.local #\n{HOSTS_END_MARKER}\n");
    assert_eq!(parse_niridesk_hosts_block(&messy).unwrap(), vec![mk(vec!["good.local".into()], None)]);
    assert!(build_hosts_polkit_args(std::path::Path::new(ETC_HOSTS_PATH)).is_err());
}
