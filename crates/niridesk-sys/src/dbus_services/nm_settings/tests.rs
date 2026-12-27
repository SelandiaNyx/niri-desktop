//! Unit tests for `dbus_services::nm_settings`.
//!
//! - **Owns**: Pure-Rust deterministic coverage of D-Bus constants, slug mappers, DNS wire
//!   encoders, D-Bus error classification, UUID/name validators (with canonical 17 Bidi/invisible,
//!   65 C0/DEL/C1, Unicode whitespace, and UTF-8 byte-boundary matrices), active-connection
//!   matching, and bounded/sanitized address/nameserver extractors.
//! - **Does NOT own**: Live `NetworkManager` D-Bus RPCs, `nmcli` invocations, or host state.

use std::collections::HashMap;
use std::time::Duration;

use zbus::{OwnedObjectPath, OwnedVariant, Variant};

use crate::system_ops::SystemOpsError;

use super::types_and_encode::{
    MAX_NM_ACTIVE_CONNECTIONS, MAX_NM_ADDR_ENTRIES, MAX_NM_CONN_NAME_CHARS, MAX_NM_DEVICES,
    MAX_NM_DNS_SERVERS, MAX_NM_FIELD_CHARS, MAX_NM_SAVED_CONNECTIONS, NM_ACTIVE_IFACE, NM_BUS,
    NM_CONN_IFACE, NM_DEVICE_IFACE, NM_IFACE, NM_IP4_IFACE, NM_IP6_IFACE, NM_MUTATE_TIMEOUT,
    NM_PATH, NM_PROBE_TIMEOUT, NM_SETTINGS_IFACE, NM_SETTINGS_PATH, NmSettingsMap,
    apply_dns_to_settings_map, classify_nm_dbus_err, encode_ipv4_dns_u32, encode_ipv6_dns_bytes,
    extract_address_data, extract_nameserver_data, is_uuid_or_path_active, is_valid_obj_path,
    nm_active_state_slug, nm_device_state_slug, nm_device_type_slug,
    validate_nm_connection_name_dbus, validate_nm_uuid,
};

type NmVariantMap = HashMap<String, OwnedVariant>;
type ActiveEntry = (String, OwnedObjectPath);
type SlugCase = (u32, &'static str);

/// Canonical 17 Unicode Bidi override/isolate and invisible zero-width format characters.
const ALL_17_BIDI_INVISIBLE: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Representative Unicode whitespace characters outside ASCII space.
const UNICODE_WHITESPACE: [char; 16] = [
    '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2008}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{3000}',
];

fn all_65_c0_del_c1_controls() -> Vec<char> {
    (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F_u32))
        .chain(0x80_u32..=0x9F)
        .filter_map(char::from_u32)
        .collect()
}

fn obj_path(path: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(path).unwrap()
}

fn owned_str(s: &str) -> OwnedVariant {
    Variant::from(s).try_to_owned().unwrap()
}

fn owned_u32(v: u32) -> OwnedVariant {
    Variant::from(v).try_to_owned().unwrap()
}

fn make_entry(address: Option<OwnedVariant>, prefix: Option<OwnedVariant>) -> NmVariantMap {
    let mut m = NmVariantMap::new();
    if let Some(a) = address {
        m.insert("address".to_string(), a);
    }
    if let Some(p) = prefix {
        m.insert("prefix".to_string(), p);
    }
    m
}

#[test]
fn nm_constants_and_bounds_satisfy_compile_time_invariants() {
    const {
        assert!(MAX_NM_DEVICES == 64);
        assert!(MAX_NM_ACTIVE_CONNECTIONS == 64);
        assert!(MAX_NM_SAVED_CONNECTIONS == 256);
        assert!(MAX_NM_ADDR_ENTRIES == 64);
        assert!(MAX_NM_DNS_SERVERS == 32);
        assert!(MAX_NM_FIELD_CHARS == 64);
        assert!(MAX_NM_CONN_NAME_CHARS == 128);
        assert!(NM_PROBE_TIMEOUT.as_secs() == 4);
        assert!(NM_MUTATE_TIMEOUT.as_secs() == 15);
        assert!(NM_MUTATE_TIMEOUT.as_secs() > NM_PROBE_TIMEOUT.as_secs());
        assert!(ALL_17_BIDI_INVISIBLE.len() == 17);
        assert!(!NM_BUS.is_empty());
        assert!(!NM_PATH.is_empty());
        assert!(!NM_IFACE.is_empty());
        assert!(!NM_SETTINGS_PATH.is_empty());
        assert!(!NM_SETTINGS_IFACE.is_empty());
        assert!(!NM_CONN_IFACE.is_empty());
        assert!(!NM_ACTIVE_IFACE.is_empty());
        assert!(!NM_DEVICE_IFACE.is_empty());
        assert!(!NM_IP4_IFACE.is_empty());
        assert!(!NM_IP6_IFACE.is_empty());
    }
    assert_eq!(NM_PROBE_TIMEOUT, Duration::from_secs(4));
    assert_eq!(NM_MUTATE_TIMEOUT, Duration::from_secs(15));
    assert_eq!(all_65_c0_del_c1_controls().len(), 65);
    assert!(NM_PATH.starts_with('/'));
    assert!(NM_SETTINGS_PATH.starts_with(NM_PATH));
    assert!(NM_IFACE == NM_BUS);
    assert!(NM_SETTINGS_IFACE.starts_with(NM_IFACE));
    assert!(NM_CONN_IFACE.starts_with(NM_SETTINGS_IFACE));
    assert!(NM_ACTIVE_IFACE.starts_with(NM_IFACE));
    assert!(NM_DEVICE_IFACE.starts_with(NM_IFACE));
    assert!(NM_IP4_IFACE.starts_with(NM_IFACE));
    assert!(NM_IP6_IFACE.starts_with(NM_IFACE));
}

#[test]
fn maps_nm_device_types_states_and_active_states_exhaustively() {
    let type_cases: [SlugCase; 14] = [
        (0, "other"),
        (1, "ethernet"),
        (2, "wifi"),
        (3, "other"),
        (12, "other"),
        (13, "bridge"),
        (14, "generic"),
        (15, "other"),
        (16, "tun"),
        (28, "other"),
        (29, "wireguard"),
        (30, "loopback"),
        (31, "other"),
        (u32::MAX, "other"),
    ];
    for (code, expected) in type_cases {
        assert_eq!(nm_device_type_slug(code), expected, "device_type={code}");
    }

    let state_cases: [SlugCase; 24] = [
        (0, "unknown"),
        (9, "unknown"),
        (10, "unmanaged"),
        (11, "unknown"),
        (19, "unknown"),
        (20, "unavailable"),
        (21, "unknown"),
        (29, "unknown"),
        (30, "disconnected"),
        (31, "unknown"),
        (39, "unknown"),
        (40, "connecting"),
        (65, "connecting"),
        (90, "connecting"),
        (91, "unknown"),
        (99, "unknown"),
        (100, "connected"),
        (101, "unknown"),
        (109, "unknown"),
        (110, "disconnected"),
        (115, "disconnected"),
        (120, "disconnected"),
        (121, "unknown"),
        (u32::MAX, "unknown"),
    ];
    for (code, expected) in state_cases {
        assert_eq!(nm_device_state_slug(code), expected, "device_state={code}");
    }

    let active_cases: [SlugCase; 6] = [
        (0, "deactivated"),
        (1, "activating"),
        (2, "activated"),
        (3, "deactivating"),
        (4, "deactivated"),
        (u32::MAX, "deactivated"),
    ];
    for (code, expected) in active_cases {
        assert_eq!(nm_active_state_slug(code), expected, "active_state={code}");
    }
}

#[test]
fn encodes_ipv4_and_ipv6_dns_servers_including_boundaries_and_malformed_inputs() {
    assert!(encode_ipv4_dns_u32(&[]).is_empty());
    let v4 = encode_ipv4_dns_u32(&[
        "1.1.1.1",
        "  8.8.4.4\t\n",
        "0.0.0.0",
        "255.255.255.255",
        "not-an-ip",
        "256.0.0.1",
        "1.1.1.1/24",
        "01.1.1.1",
        "2606:4700:4700::1111",
        "\u{202E}1.1.1.1",
        "",
        "   ",
    ]);
    assert_eq!(
        v4,
        vec![
            u32::from_ne_bytes([1, 1, 1, 1]),
            u32::from_ne_bytes([8, 8, 4, 4]),
            u32::from_ne_bytes([0, 0, 0, 0]),
            u32::from_ne_bytes([255, 255, 255, 255]),
        ]
    );

    assert!(encode_ipv6_dns_bytes(&[]).is_empty());
    let v6 = encode_ipv6_dns_bytes(&[
        "2606:4700:4700::1111",
        "\t ::1 \n",
        "::",
        "::ffff:1.1.1.1",
        "1.1.1.1",
        "fe80::1%eth0",
        "2606:4700:4700::/48",
        "\u{2066}::1",
        "not-ipv6",
        "",
    ]);
    assert_eq!(v6.len(), 4);
    assert_eq!(v6[0].len(), 16);
    assert_eq!(&v6[0][0..4], &[0x26, 0x06, 0x47, 0x00]);
    assert_eq!(&v6[0][14..16], &[0x11, 0x11]);
    let mut loopback = [0_u8; 16];
    loopback[15] = 1;
    assert_eq!(v6[1], loopback);
    assert_eq!(v6[2], [0_u8; 16]);
    assert_eq!(
        v6[3],
        [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 1, 1, 1, 1]
    );
}

#[test]
fn classifies_nm_dbus_errors_and_validates_object_paths() {
    for phrase in [
        "org.freedesktop.DBus.Error.AccessDenied",
        "Access Denied by policy",
        "Not Authorized for action",
        "PermissionDenied",
        "permission denied",
        "Authentication required",
        "insufficient privileges",
    ] {
        let err = classify_nm_dbus_err(zbus::Error::Failure(phrase.to_string()), "Reapply");
        assert!(
            matches!(err, SystemOpsError::PermissionDenied(ref d) if d.contains(phrase)),
            "expected PermissionDenied for {phrase:?}, got {err:?}"
        );
    }

    let other = classify_nm_dbus_err(
        zbus::Error::Failure("device not managed".to_string()),
        "UpdateDns",
    );
    assert!(
        matches!(other, SystemOpsError::CommandFailed(ref d) if d.contains("UpdateDns:") && d.contains("device not managed")),
        "unexpected variant: {other:?}"
    );

    assert!(!is_valid_obj_path(&obj_path("/")));
    assert!(is_valid_obj_path(&obj_path(
        "/org/freedesktop/NetworkManager/Settings/1"
    )));
    assert!(is_valid_obj_path(&obj_path("/a")));
}

#[test]
fn nm_uuid_validator_enforces_charset_length_and_control_rejection() {
    let valid_cases = [
        ("550e8400-e29b-41d4-a716-446655440000", "550e8400-e29b-41d4-a716-446655440000"),
        ("  550e8400-e29b-41d4-a716-446655440000\t\n", "550e8400-e29b-41d4-a716-446655440000"),
        ("a", "a"),
        ("0-Z-", "0-Z-"),
    ];
    for (input, expected) in valid_cases {
        assert_eq!(validate_nm_uuid(input).unwrap(), expected, "input={input:?}");
    }
    let max_uuid = "a".repeat(64);
    assert_eq!(validate_nm_uuid(&max_uuid).unwrap(), max_uuid);
    let over_uuid = "a".repeat(65);
    assert!(validate_nm_uuid(&over_uuid).is_err());

    for bad in [
        "",
        "   ",
        "-leading",
        "a/b",
        "a..b",
        "a_b",
        "a:b",
        "a b",
        "café",
        "家庭网络",
    ] {
        assert!(validate_nm_uuid(bad).is_err(), "uuid={bad:?}");
    }
    for ch in ALL_17_BIDI_INVISIBLE {
        let s = format!("abc{ch}def");
        assert!(validate_nm_uuid(&s).is_err(), "bidi U+{:04X}", ch as u32);
    }
    for ch in all_65_c0_del_c1_controls() {
        let s = format!("abc{ch}def");
        assert!(validate_nm_uuid(&s).is_err(), "ctrl U+{:04X}", ch as u32);
    }
    for ws in UNICODE_WHITESPACE {
        let s = format!("{ws}");
        assert!(validate_nm_uuid(&s).is_err(), "ws U+{:04X}", ws as u32);
    }
}

#[test]
fn nm_connection_name_validator_checks_bidi_controls_whitespace_and_utf8_byte_cap() {
    assert_eq!(
        validate_nm_connection_name_dbus("Wired connection 1").unwrap(),
        "Wired connection 1"
    );
    // `validate_nm_connection_name_dbus` checks controls/Bidi before trimming, returns the trimmed
    // slice, and checks UTF-8 byte length (`name.len() > 256`, vs `MAX_NM_CONN_NAME_CHARS` = 128).
    assert_eq!(
        validate_nm_connection_name_dbus("  家庭网络 🚀  ").unwrap(),
        "家庭网络 🚀"
    );
    assert!(validate_nm_connection_name_dbus("\n家庭网络").is_err());
    assert!(validate_nm_connection_name_dbus("\u{202E}家庭网络").is_err());
    assert!(validate_nm_connection_name_dbus("家庭网络\x07").is_err());
    assert_eq!(
        validate_nm_connection_name_dbus(&"w".repeat(256)).unwrap().len(),
        256
    );
    assert!(validate_nm_connection_name_dbus(&"w".repeat(257)).is_err());

    let emoji_256_bytes = "🚀".repeat(64);
    assert_eq!(emoji_256_bytes.len(), 256);
    assert!(validate_nm_connection_name_dbus(&emoji_256_bytes).is_ok());
    let emoji_260_bytes = "🚀".repeat(65);
    assert_eq!(emoji_260_bytes.len(), 260);
    assert!(validate_nm_connection_name_dbus(&emoji_260_bytes).is_err());

    let cjk_255_bytes = "网".repeat(85);
    assert_eq!(cjk_255_bytes.len(), 255);
    assert!(validate_nm_connection_name_dbus(&cjk_255_bytes).is_ok());
    let cjk_258_bytes = "网".repeat(86);
    assert_eq!(cjk_258_bytes.len(), 258);
    assert!(validate_nm_connection_name_dbus(&cjk_258_bytes).is_err());

    for bad in ["", "   ", "\t\n\r"] {
        assert!(
            validate_nm_connection_name_dbus(bad).is_err(),
            "name={bad:?}"
        );
    }
    for ws in UNICODE_WHITESPACE {
        let only_ws = ws.to_string();
        assert!(
            validate_nm_connection_name_dbus(&only_ws).is_err(),
            "ws-only U+{:04X}",
            ws as u32
        );
    }
    for ch in ALL_17_BIDI_INVISIBLE {
        let s = format!("wifi{ch}home");
        assert!(
            validate_nm_connection_name_dbus(&s).is_err(),
            "bidi U+{:04X}",
            ch as u32
        );
    }
    for ch in all_65_c0_del_c1_controls() {
        let s = format!("wifi{ch}home");
        assert!(
            validate_nm_connection_name_dbus(&s).is_err(),
            "ctrl U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn mutates_nm_settings_map_preserving_unrelated_keys_and_handling_all_dns_combos() {
    let mut map = NmSettingsMap::new();
    let mut ipv4 = NmVariantMap::new();
    ipv4.insert("dns-data".to_string(), owned_str("legacy"));
    ipv4.insert("method".to_string(), owned_str("manual"));
    map.insert("ipv4".to_string(), ipv4);
    let mut ipv6 = NmVariantMap::new();
    ipv6.insert("dns-data".to_string(), owned_str("legacy-v6"));
    ipv6.insert("method".to_string(), owned_str("auto"));
    map.insert("ipv6".to_string(), ipv6);

    // Dual-stack DNS replaces `dns-data`, preserves `method`, sets `ignore-auto-dns = true`.
    apply_dns_to_settings_map(
        &mut map,
        encode_ipv4_dns_u32(&["1.1.1.1"]),
        encode_ipv6_dns_bytes(&["2606:4700:4700::1111"]),
    );
    assert!(!map["ipv4"].contains_key("dns-data"));
    assert_eq!(String::try_from(map["ipv4"]["method"].clone()).unwrap(), "manual");
    assert!(bool::try_from(map["ipv4"]["ignore-auto-dns"].clone()).unwrap());
    assert!(!map["ipv6"].contains_key("dns-data"));
    assert_eq!(String::try_from(map["ipv6"]["method"].clone()).unwrap(), "auto");
    assert!(bool::try_from(map["ipv6"]["ignore-auto-dns"].clone()).unwrap());

    // IPv4-only still sets `ignore-auto-dns = true` on both families.
    apply_dns_to_settings_map(&mut map, encode_ipv4_dns_u32(&["9.9.9.9"]), Vec::new());
    assert!(bool::try_from(map["ipv4"]["ignore-auto-dns"].clone()).unwrap());
    assert!(bool::try_from(map["ipv6"]["ignore-auto-dns"].clone()).unwrap());

    // IPv6-only still sets `ignore-auto-dns = true` on both families.
    apply_dns_to_settings_map(&mut map, Vec::new(), encode_ipv6_dns_bytes(&["::1"]));
    assert!(bool::try_from(map["ipv4"]["ignore-auto-dns"].clone()).unwrap());
    assert!(bool::try_from(map["ipv6"]["ignore-auto-dns"].clone()).unwrap());

    // Clearing both resets `ignore-auto-dns = false`.
    apply_dns_to_settings_map(&mut map, Vec::new(), Vec::new());
    assert!(!bool::try_from(map["ipv4"]["ignore-auto-dns"].clone()).unwrap());
    assert!(!bool::try_from(map["ipv6"]["ignore-auto-dns"].clone()).unwrap());
    assert!(map["ipv4"].contains_key("dns"));
    assert!(map["ipv6"].contains_key("dns"));
}

#[test]
fn active_delete_guard_handles_empty_uuid_case_path_and_non_match() {
    let p1 = obj_path("/org/freedesktop/NetworkManager/Settings/1");
    let p2 = obj_path("/org/freedesktop/NetworkManager/Settings/2");
    let empty: Vec<ActiveEntry> = Vec::new();
    assert!(!is_uuid_or_path_active(&empty, "550e8400-e29b-41d4-a716-446655440000", &p1));

    let active: Vec<ActiveEntry> = vec![("550E8400-E29B-41D4-A716-446655440000".to_string(), p1.clone())];
    assert!(is_uuid_or_path_active(&active, "550e8400-e29b-41d4-a716-446655440000", &p2));
    assert!(is_uuid_or_path_active(&active, "other-uuid", &p1));
    assert!(is_uuid_or_path_active(&active, "550e8400-e29b-41d4-a716-446655440000", &p1));
    assert!(!is_uuid_or_path_active(&active, "other-uuid", &p2));
}

#[test]
fn nm_extractors_sanitize_all_controls_bound_fields_and_respect_entry_caps() {
    assert!(extract_address_data(Vec::new()).is_empty());
    assert!(extract_nameserver_data(Vec::new()).is_empty());

    let mut hostile = String::from("  10.0.0.1\r\n\t");
    hostile.extend(ALL_17_BIDI_INVISIBLE);
    hostile.extend(all_65_c0_del_c1_controls());
    hostile.extend(UNICODE_WHITESPACE);
    hostile.push_str("ok  ");

    let addr_cases = vec![
        make_entry(None, Some(owned_u32(24))),
        make_entry(Some(owned_u32(42)), Some(owned_u32(24))),
        make_entry(Some(owned_str("  \u{202E}\x07\u{FEFF}\n ")), Some(owned_u32(24))),
        make_entry(Some(owned_str(&hostile)), Some(owned_u32(24))),
        make_entry(Some(owned_str("192.168.1.5")), None),
        make_entry(Some(owned_str("192.168.1.6")), Some(owned_str("bad-prefix"))),
        make_entry(Some(owned_str("fe80::1")), Some(owned_u32(64))),
        make_entry(Some(owned_str(&"a".repeat(MAX_NM_FIELD_CHARS + 20))), Some(owned_u32(0))),
    ];
    let parsed = extract_address_data(addr_cases);
    assert_eq!(parsed.len(), 5);
    assert!(parsed[0].starts_with("10.0.0.1 "));
    assert!(parsed[0].ends_with("/24"));
    for ch in ALL_17_BIDI_INVISIBLE {
        assert!(!parsed[0].contains(ch), "leaked bidi U+{:04X}", ch as u32);
    }
    for ch in all_65_c0_del_c1_controls() {
        assert!(!parsed[0].contains(ch), "leaked ctrl U+{:04X}", ch as u32);
    }
    assert_eq!(parsed[1], "192.168.1.5");
    assert_eq!(parsed[2], "192.168.1.6");
    assert_eq!(parsed[3], "fe80::1/64");
    assert!(parsed[4].ends_with("…/0"));
    assert_eq!(parsed[4].trim_end_matches("/0").chars().count(), MAX_NM_FIELD_CHARS);

    let capped_addrs = (0..(MAX_NM_ADDR_ENTRIES + 10))
        .map(|i| make_entry(Some(owned_str(&format!("10.0.0.{}", i % 250))), Some(owned_u32(24))))
        .collect();
    assert_eq!(extract_address_data(capped_addrs).len(), MAX_NM_ADDR_ENTRIES);

    // Regression: leading malformed entries must not consume the `MAX_NM_ADDR_ENTRIES` budget.
    let mut poisoned_addrs: Vec<NmVariantMap> =
        (0..MAX_NM_ADDR_ENTRIES).map(|_| make_entry(None, None)).collect();
    poisoned_addrs.push(make_entry(Some(owned_str("10.0.0.99")), Some(owned_u32(24))));
    assert_eq!(extract_address_data(poisoned_addrs), vec!["10.0.0.99/24".to_string()]);

    let mut poisoned_capped: Vec<NmVariantMap> =
        (0..MAX_NM_ADDR_ENTRIES).map(|_| make_entry(Some(owned_str(" \u{202E}\x07 ")), None)).collect();
    for i in 0..(MAX_NM_ADDR_ENTRIES + 5) {
        poisoned_capped.push(make_entry(
            Some(owned_str(&format!("10.1.0.{}", i % 250))),
            Some(owned_u32(24)),
        ));
    }
    let parsed_poisoned_capped = extract_address_data(poisoned_capped);
    assert_eq!(parsed_poisoned_capped.len(), MAX_NM_ADDR_ENTRIES);
    assert_eq!(parsed_poisoned_capped[0], "10.1.0.0/24");

    let ns_cases = vec![
        make_entry(None, None),
        make_entry(Some(owned_u32(123)), None),
        make_entry(Some(owned_str(" \u{200B}\x00\u{3000} ")), None),
        make_entry(Some(owned_str(&hostile)), None),
        make_entry(Some(owned_str(&"网".repeat(MAX_NM_FIELD_CHARS + 10))), None),
    ];
    let parsed_ns = extract_nameserver_data(ns_cases);
    assert_eq!(parsed_ns.len(), 2);
    for ch in ALL_17_BIDI_INVISIBLE {
        assert!(!parsed_ns[0].contains(ch), "leaked bidi U+{:04X}", ch as u32);
    }
    assert!(parsed_ns[1].ends_with('…'));
    assert_eq!(parsed_ns[1].chars().count(), MAX_NM_FIELD_CHARS);

    let capped_ns = (0..(MAX_NM_DNS_SERVERS + 10))
        .map(|i| make_entry(Some(owned_str(&format!("1.1.1.{}\u{2066}\n", i % 250))), None))
        .collect();
    let parsed_capped_ns = extract_nameserver_data(capped_ns);
    assert_eq!(parsed_capped_ns.len(), MAX_NM_DNS_SERVERS);
    assert!(!parsed_capped_ns[0].contains('\u{2066}'));

    // Regression: leading malformed entries must not consume the `MAX_NM_DNS_SERVERS` budget.
    let mut poisoned_ns: Vec<NmVariantMap> =
        (0..MAX_NM_DNS_SERVERS).map(|_| make_entry(None, None)).collect();
    poisoned_ns.push(make_entry(Some(owned_str("1.1.1.1")), None));
    assert_eq!(extract_nameserver_data(poisoned_ns), vec!["1.1.1.1".to_string()]);

    let mut poisoned_capped_ns: Vec<NmVariantMap> = (0..MAX_NM_DNS_SERVERS)
        .map(|_| make_entry(Some(owned_str(" \u{202E}\x07 ")), None))
        .collect();
    for i in 0..(MAX_NM_DNS_SERVERS + 5) {
        poisoned_capped_ns.push(make_entry(
            Some(owned_str(&format!("8.8.8.{}", i % 250))),
            None,
        ));
    }
    let parsed_poisoned_capped_ns = extract_nameserver_data(poisoned_capped_ns);
    assert_eq!(parsed_poisoned_capped_ns.len(), MAX_NM_DNS_SERVERS);
    assert_eq!(parsed_poisoned_capped_ns[0], "8.8.8.0");
}
