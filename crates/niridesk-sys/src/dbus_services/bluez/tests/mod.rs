//! Verify the pure graph, request restrictions and identity checks with
//! synthetic ObjectManager data. No environment or system bus is needed.

pub(super) mod mock;

use super::{
    graph::{ADAPTER, DEVICE, Objects, parse},
    *,
};
use mock::*;
use std::collections::HashMap;
use zbus::Variant;

pub(super) fn selected(catalog: &Catalog) -> &Adapter {
    catalog
        .adapters()
        .iter()
        .find(|g| g.info().object_path == A)
        .unwrap()
}

fn catalog_of(data: Objects) -> Catalog {
    parse(
        data,
        Authority {
            bus: "synthetic".into(),
            owner: ":1.15".into(),
        },
    )
    .unwrap()
}

#[test]
fn a_peer_on_two_controllers_is_never_selected_by_address_or_position() {
    let mut data = objects();
    change(&mut data, B, "Powered", false.into());
    let c = catalog_of(data);
    assert_eq!(c.adapters().len(), 2);
    assert!(!c.incomplete());
    let radio = selected(&c);
    assert_eq!(radio.info().alias, radio.info().address);
    let own = &radio.devices()[0];
    let other = c
        .adapters()
        .iter()
        .find(|g| g.info().object_path == B)
        .unwrap();
    assert_eq!(own.info().name, own.info().address);
    assert_eq!(own.info().address, other.devices()[0].info().address);
    assert!(matches!(
        radio.request(Some(&other.devices()[0]), Action::Connect),
        Err(Issue::Changed)
    ));
    let request = radio.request(Some(own), Action::Connect).unwrap();
    assert_eq!(request.device().unwrap().info().object_path, PEER);
    assert!(matches!(
        other.request(None, Action::Scan),
        Err(Issue::PowerOff)
    ));
    assert!(matches!(
        other.request(Some(&other.devices()[0]), Action::Connect),
        Err(Issue::PowerOff)
    ));
    assert_eq!(c.snapshot().powered(), Some(true));
    assert_eq!(c.snapshot().devices.len(), 2);
    let empty = catalog_of(Objects::new()).snapshot();
    assert!(empty.powered().is_none());
}

#[test]
fn names_and_batteries_are_sanitized_and_only_status_is_public() {
    let mut data = objects();
    change(&mut data, PEER, "Alias", string("\u{202e}\n"));
    change(&mut data, PEER, "Name", string("<Hi>\r\n\u{202d}A"));
    change(&mut data, PEER, "Icon", string("../remote.svg"));
    change(&mut data, OTHER, "Paired", false.into());
    change(&mut data, OTHER, "Bonded", false.into());
    for percent in [101_u8, 99] {
        data.get_mut(&path(PEER)).unwrap().insert(
            "org.bluez.Battery1".into(),
            HashMap::from([("Percentage".into(), percent.into())]),
        );
        let c = catalog_of(data.clone());
        let s = c.snapshot();
        assert_eq!(s.devices.len(), 1);
        let info = &s.devices[0];
        assert_eq!(info.battery_percent, (percent <= 100).then_some(percent));
        assert_eq!(info.icon, "network-bluetooth-symbolic");
        assert_eq!(info.name, "<Hi> A");
        let nearby = c
            .adapters()
            .iter()
            .find(|g| g.info().object_path == B)
            .unwrap();
        assert!(matches!(
            nearby.request(Some(&nearby.devices()[0]), Action::Pair),
            Err(Issue::ScanFirst)
        ));
    }
}

#[test]
fn malformed_claims_and_uncertain_attachments_never_enable_a_power_cut() {
    for (key, value) in [
        ("Blocked", string("false")),
        ("Paired", 42_u32.into()),
        ("Address", string("FF:ff:FF:ff:FF:ff")),
        ("AddressType", string("other")),
        ("Adapter", string(A)),
        ("Connected", 0_u8.into()),
    ] {
        let mut data = objects();
        change(&mut data, PEER, key, value);
        let c = catalog_of(data);
        assert!(c.incomplete() && c.snapshot().powered().is_none());
        assert!(matches!(
            selected(&c).request(None, Action::Power(false)),
            Err(Issue::Incomplete)
        ));
        assert!(
            c.adapters()
                .iter()
                .find(|a| a.info().object_path == B)
                .unwrap()
                .can_scan()
                .is_ok()
        );
    }
    let mut data = objects();
    change(&mut data, PEER, "Adapter", object(B));
    assert!(catalog_of(data).adapters().iter().all(Adapter::incomplete));
    let mut data = objects();
    add(&mut data, A, SECOND);
    assert!(selected(&catalog_of(data)).incomplete());
    let mut data = objects();
    data.get_mut(&path(A))
        .unwrap()
        .get_mut(ADAPTER)
        .unwrap()
        .remove("Powered");
    assert!(catalog_of(data).incomplete());
}

#[test]
fn any_hid_evidence_or_unresolved_type_protects_a_live_connection() {
    for (key, value) in [
        ("Class", 0x0540_u32.into()),
        ("Appearance", 0x03c2_u16.into()),
        ("Icon", string("input-keyboard")),
        ("UUIDs", uuids(&["110b", "1124"])),
        ("UUIDs", uuids(&["110b", "1812"])),
        ("Input1", true.into()),
        ("ServicesResolved", false.into()),
        ("Class", string("unknown")),
        ("UUIDs", uuids(&["1222"])),
        (
            "UUIDs",
            Variant::from(vec!["?".repeat(36)]).try_to_owned().unwrap(),
        ),
        ("UUIDs", uuids(&[])),
    ] {
        let mut data = objects();
        change(&mut data, PEER, "Connected", true.into());
        if key == "Input1" {
            data.get_mut(&path(PEER))
                .unwrap()
                .insert("org.bluez.Input1".into(), HashMap::new());
        } else {
            change(&mut data, PEER, key, value);
        }
        let c = catalog_of(data);
        let a = selected(&c);
        let peer = Some(&a.devices()[0]);
        assert!(matches!(
            a.request(peer, Action::Disconnect),
            Err(Issue::ProtectedInput | Issue::UnknownInput)
        ));
        assert!(matches!(
            a.request(None, Action::Power(false)),
            Err(Issue::Occupied)
        ));
        for op in [Action::Trust(true), Action::Forget] {
            assert!(matches!(a.request(peer, op), Err(Issue::Occupied)));
        }
    }
}

#[test]
fn a_review_binds_the_session_radio_object_and_outside_connections() {
    let c = catalog_of(objects());
    let a = selected(&c);
    let request = a.request(Some(&a.devices()[0]), Action::Connect).unwrap();
    for (target, key, value) in [
        (A, "Alias", string("swapped")),
        (A, "Address", string("02:01:02:03:04:05")),
        (A, "AddressType", string("random")),
        (A, "Discovering", true.into()),
        (PEER, "AddressType", string("public")),
        (PEER, "Alias", string("new peer")),
        (PEER, "Trusted", true.into()),
        (PEER, "Bonded", false.into()),
        (PEER, "Blocked", true.into()),
    ] {
        let mut data = objects();
        change(&mut data, target, key, value);
        assert!(request.validate(&catalog_of(data)).is_err());
    }
    let mut data = objects();
    let entry = data.remove(&path(PEER)).unwrap();
    data.insert(path(SECOND), entry);
    assert_eq!(request.validate(&catalog_of(data)), Err(Issue::Changed));
    let mut data = objects();
    add(&mut data, A, SECOND);
    change(&mut data, SECOND, "Address", string("02:13:24:35:46:57"));
    change(&mut data, SECOND, "Connected", true.into());
    assert_eq!(request.validate(&catalog_of(data)), Err(Issue::Changed));
    for (bus, owner) in [("another", ":1.15"), ("synthetic", ":1.16")] {
        let c = parse(
            objects(),
            Authority {
                bus: bus.into(),
                owner: owner.into(),
            },
        )
        .unwrap();
        assert_eq!(request.validate(&c), Err(Issue::Changed));
    }
    // Volatile battery or signal data may change without retargeting.
    let mut data = objects();
    change(&mut data, PEER, "RSSI", (-51_i16).into());
    change(&mut data, OTHER, "Connected", true.into());
    assert!(request.validate(&catalog_of(data)).is_ok());
}

#[test]
fn discovery_is_exclusive_and_pairing_requires_recent_evidence() {
    let mut data = objects();
    change(&mut data, A, "Discovering", true.into());
    let c = catalog_of(data.clone());
    let a = selected(&c);
    assert_eq!(a.can_scan(), Err(Issue::Discovering));
    assert!(matches!(
        a.request(None, Action::Power(false)),
        Err(Issue::Discovering)
    ));
    change(&mut data, A, "Discovering", false.into());
    for key in ["Paired", "Bonded"] {
        change(&mut data, PEER, key, false.into());
    }
    let c = catalog_of(data);
    let mut a = selected(&c).clone();
    for (seen, allowed) in [
        (None, false),
        (Some(Instant::now() - FRESH), false),
        (Some(Instant::now()), true),
    ] {
        Arc::make_mut(&mut a.0).devices[0].observed = seen;
        assert_eq!(
            a.request(Some(&a.devices()[0]), Action::Pair).is_ok(),
            allowed
        );
    }
    Arc::make_mut(&mut a.0).devices[0].blocked = true;
    assert!(matches!(
        a.request(Some(&a.devices()[0]), Action::Pair),
        Err(Issue::Blocked)
    ));
}

#[test]
fn invalid_objects_and_oversized_graphs_fail_closed() {
    let mut data = objects();
    let missing = data.remove(&path(PEER)).unwrap();
    data.insert(path("/org/bluez/hci6/dev_10_20"), missing);
    assert!(selected(&catalog_of(data)).incomplete());
    let mut data = objects();
    let mut invalid = data.remove(&path(PEER)).unwrap();
    invalid.get_mut(DEVICE).unwrap().remove("Adapter");
    data.insert(path("/org/bluez/hci6/bad/dev_02_11_22_33_44_55"), invalid);
    assert!(selected(&catalog_of(data)).incomplete());
    let mut data = objects();
    data.get_mut(&path(PEER))
        .unwrap()
        .get_mut(DEVICE)
        .unwrap()
        .remove("Trusted");
    assert!(selected(&catalog_of(data)).incomplete());
    let mut data = Objects::new();
    for index in 1..=65 {
        radio(
            &mut data,
            &format!("/org/bluez/hci{index}"),
            "02:01:02:03:04:05",
        );
    }
    assert!(matches!(
        parse(
            data,
            Authority {
                bus: String::new(),
                owner: String::new()
            }
        ),
        Err(Issue::Incomplete)
    ));
}
