//! In-memory NM profiles and observations only. No test connects to a
//! manager, invokes a secret agent, or touches a network interface.

mod transactions;

use super::super::types_and_encode::NmSettingsMap;
use super::*;
use bus::profile::{allowed, inspect_settings};
use std::collections::HashMap;
use zbus::{OwnedVariant, Variant};

fn device(id: u32) -> DnsDevice {
    DnsDevice {
        bus: "session".into(),
        owner: ":1.2".into(),
        active: format!("/a/{id}"),
        profile: format!("/c/{id}"),
        device: format!("/d/{id}"),
        interface: format!("test{id}"),
        kind: "802-3-ethernet".into(),
        uuid: format!("9ed9c604-af67-41ab-8f38-{id:012}"),
        name: "Shared name".into(),
    }
}

fn text(value: &str) -> OwnedVariant {
    Variant::from(value).try_to_owned().unwrap()
}

fn addresses(values: &[&str]) -> OwnedVariant {
    Variant::from(values.to_vec()).try_to_owned().unwrap()
}

pub(super) fn map() -> NmSettingsMap {
    let d = device(1);
    HashMap::from([
        (
            "connection".into(),
            HashMap::from([
                ("id".into(), text(&d.name)),
                ("uuid".into(), text(&d.uuid)),
                ("type".into(), text(&d.kind)),
                ("autoconnect".into(), OwnedVariant::from(false)),
            ]),
        ),
        (
            "ipv4".into(),
            HashMap::from([
                ("method".into(), text("auto")),
                ("dns-data".into(), addresses(&["192.0.2.3"])),
                ("ignore-auto-dns".into(), OwnedVariant::from(true)),
                ("route-metric".into(), OwnedVariant::from(46u32)),
            ]),
        ),
        (
            "ipv6".into(),
            HashMap::from([("method".into(), text("auto"))]),
        ),
        (
            "custom".into(),
            HashMap::from([("untouched".into(), text("preserve"))]),
        ),
    ])
}

#[test]
fn same_display_name_is_not_an_identity_or_permission() {
    let first = device(1);
    let second = device(2);
    assert_eq!(first.name, second.name);
    assert!(bus::unique(&[first.clone(), second.clone()]).is_ok());
    for n in 0..5 {
        let mut conflict = second.clone();
        match n {
            0 => conflict.uuid = first.uuid.clone(),
            1 => conflict.profile = first.profile.clone(),
            2 => conflict.device = first.device.clone(),
            3 => conflict.active = first.active.clone(),
            _ => conflict.interface = first.interface.clone(),
        }
        assert_eq!(
            bus::unique(&[first.clone(), conflict]),
            Err(DnsIssue::Ambiguous)
        );
    }
    assert!(inspect_settings(&first, &map()).is_ok());
    assert!(matches!(
        inspect_settings(&second, &map()),
        Err(DnsIssue::Changed)
    ));
    let mut rights = HashMap::from([(
        "org.freedesktop.NetworkManager.network-control".into(),
        "yes".into(),
    )]);
    let mut saved = map();
    assert!(allowed(&rights, None));
    assert!(!allowed(&rights, Some(&saved)));
    rights.insert(
        "org.freedesktop.NetworkManager.settings.modify.system".into(),
        "auth".into(),
    );
    assert!(allowed(&rights, Some(&saved)));
    saved
        .get_mut("connection")
        .unwrap()
        .insert("permissions".into(), addresses(&["user:one:"]));
    assert!(!allowed(&rights, Some(&saved)));
    rights = HashMap::from([(
        "org.freedesktop.NetworkManager.settings.modify.own".into(),
        "yes".into(),
    )]);
    assert!(allowed(&rights, Some(&saved)));
    for acl in [
        addresses(&[]),
        addresses(&["user:one:", "user:two:"]),
        addresses(&["user::"]),
        text("bad"),
    ] {
        saved
            .get_mut("connection")
            .unwrap()
            .insert("permissions".into(), acl);
        assert!(!allowed(&rights, Some(&saved)));
    }
}

#[test]
fn malformed_dns_and_sensitive_or_split_settings_cannot_be_silently_rewritten() {
    for i in 0..12 {
        let mut original = map();
        let section = original.get_mut("ipv4").unwrap();
        match i {
            0 => {
                section.insert("dns-data".into(), text("legacy"));
            }
            1 => {
                section.insert("dns-data".into(), addresses(&["192.0.2.4#resolver"]));
            }
            2 => {
                section.insert(
                    "dns".into(),
                    Variant::from(vec![332u32]).try_to_owned().unwrap(),
                );
            }
            3 => {
                section.insert("dns-priority".into(), OwnedVariant::from(-42i32));
            }
            4 => {
                section.insert("dns-search".into(), addresses(&["~company.invalid"]));
            }
            5 => {
                section.insert("method".into(), text("shared"));
            }
            6 => {
                section.insert("dns-data".into(), addresses(&["2001:db8::1"]));
            }
            7 => {
                original.insert("vpn".into(), HashMap::new());
            }
            8 => {
                original.insert("802-1x".into(), HashMap::new());
            }
            9 => {
                section.insert("psk".into(), text("must not round-trip"));
            }
            10 => {
                section.insert("dns-data".into(), addresses(&["192.0.2.3"; 20]));
            }
            _ => {
                section.insert("dns-options".into(), addresses(&["rotate"]));
            }
        }
        assert!(inspect_settings(&device(1), &original).is_err(), "case {i}");
    }
}

#[test]
fn every_preset_and_inverse_keep_other_fields_and_legacy_encodings() {
    for preset in DnsPreset::ALL {
        let mut configuration = map();
        let original = configuration.clone();
        let old = inspect_settings(&device(1), &original).unwrap();
        let new = old.preset(preset).unwrap();
        new.patch(&mut configuration).unwrap();
        assert!(super::policy::untouched(&original, &configuration));
        assert!(configuration["ipv4"].contains_key("dns-data"));
        assert!(!configuration["ipv4"].contains_key("dns"));
        assert_eq!(
            configuration["ipv4"]["route-metric"],
            original["ipv4"]["route-metric"]
        );
        for family in ["ipv4", "ipv6"] {
            if preset != DnsPreset::AutomaticDhcp {
                assert!(bool::try_from(&configuration[family]["ignore-auto-dns"]).unwrap());
            }
        }
        for (family, expected) in [
            (new.ipv4(), preset.ipv4_servers()),
            (new.ipv6(), preset.ipv6_servers()),
        ] {
            assert_eq!(
                family
                    .unwrap()
                    .servers()
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>(),
                expected
            );
        }
        old.patch(&mut configuration).unwrap();
        assert!(super::policy::untouched(&original, &configuration));
        assert!(inspect_settings(&device(1), &configuration).unwrap() == old);
    }
}

#[test]
fn absent_or_disabled_families_are_never_created_and_manual_addressing_is_not_dhcp() {
    for missing in ["ipv4", "ipv6"] {
        for disabled in [false, true] {
            let mut profile = map();
            if disabled {
                profile
                    .get_mut(missing)
                    .unwrap()
                    .insert("method".into(), text("disabled"));
            } else {
                profile.remove(missing);
            }
            let original = profile.clone();
            let policy = DnsPolicy::read(&profile).unwrap();
            policy
                .preset(DnsPreset::Cloudflare)
                .unwrap()
                .patch(&mut profile)
                .unwrap();
            assert_eq!(profile.get(missing), original.get(missing));
        }
    }
    let mut profile = map();
    profile
        .get_mut("ipv4")
        .unwrap()
        .insert("method".into(), text("manual"));
    let policy = DnsPolicy::read(&profile).unwrap();
    assert!(matches!(
        policy.preset(DnsPreset::AutomaticDhcp),
        Err(DnsIssue::Manual)
    ));
    assert!(policy.preset(DnsPreset::Quad9).is_ok());
}

#[test]
fn ipv6_nameservers_keep_octet_order_and_reject_partial_evidence() {
    use super::super::types_and_encode::{MAX_NM_DNS_SERVERS, decode_ipv6_nameservers};
    use std::net::Ipv6Addr;
    let ip: Ipv6Addr = "2001:db8::100".parse().unwrap();
    let raw = ip.octets().to_vec();
    assert_eq!(decode_ipv6_nameservers(Vec::new()), Some(Vec::new()));
    assert_eq!(decode_ipv6_nameservers(vec![raw.clone()]), Some(vec![ip]));
    for bytes in [0, 4, 15, 17] {
        assert_eq!(
            decode_ipv6_nameservers(vec![raw.clone(), vec![1; bytes]]),
            None
        );
    }
    assert_eq!(
        decode_ipv6_nameservers(vec![raw; MAX_NM_DNS_SERVERS + 1]),
        None
    );
}
