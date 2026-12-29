//! Strictly private fake class links and attributes. No host power devices,
//! privileged commands, service activation, or real firmware access.

use super::*;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
};

struct Rig(PathBuf);
impl Drop for Rig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn attr(dir: &Path, name: &str, value: &str) {
    let path = dir.join(name);
    fs::write(&path, format!("{value}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
}

impl Rig {
    fn new() -> Self {
        let root = std::env::temp_dir().join(proof::new_nonce().unwrap());
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        fs::create_dir_all(root.join("class/power_supply")).unwrap();
        Self(root)
    }
    fn class(&self) -> Class {
        Class::open(Sysfs {
            sys: File::open(&self.0).unwrap(),
            uid: niridesk_fs::effective_uid(),
            gid: rustix::process::getegid().as_raw(),
            writable: true,
        })
        .unwrap()
    }
    fn link(&self, name: &str) -> PathBuf {
        self.0.join("class/power_supply").join(name)
    }
    fn battery(&self, name: &str, bus: &str) -> PathBuf {
        let parent = Path::new("devices/platform").join(format!("slot-{name}"));
        let relative = parent.join("power_supply").join(name);
        let path = self.0.join(&relative);
        fs::create_dir_all(&path).unwrap();
        symlink(
            format!("../../../bus/{bus}"),
            self.0.join(&parent).join("subsystem"),
        )
        .unwrap();
        symlink(Path::new("../..").join(relative), self.link(name)).unwrap();
        for (field, value) in [
            ("type", "Battery"),
            ("capacity", "0"),
            ("present", "1"),
            (START, "45"),
            (END, "73"),
        ] {
            attr(&path, field, value);
        }
        path
    }
}

fn one(tree: &Class) -> Battery {
    let (mut list, _) = tree.inventory(true).unwrap();
    assert_eq!(list.devices.len(), 1);
    list.devices.remove(0)
}

#[test]
fn device_scoped_and_external_inputs_are_excluded_before_any_telemetry() {
    let rig = Rig::new();
    let tree = rig.class();
    let (list, _) = tree.inventory(true).unwrap();
    assert!(list.devices.is_empty() && !list.partial);
    for bus in ["usb", "hid", "input", "bluetooth"] {
        let dir = rig.battery(&format!("{bus}:1"), bus);
        // If we even attempt to read the wireless type, the scan will be
        // marked incomplete and the real battery below won't be editable.
        fs::remove_file(dir.join("type")).unwrap();
    }
    let slot = rig.battery("Accessory", "other");
    attr(&slot, "scope", "Device");
    let dir = rig.battery("CMB0", "acpi");
    let record = one(&tree);
    assert_eq!(record.key.name(), "CMB0");
    assert_eq!(record.capacity, Some(0));
    assert!(record.action.is_ok());
    for bad in ["-1", "101", "9%", ""] {
        attr(&dir, "capacity", bad);
        assert_eq!(one(&tree).capacity, None);
    }
    fs::remove_file(dir.join("capacity")).unwrap();
    assert_eq!(one(&tree).capacity, None);
    attr(&slot, "scope", "Unknown");
    assert!(tree.inventory(true).unwrap().0.partial);
    assert_eq!(one(&tree).action, Err(Block::Unverified));
}

#[test]
fn real_limits_and_aliases_require_consistency_and_a_verified_mode() {
    let rig = Rig::new();
    let dir = rig.battery("sbs-0", "i2c");
    let tree = rig.class();
    for bad in ["0", "101", "-1", "73\t", "80%", "45", ""] {
        attr(&dir, END, bad);
        assert!(one(&tree).action.is_err(), "{bad}");
    }
    attr(&dir, END, "73");
    attr(&dir, OLD_END, "80");
    assert_eq!(one(&tree).action, Err(Block::Inconsistent));
    attr(&dir, OLD_END, "73");
    attr(&dir, OLD_START, "46");
    assert_eq!(one(&tree).action, Err(Block::Inconsistent));
    attr(&dir, OLD_START, "45");
    attr(&dir, "charge_type", "Standard");
    assert_eq!(one(&tree).action, Err(Block::OtherMode));
    attr(&dir, "charge_types", "Standard [Custom]");
    assert_eq!(one(&tree).action, Err(Block::Unverified));
    attr(&dir, "charge_type", "Custom");
    assert!(one(&tree).action.is_ok());
    fs::remove_file(dir.join(END)).unwrap();
    assert_eq!(one(&tree).action, Err(Block::LegacyOnly));
    fs::remove_file(dir.join(OLD_END)).unwrap();
    assert_eq!(one(&tree).action, Err(Block::Unsupported));
    symlink("capacity", dir.join(END)).unwrap();
    assert_eq!(one(&tree).action, Err(Block::Unverified));
}

#[test]
fn hotplug_two_controllers_and_concurrent_changes_invalidate_authority() {
    let rig = Rig::new();
    let dir = rig.battery("BAT0", "platform");
    let tree = rig.class();
    let before = one(&tree).action.unwrap();
    let next = before.change(100, Operation::Save).unwrap();
    let extra = rig.battery("BAT1", "acpi");
    let (list, _) = tree.inventory(true).unwrap();
    assert_eq!(list.devices.len(), 2);
    assert!(
        list.devices
            .iter()
            .all(|b| b.action == Err(Block::Multiple))
    );
    assert!(tree.change(&before, &next).is_err());
    attr(&extra, "present", "0");
    attr(&dir, START, "75");
    assert!(tree.change(&before, &next).is_err());
    attr(&dir, START, "45");
    attr(&dir, "charge_behaviour", "auto [inhibit-charge]");
    assert!(tree.change(&before, &next).is_err());
    fs::remove_file(dir.join("charge_behaviour")).unwrap();
    attr(&dir, "capacity", "87");
    tree.change(&before, &next).unwrap();
    assert_eq!(one(&tree).action.unwrap(), next);
    assert_eq!(fs::read_to_string(dir.join(START)).unwrap(), "45\n");
    assert_eq!(fs::read_to_string(extra.join(END)).unwrap(), "73\n");
    fs::rename(
        dir.parent().unwrap().parent().unwrap(),
        rig.0.join("removed"),
    )
    .unwrap();
    fs::remove_file(rig.link("BAT0")).unwrap();
    let replacement = rig.battery("BAT0", "platform");
    attr(&replacement, END, "100");
    assert!(tree.change(&next, &before).is_err());
    assert_eq!(fs::read_to_string(replacement.join(END)).unwrap(), "100\n");
}

#[test]
fn class_escape_untrusted_owners_and_missing_evidence_cannot_grant_writes() {
    let rig = Rig::new();
    let tree = rig.class();
    let dir = rig.battery("BAT0", "other");
    assert!(tree.inventory(true).unwrap().0.partial);
    attr(&dir, "scope", "System");
    let old = one(&tree).action.unwrap();
    fs::set_permissions(dir.join(END), fs::Permissions::from_mode(0o444)).unwrap();
    assert_eq!(one(&tree).action, Err(Block::ReadOnly));
    fs::set_permissions(dir.join(END), fs::Permissions::from_mode(0o644)).unwrap();
    let mut foreign = rig.class();
    foreign.kernel.uid = foreign.kernel.uid.wrapping_add(1);
    assert!(foreign.inventory(true).unwrap().0.partial);
    let link = rig.link("BAT0");
    fs::remove_file(&link).unwrap();
    symlink(&dir, &link).unwrap();
    assert!(tree.inventory(true).unwrap().0.partial);
    assert!(
        tree.change(&old, &old.change(80, Operation::Save).unwrap())
            .is_err()
    );
}
