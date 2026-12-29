//! Filesystem fixtures exercise the real parser, symlink association and
//! instance stamps. Only the block-device type and filesystem ID are mocked.
use super::*;
use crate::brightness::{backlight, discovery::valid_edid};
use BrightnessError::*;

#[test]
fn no_loose_bus_or_disconnected_fallback() {
    let f = Fixture::new();
    fs::write(f.tree.dev.join("i2c-2"), "").unwrap();
    assert_eq!(f.scan().single(), Err(NoDisplayAvailable));
    let dir = f.display("card32-DP-11", 171, 5);
    let key = f.scan().single().unwrap().key;
    fs::write(dir.join("status"), "disconnected\n").unwrap();
    assert_eq!(f.scan().find(key), Err(Changed));
    assert_eq!(f.scan().single(), Err(NoDisplayAvailable));
    fs::write(dir.join("status"), "connected\n").unwrap();
    fs::remove_file(dir.join("ddc")).unwrap();
    assert_eq!(f.scan().single(), Err(Unverified));
    symlink(f.tree.dev.join("i2c-2"), dir.join("ddc")).unwrap();
    assert_eq!(f.scan().single(), Err(Unverified));
}

#[test]
fn multi_screen_requires_review_and_bad_sibling_does_not_alias_bus() {
    let f = Fixture::new();
    let panel = f.panel("backlight:panel_0", 501, 1000);
    let key = f.scan().single().unwrap().key;
    f.display("card1-DP-11", 222, 1);
    let second = f.display("card12-HDMI-A-7", 3, 5);
    let list = f.scan();
    assert_eq!(list.devices.len(), 3);
    assert_eq!(list.single(), Err(Ambiguous));
    assert_eq!(
        list.find(key).unwrap().backend.output_name(),
        Some("backlight:panel_0")
    );
    fs::write(second.join("edid"), [0; 128]).unwrap();
    let alias = f.display("card1-DP-11-1", 222, 20);
    fs::write(alias.join("edid"), []).unwrap();
    let bad = f.scan();
    assert_eq!(bad.devices.len(), 1);
    assert_eq!(bad.single(), Err(Ambiguous));
    assert_eq!(
        bad.problems
            .iter()
            .filter(|p| p.reason == Ambiguous)
            .count(),
        2
    );
    assert_eq!(backlight::read(bad.find(key).unwrap()).unwrap().raw, 501);
    assert!(panel.exists());
}

#[test]
fn malformed_and_replaced_edid_and_device_numbers_are_not_authority() {
    let f = Fixture::new();
    let dir = f.display("card12-DP-1", 0, 3);
    let key = f.scan().single().unwrap().key;
    let mut broken = edid(3);
    broken[10] ^= 1;
    assert!(!valid_edid(&[]));
    assert!(!valid_edid(&[0; 128]));
    assert!(!valid_edid(&broken));
    let mut extended = edid(3).to_vec();
    extended[126] = 1;
    extended[127] -= 1;
    assert!(!valid_edid(&extended));
    extended.extend_from_slice(&[0; 128]);
    assert!(valid_edid(&extended));
    extended[159] = 2;
    assert!(!valid_edid(&extended));
    fs::write(dir.join("edid"), broken).unwrap();
    assert!(f.scan().devices.is_empty());
    fs::write(dir.join("edid"), edid(4)).unwrap();
    assert_eq!(f.scan().find(key), Err(Changed));
    fs::write(dir.join("edid"), edid(3)).unwrap();
    let node = f.tree.dev.join("i2c-0");
    fs::rename(&node, f.root.join("old")).unwrap();
    fs::write(&node, []).unwrap();
    assert_eq!(f.scan().find(key), Err(Changed));
    fs::remove_file(&node).unwrap();
    symlink(f.root.join("old"), node).unwrap();
    assert_eq!(f.scan().single(), Err(Unverified));
}

#[test]
fn suspended_gpu_never_gets_through_to_the_monitor() {
    let f = Fixture::new();
    f.display("card1-eDP-3", 8, 2);
    assert!(f.scan().devices.is_empty());
    let dir = f.display("card2-DP-1", 7, 1);
    let state = f
        .tree
        .sys
        .join("class/drm/card2/device/power/runtime_status");
    fs::remove_file(&state).unwrap();
    assert!(f.scan().devices.is_empty());
    fs::write(&state, "suspended\n").unwrap();
    fs::remove_file(dir.join("status")).unwrap();
    assert_eq!(f.scan().single(), Err(Sleeping));
    f.panel("panel", 50, 100);
    assert!(!f.scan().single().unwrap().is_external());
    fs::write(&state, "active\n").unwrap();
    assert_eq!(f.scan().single(), Err(Ambiguous));
}

#[test]
fn panel_is_pinned_before_writing_no_follow_or_truncate_on_mismatch() {
    let f = Fixture::new();
    let dir = f.panel("panel", 22, 100);
    let d = f.scan().single().unwrap().clone();
    let set = |before, value, cancel| {
        backlight::set(
            &f.tree,
            &d,
            Level::checked(before, 100).unwrap(),
            value,
            &std::sync::atomic::AtomicBool::new(cancel),
        )
    };
    assert_eq!(set(22, 8, true), Err(Changed));
    assert_eq!(set(21, 8, false), Err(Changed));
    assert_eq!(backlight::read(&d).unwrap().raw, 22);
    set(22, 1, false).unwrap();
    assert_eq!(backlight::read(&d).unwrap().raw, 1);
    let attr = dir.join("brightness");
    fs::rename(&attr, dir.join("old")).unwrap();
    fs::write(&attr, "28\n").unwrap();
    assert_eq!(f.scan().find(d.key), Err(Changed));
    assert_eq!(set(1, 10, false), Err(Changed));
    assert_eq!(fs::read_to_string(&attr).unwrap(), "28\n");
    fs::remove_file(&attr).unwrap();
    symlink(dir.join("old"), &attr).unwrap();
    assert!(f.scan().devices.is_empty());
    assert!(set(1, 10, false).is_err());
    assert_eq!(fs::read_to_string(dir.join("old")).unwrap(), "1\n");
}

#[test]
fn multiple_panels_and_invalid_maxima_never_pick_largest_range() {
    let f = Fixture::new();
    f.panel("one", 1, 10);
    let dir = f.panel("two", 3, 5000);
    assert_eq!(f.scan().single(), Err(Ambiguous));
    let key = f.scan().devices[1].key;
    for bad in [
        "-4",
        "1.0",
        "+25",
        "0",
        "999999999999999999999999",
        "NaN",
        "\n",
    ] {
        fs::write(dir.join("max_brightness"), bad).unwrap();
        assert_eq!(f.scan().find(key), Err(Changed));
        assert_eq!(f.scan().single(), Err(Ambiguous));
    }
    fs::write(dir.join("max_brightness"), "17").unwrap();
    assert_eq!(f.scan().find(key), Err(Changed));
    for bad in ["20", "-1", "0x10", "NaN"] {
        fs::write(dir.join("brightness"), bad).unwrap();
        assert_eq!(backlight::read(&f.scan().devices[1]), Err(Unreadable));
    }
}
