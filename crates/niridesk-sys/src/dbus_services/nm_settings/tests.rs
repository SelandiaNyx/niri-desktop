//! Unit tests for `dbus_services::nm_settings`.

use std::collections::HashMap;

use zbus::{OwnedObjectPath, Variant};

use super::types_and_encode::{
    MAX_NM_ADDR_ENTRIES, MAX_NM_DNS_SERVERS, NmSettingsMap, apply_dns_to_settings_map,
    encode_ipv4_dns_u32, encode_ipv6_dns_bytes, extract_address_data, extract_nameserver_data,
    is_uuid_or_path_active, nm_active_state_slug, nm_device_state_slug, nm_device_type_slug,
    validate_nm_connection_name_dbus, validate_nm_uuid,
};

#[test]
fn maps_nm_device_types_and_states_accurately() {
    assert_eq!(nm_device_type_slug(1), "ethernet");
    assert_eq!(nm_device_type_slug(2), "wifi");
    assert_eq!(nm_device_type_slug(13), "bridge");
    assert_eq!(nm_device_type_slug(29), "wireguard");
    assert_eq!(nm_device_state_slug(100), "connected");
    assert_eq!(nm_device_state_slug(30), "disconnected");
    assert_eq!(nm_device_state_slug(20), "unavailable");
    assert_eq!(nm_active_state_slug(2), "activated");
    assert_eq!(nm_active_state_slug(1), "activating");
}

#[test]
fn encodes_ipv4_and_ipv6_dns_servers_for_nm_dbus() {
    let v4 = encode_ipv4_dns_u32(&["1.1.1.1", "8.8.4.4", "not-an-ip"]);
    assert_eq!(
        v4,
        vec![
            u32::from_ne_bytes([1, 1, 1, 1]),
            u32::from_ne_bytes([8, 8, 4, 4])
        ]
    );
    let v6 = encode_ipv6_dns_bytes(&["2606:4700:4700::1111"]);
    assert_eq!(v6.len(), 1);
    assert_eq!(v6[0].len(), 16);
    assert_eq!(&v6[0][0..4], &[0x26, 0x06, 0x47, 0x00]);
}

#[test]
fn mutates_nm_settings_map_replacing_dns_data_with_dns() {
    let mut map = NmSettingsMap::new();
    let mut ipv4 = HashMap::new();
    ipv4.insert(
        "dns-data".to_string(),
        Variant::from(vec!["9.9.9.9"]).try_to_owned().unwrap(),
    );
    map.insert("ipv4".to_string(), ipv4);

    apply_dns_to_settings_map(
        &mut map,
        encode_ipv4_dns_u32(&["1.1.1.1"]),
        encode_ipv6_dns_bytes(&["2606:4700:4700::1111"]),
    );
    let v4 = map.get("ipv4").unwrap();
    assert!(!v4.contains_key("dns-data"));
    assert!(v4.contains_key("dns"));
    assert!(bool::try_from(v4.get("ignore-auto-dns").unwrap().clone()).unwrap());
    let v6 = map.get("ipv6").unwrap();
    assert!(v6.contains_key("dns"));
}

#[test]
fn nm_validators_reject_malformed_uuids_and_connection_names() {
    for bad_uuid in ["", "   ", "-leading", "a/b", "a..b", "a\0b", "a\nb"] {
        assert!(validate_nm_uuid(bad_uuid).is_err(), "uuid={bad_uuid:?}");
    }
    let long_uuid = "a".repeat(65);
    assert!(validate_nm_uuid(&long_uuid).is_err());
    assert_eq!(
        validate_nm_uuid("550e8400-e29b-41d4-a716-446655440000").unwrap(),
        "550e8400-e29b-41d4-a716-446655440000"
    );

    for bad_name in [
        "",
        "   ",
        "bad\0name",
        "line\nbreak",
        "bidi\u{202E}name",
        "iso\u{2066}name",
        "zwsp\u{200B}name",
        "bom\u{FEFF}name",
    ] {
        assert!(
            validate_nm_connection_name_dbus(bad_name).is_err(),
            "name={bad_name:?}"
        );
    }
    let long_name = "w".repeat(257);
    assert!(validate_nm_connection_name_dbus(&long_name).is_err());
    assert_eq!(
        validate_nm_connection_name_dbus("Wired connection 1").unwrap(),
        "Wired connection 1"
    );
}

#[test]
fn ipv6_only_dns_sets_ignore_auto_and_active_delete_guard_matches_case_insensitively() {
    let mut map = NmSettingsMap::new();
    apply_dns_to_settings_map(
        &mut map,
        Vec::new(),
        encode_ipv6_dns_bytes(&["2606:4700:4700::1111"]),
    );
    assert!(bool::try_from(map["ipv4"]["ignore-auto-dns"].clone()).unwrap());
    assert!(bool::try_from(map["ipv6"]["ignore-auto-dns"].clone()).unwrap());

    apply_dns_to_settings_map(&mut map, Vec::new(), Vec::new());
    assert!(!bool::try_from(map["ipv4"]["ignore-auto-dns"].clone()).unwrap());
    assert!(!bool::try_from(map["ipv6"]["ignore-auto-dns"].clone()).unwrap());

    let p1 = OwnedObjectPath::try_from("/org/freedesktop/NetworkManager/Settings/1").unwrap();
    let p2 = OwnedObjectPath::try_from("/org/freedesktop/NetworkManager/Settings/2").unwrap();
    let active = vec![("550E8400-E29B-41D4-A716-446655440000".to_string(), p1.clone())];
    assert!(is_uuid_or_path_active(
        &active,
        "550e8400-e29b-41d4-a716-446655440000",
        &p2
    ));
    assert!(is_uuid_or_path_active(&active, "other-uuid", &p1));
    assert!(!is_uuid_or_path_active(&active, "other-uuid", &p2));
}

#[test]
fn nm_extractors_sanitize_bidi_and_bound_entry_counts() {
    let addrs = (0..(MAX_NM_ADDR_ENTRIES + 10))
        .map(|i| {
            let mut m = HashMap::new();
            m.insert(
                "address".to_string(),
                Variant::from(format!("10.0.0.{}\u{202E}\x07", i % 250))
                    .try_to_owned()
                    .unwrap(),
            );
            m.insert("prefix".to_string(), Variant::from(24_u32).try_to_owned().unwrap());
            m
        })
        .collect();
    let parsed_addrs = extract_address_data(addrs);
    assert_eq!(parsed_addrs.len(), MAX_NM_ADDR_ENTRIES);
    assert!(parsed_addrs[0].ends_with("/24"));
    assert!(!parsed_addrs[0].contains('\u{202E}'));

    let ns = (0..(MAX_NM_DNS_SERVERS + 10))
        .map(|i| {
            let mut m = HashMap::new();
            m.insert(
                "address".to_string(),
                Variant::from(format!("1.1.1.{}\u{2066}\n", i % 250))
                    .try_to_owned()
                    .unwrap(),
            );
            m
        })
        .collect();
    let parsed_ns = extract_nameserver_data(ns);
    assert_eq!(parsed_ns.len(), MAX_NM_DNS_SERVERS);
    assert!(!parsed_ns[0].contains('\u{2066}'));
}
