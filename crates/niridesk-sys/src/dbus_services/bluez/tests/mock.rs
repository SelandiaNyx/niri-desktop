//! Synthetic ObjectManager data shared by parser and wire tests. Two
//! different radios may both expose the same unnamed peer. Never obtain
//! a bus, interface, address or seat from the machine under test.

use super::super::graph::{ADAPTER, DEVICE, Objects};
use std::collections::HashMap;
use zbus::{ObjectPath, OwnedObjectPath, OwnedVariant, Variant};

pub(in super::super) const A: &str = "/org/bluez/hci6";
pub(in super::super) const B: &str = "/org/bluez/hci14";
pub(in super::super) const PEER: &str = "/org/bluez/hci6/dev_02_11_22_33_44_55";
pub(in super::super) const OTHER: &str = "/org/bluez/hci14/dev_02_11_22_33_44_55";
pub(in super::super) const SECOND: &str = "/org/bluez/hci6/dev_02_13_24_35_46_57";

pub(in super::super) fn path(raw: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(raw).unwrap()
}

pub(in super::super) fn object(raw: &str) -> OwnedVariant {
    Variant::from(ObjectPath::try_from(raw).unwrap())
        .try_to_owned()
        .unwrap()
}

pub(in super::super) fn string(raw: &str) -> OwnedVariant {
    Variant::from(raw).try_to_owned().unwrap()
}

pub(in super::super) fn uuids(raw: &[&str]) -> OwnedVariant {
    Variant::from(
        raw.iter()
            .map(|short| format!("0000{short}-0000-1000-8000-00805f9b34fb"))
            .collect::<Vec<_>>(),
    )
    .try_to_owned()
    .unwrap()
}

pub(in super::super) fn radio(data: &mut Objects, base: &str, mac: &str) {
    let fields = HashMap::from([
        ("Address".to_owned(), string(mac)),
        ("AddressType".into(), string("public")),
        ("Powered".into(), true.into()),
        ("Discovering".into(), false.into()),
    ]);
    data.insert(path(base), HashMap::from([(ADAPTER.to_owned(), fields)]));
}

pub(in super::super) fn add(data: &mut Objects, base: &str, device: &str) {
    let fields = HashMap::from([
        ("Address".to_owned(), string("02:11:22:33:44:55")),
        ("AddressType".into(), string("random")),
        ("Adapter".into(), object(base)),
        ("Paired".into(), true.into()),
        ("Bonded".into(), true.into()),
        ("Trusted".into(), false.into()),
        ("Blocked".into(), false.into()),
        ("Connected".into(), false.into()),
        ("ServicesResolved".into(), true.into()),
        ("UUIDs".into(), uuids(&["110b"])),
    ]);
    data.insert(path(device), HashMap::from([(DEVICE.to_owned(), fields)]));
}

pub(in super::super) fn change(data: &mut Objects, target: &str, key: &str, value: OwnedVariant) {
    let fields = data.get_mut(&path(target)).unwrap();
    let kind = if fields.contains_key(DEVICE) {
        DEVICE
    } else {
        ADAPTER
    };
    fields.get_mut(kind).unwrap().insert(key.into(), value);
}

pub(in super::super) fn objects() -> Objects {
    let mut data = Objects::new();
    radio(&mut data, A, "02:AB:CD:01:02:03");
    radio(&mut data, B, "02:AB:CD:01:02:04");
    add(&mut data, A, PEER);
    add(&mut data, B, OTHER);
    data
}
