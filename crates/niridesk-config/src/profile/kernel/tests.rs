//! Pinned synthetic class tree, typed request and manager fixtures only.
//! Never touch real ACPI, udev, D-Bus, tmpfiles or authorization.

use super::*;
use crate::{profile::Request, proof::Operation};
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
fn dir(path: &Path) {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .unwrap();
}
fn attr(path: &Path, name: &str, value: &str) {
    let file = path.join(name);
    fs::write(&file, format!("{value}\n")).unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o644)).unwrap();
}
fn allow() -> Policy {
    Ok("a".repeat(64))
}
fn key(n: u32) -> Key {
    Key::new(&format!("platform-profile-{n}")).unwrap()
}

impl Rig {
    fn new() -> Self {
        let root = Self(std::env::temp_dir().join(proof::new_nonce().unwrap()));
        let path = root.0.join("power/suspend_stats");
        dir(&path);
        attr(&path, "success", "2");
        attr(&path, "fail", "0");
        root
    }
    fn kernel(&self) -> Sysfs {
        Sysfs {
            sys: File::open(&self.0).unwrap(),
            uid: niridesk_fs::effective_uid(),
            gid: rustix::process::getegid().as_raw(),
            writable: true,
        }
    }
    fn link(&self, n: u32) -> PathBuf {
        self.0.join("class/platform-profile").join(key(n).name())
    }
    fn controller(&self, n: u32, parent: &str, glue: bool) -> PathBuf {
        dir(&self.0.join("class/platform-profile"));
        let mut path = Path::new("devices/platform").join(parent);
        if glue {
            path.push("platform-profile");
        }
        path.push(key(n).name());
        let dev = self.0.join(&path);
        dir(&dev);
        symlink(Path::new("../..").join(path), self.link(n)).unwrap();
        let up = if glue {
            "../../../../../"
        } else {
            "../../../../"
        };
        symlink(format!("{up}class/platform-profile"), dev.join("subsystem")).unwrap();
        let up = if glue { "../../../" } else { "../../" };
        symlink(format!("{up}{parent}"), dev.join("device")).unwrap();
        attr(&dev, "name", "demo_driver");
        attr(&dev, "profile", "balanced");
        attr(
            &dev,
            "choices",
            "low-power balanced quiet-x2 turbo-v3 custom",
        );
        dev
    }
    fn read(&self) -> Inventory {
        inventory(&self.kernel(), allow).unwrap()
    }
}

#[test]
fn legacy_and_absent_hardware_never_query_services_or_receive_writes() {
    let rig = Rig::new();
    let get = || inventory(&rig.kernel(), || panic!("unexpected bus query")).unwrap();
    assert!(get().legacy.is_none());
    let acpi = rig.0.join("firmware/acpi");
    dir(&acpi);
    attr(&acpi, "platform_profile", "custom");
    attr(&acpi, "platform_profile_choices", "low-power balanced");
    let legacy = get().legacy.unwrap();
    assert_eq!(legacy.current.as_deref(), Some("custom"));
    assert_eq!(legacy.choices, ["low-power", "balanced"]);
    dir(&rig.0.join("class/platform-profile"));
    assert!(get().devices.is_empty());
    let dev = rig.controller(8, "fw0", true);
    attr(&dev, "profile", "custom");
    let view = rig.read();
    assert!(view.legacy.is_none());
    assert_eq!(view.devices[0].action, Err(Block::NoRestore));
    assert_eq!(
        fs::read_to_string(acpi.join("platform_profile")).unwrap(),
        "custom\n"
    );
}

#[test]
fn independent_instances_obey_dynamic_choices_and_exact_parent_backlinks() {
    let rig = Rig::new();
    let a = rig.controller(9, "fw-a", true);
    let b = rig.controller(3, "fw-b", false);
    let kernel = rig.kernel();
    let class = Class::open(&kernel).unwrap();
    let view = rig.read();
    assert!(!view.partial);
    assert_eq!(view.devices.len(), 2);
    assert_eq!(view.devices[0].key, key(3));
    let (old, _) = class.observe(key(9), allow).unwrap();
    let next = old.change("turbo-v3").unwrap();
    for invalid in [
        "fast",
        "custom",
        "balanced",
        "turbo-v3\n",
        "--",
        "turbo-v3 -foo",
    ] {
        assert!(old.change(invalid).is_none());
    }
    assert!(class.change(&old, &next, || Err(Issue::Ppd)).is_err());
    assert!(class.change(&old, &next, || Ok("b".repeat(64))).is_err());
    assert_eq!(fs::read_to_string(a.join("profile")).unwrap(), "balanced\n");
    class.change(&old, &next, allow).unwrap();
    assert_eq!(fs::read_to_string(a.join("profile")).unwrap(), "turbo-v3\n");
    assert_eq!(fs::read_to_string(b.join("profile")).unwrap(), "balanced\n");
    assert_eq!(class.observe(key(9), allow).unwrap().0, next);
    attr(&b, "profile", "low-power");
    assert!(class.change(&next, &old, allow).is_err());
}

#[test]
fn suspend_replacement_or_an_alias_prevents_stale_changes() {
    let rig = Rig::new();
    let dev = rig.controller(1, "fw", true);
    let kernel = rig.kernel();
    let class = Class::open(&kernel).unwrap();
    let old = class.observe(key(1), allow).unwrap().0;
    let next = old.change("turbo-v3").unwrap();
    let stats = rig.0.join("power/suspend_stats");
    attr(&stats, "success", "3");
    assert!(class.change(&old, &next, allow).is_err());
    attr(&stats, "success", "bad");
    assert_eq!(rig.read().devices[0].action, Err(Block::Unverified));
    attr(&stats, "success", "2");
    fs::rename(dev.join("profile"), dev.join("old")).unwrap();
    attr(&dev, "profile", "balanced");
    assert!(class.change(&old, &next, allow).is_err());
    assert_eq!(
        fs::read_to_string(dev.join("profile")).unwrap(),
        "balanced\n"
    );
    rig.controller(2, "fw", true);
    let report = rig.read();
    assert!(
        report.partial
            && report
                .devices
                .iter()
                .all(|d| d.action == Err(Block::Unverified))
    );
}

#[test]
fn unsupported_values_and_incomplete_observation_do_not_grant_an_action() {
    let rig = Rig::new();
    let dev = rig.controller(0, "fw", true);
    for issue in [
        Issue::Ppd,
        Issue::Manager("tlp.service"),
        Issue::Unavailable,
    ] {
        let view = inventory(&rig.kernel(), || Err(issue)).unwrap();
        assert_eq!(view.devices[0].action, Err(Block::Policy(issue)));
    }
    for malformed in [
        "",
        "quiet quiet",
        "a  b",
        "custom\nfast",
        "cool /sys",
        "balanced\tquiet",
    ] {
        attr(&dev, "choices", malformed);
        assert_eq!(rig.read().devices[0].action, Err(Block::Unverified));
    }
    attr(&dev, "choices", "custom balanced");
    assert_eq!(rig.read().devices[0].action, Err(Block::NoAlternative));
    attr(&dev, "choices", "quiet balanced");
    attr(&dev, "profile", "vendor-hidden");
    assert_eq!(rig.read().devices[0].action, Err(Block::NoRestore));
    attr(&dev, "profile", "quiet");
    fs::set_permissions(dev.join("profile"), fs::Permissions::from_mode(0o444)).unwrap();
    assert_eq!(rig.read().devices[0].action, Err(Block::ReadOnly));
    fs::remove_file(dev.join("profile")).unwrap();
    symlink("choices", dev.join("profile")).unwrap();
    assert!(rig.read().partial);
}

#[test]
fn no_redirect_through_class_attribute_or_subsystem() {
    for link in ["device", "subsystem", "profile"] {
        let rig = Rig::new();
        let dev = rig.controller(4, "fw", true);
        fs::remove_file(dev.join(link)).unwrap();
        symlink("../../../other", dev.join(link)).unwrap();
        let view = rig.read();
        assert!(view.partial && view.devices.is_empty());
    }
    let rig = Rig::new();
    rig.controller(4, "fw", true);
    fs::remove_file(rig.link(4)).unwrap();
    symlink("../../devices/../rogue/platform-profile-4", rig.link(4)).unwrap();
    assert!(rig.read().partial);
}

#[test]
fn version_and_scope_are_strictly_typed_without_paths_or_modes_in_argv() {
    for name in [
        "0",
        "platform-profile-00",
        "platform-profile-+1",
        "platform-profile-1/foo",
        "platform-profile-2147483648",
    ] {
        assert!(Key::new(name).is_none());
    }
    let request = Request {
        key: key(9),
        operation: Operation::Save,
        base: "a".repeat(64),
        desired: "b".repeat(64),
        nonce: "c".repeat(64),
    };
    let args = request.arguments();
    assert_eq!(Request::parse(&args), Some(request));
    for (i, v) in [
        (0, "charge-v1"),
        (1, "write"),
        (2, "platform.profile.09"),
        (2, "platform.profile.../bad"),
        (3, ""),
        (4, "Z"),
        (5, "./nonce"),
    ] {
        let mut bad = args.clone();
        bad[i] = v.into();
        assert!(Request::parse(&bad).is_none());
    }
    let mut extra = args.to_vec();
    extra.push("low-power".into());
    assert!(Request::parse(&extra).is_none());
}

#[test]
fn firmware_movement_during_manager_lookup_vetoes_the_last_boundary() {
    let rig = Rig::new();
    let first = rig.controller(0, "fw-a", true);
    let second = rig.controller(1, "fw-b", true);
    let kernel = rig.kernel();
    let class = Class::open(&kernel).unwrap();
    let old = class.observe(key(0), allow).unwrap().0;
    let next = old.change("turbo-v3").unwrap();
    for path in [&first, &second] {
        let result = class.change(&old, &next, || {
            attr(path, "profile", "low-power");
            allow()
        });
        assert!(result.is_err());
        assert_eq!(
            fs::read_to_string(path.join("profile")).unwrap(),
            "low-power\n"
        );
        attr(path, "profile", "balanced");
    }
}
