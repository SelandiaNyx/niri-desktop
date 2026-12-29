//! Synthetic efivarfs payloads. No EFI variables, boot partition, process
//! command line or device on the development machine is inspected.

use super::*;
use std::collections::BTreeMap;

fn encoded(s: &str) -> Vec<u8> {
    s.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}
fn boot_option() -> Vec<u8> {
    let mut drive = vec![4, 1, 42, 0];
    drive.extend_from_slice(&1u32.to_le_bytes());
    drive.extend_from_slice(&2048u64.to_le_bytes());
    drive.extend_from_slice(&8192u64.to_le_bytes());
    drive.extend(0u8..16);
    drive.extend_from_slice(&[2, 2]);
    let path = encoded("\\EFI\\systemd\\systemd-bootx64.efi");
    drive.extend_from_slice(&[4, 4]);
    drive.extend_from_slice(&((path.len() + 4) as u16).to_le_bytes());
    drive.extend_from_slice(&path);
    drive.extend_from_slice(&[0x7f, 0xff, 4, 0]);
    let mut option = 1u32.to_le_bytes().to_vec();
    option.extend_from_slice(&(drive.len() as u16).to_le_bytes());
    option.extend_from_slice(&encoded("Linux Boot Manager"));
    option.extend_from_slice(&drive);
    option
}
const UUID: &str = "03020100-0504-0706-0809-0a0b0c0d0e0f";
struct Store(BTreeMap<&'static str, Vec<u8>>);
impl Store {
    fn set(&mut self, key: &'static str, flags: u32, value: Vec<u8>) {
        let mut data = flags.to_le_bytes().to_vec();
        data.extend(value);
        self.0.insert(key, data);
    }
    fn new() -> Self {
        let mut store = Self(BTreeMap::new());
        for (name, value) in [
            ("LoaderInfo", "systemd-boot 258.2-1-arch"),
            ("LoaderDevicePartUUID", UUID),
            ("LoaderImageIdentifier", r"\EFI\SYSTEMD\SYSTEMD-BOOTX64.EFI"),
            ("LoaderEntrySelected", "arch.conf"),
            ("LoaderEntries", "arch.conf\0lts.conf\0auto-windows"),
        ] {
            store.set(name, 6, encoded(value));
        }
        store.set("LoaderFeatures", 6, 4u64.to_le_bytes().to_vec());
        store.set("BootCurrent", 6, 10u16.to_le_bytes().to_vec());
        store.set("BootOrder", 7, vec![10, 0, 5, 0]);
        store.set("Boot000A", 7, boot_option());
        store
    }
}
impl Variables for Store {
    fn read(&mut self, name: &str, guid: &str) -> Checked<Option<Variable>> {
        assert_eq!(
            guid,
            if name.starts_with("Boot") {
                GLOBAL
            } else {
                LOADER
            }
        );
        Ok(self.0.get(name).map(|bytes| Variable {
            bytes: bytes.clone(),
            stamp: "test".into(),
        }))
    }
}

#[test]
fn only_the_matching_systemd_gpt_loader_is_eligible() {
    let mut store = Store::new();
    let result = read(&mut store).unwrap();
    assert_eq!(result.uuid, UUID);
    assert_eq!(result.names, ["arch.conf", "lts.conf", "auto-windows"]);
    assert_eq!(result.selected, "arch.conf");
    assert_eq!(result.saved, None);
    store.set("LoaderEntryDefault", 7, encoded("lts.conf"));
    assert_eq!(read(&mut store).unwrap().saved.as_deref(), Some("lts.conf"));
    for key in store
        .0
        .keys()
        .copied()
        .filter(|s| *s != "LoaderEntryDefault")
    {
        let mut missing = Store::new();
        missing.0.remove(key);
        assert!(read(&mut missing).is_err(), "{key}");
    }
}

#[test]
fn damaged_or_competing_selections_and_untrusted_ids_remain_read_only() {
    for (key, flags, data) in [
        ("BootNext", 7, vec![10, 0]),
        (
            "LoaderImageIdentifier",
            6,
            encoded(r"\EFI\BOOT\BOOTX64.EFI"),
        ),
        (
            "LoaderImageIdentifier",
            6,
            encoded(r"\EFI\SYSTEMD\..\SYSTEMD\SYSTEMD-BOOTX64.EFI"),
        ),
        (
            "LoaderDeviceURL",
            6,
            encoded("https://example.invalid/boot.efi"),
        ),
        ("BootOrder", 7, vec![5, 0, 10, 0]),
        ("BootOrder", 7, vec![10, 0, 5]),
        ("LoaderEntryPreferred", 7, encoded("arch.conf")),
        ("LoaderEntryOneShot", 7, encoded("arch.conf")),
        ("LoaderEntrySysFail", 7, encoded("lts.conf")),
        ("LoaderEntryDefault", 6, encoded("arch.conf")),
        ("LoaderEntryDefault", 7, encoded("@saved")),
        ("LoaderEntryDefault", 7, encoded("*.conf")),
        ("LoaderEntryDefault", 7, encoded("ghost.conf")),
        ("LoaderEntryDefault", 7, encoded("")),
        ("LoaderEntries", 6, encoded("arch.conf\0arch.conf")),
        ("LoaderEntries", 6, encoded("arch.conf\0arch+2-1.conf")),
        ("LoaderEntries", 6, encoded("arch.conf\0bad\u{202e}.conf")),
        ("LoaderEntrySelected", 6, encoded("auto-windows")),
        ("LoaderEntrySelected", 6, encoded("lts.conf\0arch.conf")),
        ("LoaderEntrySelected", 6, vec![0xd0, 0x00, 0]),
        ("LoaderFeatures", 6, 8u64.to_le_bytes().to_vec()),
        ("LoaderFeatures", 6, vec![4]),
        ("LoaderInfo", 6, encoded("other systemd-boot 257")),
        ("LoaderInfo", 6, encoded("systemd-boot 257\n")),
        (
            "LoaderDevicePartUUID",
            6,
            encoded("03020100-0504-0706-0809-0a0b0c0d0efe"),
        ),
    ] {
        let mut store = Store::new();
        store.set(key, flags, data);
        assert!(read(&mut store).is_err(), "{key}");
    }
}

#[test]
fn truncated_or_retargeted_boot_option_never_resolves_to_the_known_loader() {
    let original = boot_option();
    assert!(direct_loader(&original, UUID).is_ok());
    for length in 0..original.len() {
        assert!(direct_loader(&original[..length], UUID).is_err());
    }
    let mut edited = original.clone();
    edited[0] = 0;
    assert!(direct_loader(&edited, UUID).is_err());
    let mut edited = original.clone();
    let n = edited.len();
    edited[n - 8] = b'x';
    assert!(direct_loader(&edited, UUID).is_err());
    let mut edited = original;
    edited.push(0);
    assert!(direct_loader(&edited, UUID).is_err());
}

#[test]
fn firmware_read_errors_cannot_turn_into_a_default_absence() {
    struct Deny(Store);
    impl Variables for Deny {
        fn read(&mut self, name: &str, guid: &str) -> Checked<Option<Variable>> {
            if name == "LoaderEntryDefault" {
                return Err(Bad);
            }
            self.0.read(name, guid)
        }
    }
    assert!(matches!(read(&mut Deny(Store::new())), Err(Bad)));
}
