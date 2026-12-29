//! Synthetic USB class links, metadata and policy nodes only. The same
//! descriptor checks are used on an entirely private directory. The
//! production kernel entry points cannot select an alternate mount.

use super::*;
use crate::usb::Value;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    path::PathBuf,
};

struct Test {
    root: PathBuf,
}

impl Drop for Test {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Test {
    fn new() -> Self {
        let root = std::env::temp_dir().join(proof::new_nonce().unwrap());
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        fs::create_dir_all(root.join("bus/usb/devices")).unwrap();
        Self { root }
    }
    fn tree(&self) -> Tree {
        Tree::open(
            File::open(&self.root).unwrap(),
            niridesk_fs::effective_uid(),
            rustix::process::getegid().as_raw(),
            true,
        )
        .unwrap()
    }
    fn link(&self, id: &str) -> PathBuf {
        self.root.join("bus/usb/devices").join(id)
    }
    fn port(&self, ports: &str, number: u8) -> PathBuf {
        let mut target = PathBuf::from("devices/platform/usb3");
        let mut name = "3-".to_owned();
        for part in ports.split('.') {
            name.push_str(part);
            target.push(&name);
            name.push('.');
        }
        name.pop();
        let dev = self.root.join(&target);
        fs::create_dir_all(dev.join("power")).unwrap();
        for (file, value) in [
            ("idVendor", "abcd"),
            ("idProduct", "AB01"),
            ("devpath", ports),
            ("busnum", "3"),
            ("devnum", &number.to_string()),
            ("authorized", "1"),
            ("maxchild", "0"),
            ("bDeviceClass", "00"),
            ("product", "Mo\u{2060}use\u{202e}\u{206f}\tA\u{feff}"),
            ("manufacturer", "Vendor"),
            ("power/runtime_status", "active"),
            ("power/autosuspend_delay_ms", "2000"),
            ("power/control", "auto"),
            ("power/wakeup", "disabled"),
        ] {
            fs::write(dev.join(file), format!("{value}\n")).unwrap();
            fs::set_permissions(dev.join(file), fs::Permissions::from_mode(0o644)).unwrap();
        }
        symlink(Path::new("../../..").join(target), self.link(&name)).unwrap();
        dev
    }
}

#[test]
fn hubs_root_devices_interfaces_and_reused_links_are_not_authority() {
    let fx = Test::new();
    let first = fx.port("1", 2);
    let hub = fx.port("2", 3);
    fs::write(hub.join("maxchild"), "4\n").unwrap();
    let other = fx.port("2.3", 4);
    let hub2 = fx.port("4", 5);
    fs::write(hub2.join("bDeviceClass"), "09\n").unwrap();
    for invalid in ["usb3", "3-1:1.0", "usb-4", "3-0"] {
        fs::create_dir(fx.link(invalid)).unwrap();
    }
    let tree = fx.tree();
    let list = tree.inventory(Field::Control).unwrap();
    assert!(!list.partial);
    let [a, b] = list.devices.as_slice() else {
        panic!()
    };
    assert_eq!(a.ids, b.ids);
    assert_eq!(a.product, "Mouse A");
    assert_eq!(a.key.id(), "3-1");
    let current = a.action.as_ref().unwrap();
    assert_ne!(current.version(), b.action.as_ref().unwrap().version());
    let writer = tree.compare_writer(current).unwrap();
    assert_eq!(
        writer.metadata().unwrap().ino(),
        fs::metadata(first.join("power/control")).unwrap().ino()
    );
    assert_ne!(
        writer.metadata().unwrap().ino(),
        fs::metadata(other.join("power/control")).unwrap().ino()
    );
    // The selected path must not resolve through an equivalent model or
    // a replaced inode, even if a user-facing label would look identical.
    fs::remove_file(fx.link("3-1")).unwrap();
    symlink("../../../devices/platform/usb3/3-2/3-2.3", fx.link("3-1")).unwrap();
    assert!(tree.compare_writer(current).is_err());
    assert!(tree.inventory(Field::Wakeup).unwrap().partial);
}

#[test]
fn missing_unsupported_read_only_and_negative_delay_remain_distinct() {
    let fx = Test::new();
    let dir = fx.port("3", 7);
    let tree = fx.tree();
    let one = |field| tree.inventory(field).unwrap().devices.remove(0);
    fs::write(dir.join("power/autosuspend_delay_ms"), "-1000\n").unwrap();
    let a = one(Field::Control);
    assert_eq!(a.value, Some(Value::Auto));
    assert_eq!(a.delay_ms, Some(-1000));
    let old = a.action.unwrap();
    fs::write(dir.join("power/runtime_status"), "suspended\n").unwrap();
    assert!(tree.compare_writer(&old).is_ok());
    fs::write(dir.join("power/autosuspend_delay_ms"), "0\n").unwrap();
    assert!(tree.compare_writer(&old).is_err());
    fs::write(dir.join("power/control"), "on\u{202e}\n").unwrap();
    let unreadable = one(Field::Control);
    assert!(unreadable.value.is_none() && unreadable.action.is_err());
    fs::write(dir.join("power/wakeup"), "\n").unwrap();
    assert_eq!(one(Field::Wakeup).action, Err(Block::Unsupported));
    fs::write(dir.join("power/wakeup"), "enabled\n").unwrap();
    fs::set_permissions(dir.join("power/wakeup"), fs::Permissions::from_mode(0o444)).unwrap();
    assert_eq!(one(Field::Wakeup).action, Err(Block::ReadOnly));
    fs::remove_file(dir.join("power/wakeup")).unwrap();
    assert_eq!(one(Field::Wakeup).action, Err(Block::Unsupported));
    symlink("../idVendor", dir.join("power/wakeup")).unwrap();
    assert_eq!(one(Field::Wakeup).action, Err(Block::Unverified));
}

#[test]
fn stale_or_incomplete_identity_refuses_writes() {
    let fx = Test::new();
    let dir = fx.port("2", 8);
    let tree = fx.tree();
    let fresh = || tree.inventory(Field::Control).unwrap().devices.remove(0);
    let identity = fresh().action.unwrap();
    for (name, new) in [
        ("busnum", "1"),
        ("devpath", "2.1"),
        ("devnum", "9"),
        ("authorized", "0"),
        ("idProduct", "abcd"),
        ("idVendor", "0110"),
        ("power/control", "on"),
        ("bDeviceClass", "09"),
        ("maxchild", "3"),
        ("power/runtime_status", "error"),
    ] {
        let path = dir.join(name);
        let old = fs::read(&path).unwrap();
        fs::write(&path, new).unwrap();
        assert!(tree.compare_writer(&identity).is_err(), "{name}");
        fs::write(path, old).unwrap();
    }
    fs::rename(dir.join("power/control"), dir.join("old")).unwrap();
    fs::copy(dir.join("old"), dir.join("power/control")).unwrap();
    assert!(tree.compare_writer(&identity).is_err());
    fs::remove_file(dir.join("authorized")).unwrap();
    assert_eq!(fresh().action, Err(Block::Unverified));
}

#[test]
fn exact_wire_value_writes_only_one_descriptor_and_never_follows_a_replacement() {
    for (field, selected, other, before, after) in [
        (
            Field::Control,
            "power/control",
            "power/wakeup",
            "on\n",
            "auto\n",
        ),
        (
            Field::Wakeup,
            "power/wakeup",
            "power/control",
            "enabled\n",
            "disabled\n",
        ),
    ] {
        let fx = Test::new();
        let a = fx.port("1", 2);
        let b = fx.port("2", 3);
        let tree = fx.tree();
        fs::write(a.join(selected), before).unwrap();
        fs::write(b.join(selected), before).unwrap();
        let sibling = fs::read(a.join(other)).unwrap();
        let snapshot = || {
            tree.inventory(field)
                .unwrap()
                .devices
                .remove(0)
                .action
                .unwrap()
        };
        let old = snapshot();
        assert!(tree.change(&old, &old).is_err());
        tree.change(&old, &old.opposite()).unwrap();
        assert_eq!(snapshot(), old.opposite());
        assert_eq!(fs::read_to_string(a.join(selected)).unwrap(), after);
        assert_eq!(fs::read(a.join(other)).unwrap(), sibling);
        assert_eq!(
            fs::read_to_string(a.join("power/autosuspend_delay_ms")).unwrap(),
            "2000\n"
        );
        assert_eq!(fs::read_to_string(b.join(selected)).unwrap(), before);
        assert!(tree.change(&old, &old.opposite()).is_err());
        let latest = snapshot();
        fs::rename(&a, fx.root.join("unplugged")).unwrap();
        fs::remove_file(fx.link("3-1")).unwrap();
        let new = fx.port("1", 2);
        fs::write(new.join(selected), after).unwrap();
        assert!(tree.change(&latest, &old).is_err());
        assert_eq!(fs::read_to_string(new.join(selected)).unwrap(), after);
    }
}

#[test]
fn observed_sleep_refuses_old_consent_even_if_the_kernel_keeps_the_instance() {
    let fx = Test::new();
    let dir = fx.port("1", 2);
    let tree = fx.tree();
    let fresh = || {
        tree.inventory(Field::Wakeup)
            .unwrap()
            .devices
            .remove(0)
            .action
            .unwrap()
    };
    let no_counters = fresh();
    let stats = fx.root.join("power/suspend_stats");
    fs::create_dir_all(&stats).unwrap();
    let success = stats.join("success");
    let fail = stats.join("fail");
    for path in [&success, &fail] {
        fs::write(path, "0\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o444)).unwrap();
    }
    assert_eq!(tree.kernel.sleep_counters(), [Some(0), Some(0)]);
    assert!(tree.compare_writer(&no_counters).is_err());
    let replace_count = |path: &Path, text: &str| {
        fs::remove_file(path).unwrap();
        fs::write(path, text).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o444)).unwrap();
    };
    for (path, next) in [(&success, "1\n"), (&fail, "1\n"), (&success, "?\n")] {
        let old = fresh();
        assert!(tree.compare_writer(&old).is_ok());
        replace_count(path, next);
        assert!(tree.change(&old, &old.opposite()).is_err());
        assert_eq!(
            fs::read_to_string(dir.join("power/wakeup")).unwrap(),
            "disabled\n"
        );
    }
    assert_eq!(tree.kernel.sleep_counters(), [None, Some(1)]);
}
