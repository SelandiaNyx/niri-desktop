//! Temporary sysfs trees only. inotify proves whether an excluded device
//! was opened. Missing hardware, simultaneous replacement and malformed
//! readings must not affect any other battery.
use super::*;
use crate::system_ops::create_unique_stage_dir;
use rustix::fs::inotify;
use std::fs;
use std::mem::MaybeUninit;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

fn battery(root: &Path, name: &str) -> PathBuf {
    let p = root.join(name);
    fs::create_dir_all(&p).unwrap();
    fs::write(p.join("type"), "Battery\n").unwrap();
    fs::write(p.join("status"), "Discharging\n").unwrap();
    p
}

#[test]
fn mixed_units_use_the_mean_of_individual_percentages_and_ignore_aliases() {
    let dir = create_unique_stage_dir("battery-units").unwrap();
    let a = battery(&dir.0, "acpi");
    let b = battery(&dir.0, "portable");
    symlink(&a, dir.0.join("alias")).unwrap();
    fs::write(a.join("energy_now"), "25000000").unwrap();
    fs::write(a.join("energy_full"), "50000000").unwrap();
    fs::write(b.join("charge_now"), "200000").unwrap();
    fs::write(b.join("charge_full"), "2000000").unwrap();
    let reading = probe(&dir.0).unwrap();
    assert_eq!((reading.count, reading.percent), (2, 30));
    fs::write(b.join("energy_now"), "2000000").unwrap();
    fs::write(b.join("energy_full"), "10000000").unwrap();
    assert_eq!(probe(&dir.0).unwrap().percent, 45);
}

#[test]
fn passive_power_screens_do_not_open_peripheral_readings() {
    let dir = create_unique_stage_dir("battery-passive").unwrap();
    let watch = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
    for (name, condition) in [
        ("BAT0", "Device"),
        ("BAT1", "unknown"),
        ("bt", "hid"),
        ("input", "input"),
        ("usb", "usb"),
        ("power", "UPS"),
        ("missing", "absent"),
        ("corrupt", "bad"),
    ] {
        let p = battery(&dir.0, name);
        match condition {
            "hid" | "input" | "usb" => {
                symlink(format!("../../bus/{condition}"), p.join("subsystem")).unwrap()
            }
            "UPS" => fs::write(p.join("type"), "UPS").unwrap(),
            "absent" => fs::write(p.join("present"), "0").unwrap(),
            "bad" => fs::write(p.join("scope"), [0xff]).unwrap(),
            _ => fs::write(p.join("scope"), condition).unwrap(),
        }
        for attr in ["status", "capacity", "voltage_now", "energy_now"] {
            let path = p.join(attr);
            if attr != "status" {
                fs::write(&path, "81").unwrap();
            }
            inotify::add_watch(
                &watch,
                &path,
                inotify::WatchFlags::OPEN | inotify::WatchFlags::ACCESS,
            )
            .unwrap();
        }
    }
    let good = battery(&dir.0, "working");
    fs::write(good.join("scope"), "System").unwrap();
    fs::write(good.join("capacity"), "75").unwrap();
    let mut buffer = [MaybeUninit::uninit(); 512];
    let mut events = inotify::Reader::new(watch, &mut buffer);
    assert_eq!(probe(&dir.0).unwrap().percent, 75);
    assert_eq!(batteries(&dir.0).0[0].name, "working");
    assert_eq!(external_online(&dir.0), None);
    assert!(matches!(events.next(), Err(rustix::io::Errno::WOULDBLOCK)));
    fs::read(dir.0.join("BAT0/status")).unwrap();
    assert!(events.next().is_ok());
}

#[test]
fn pinned_class_link_cannot_follow_a_swap_and_attribute_links_are_rejected() {
    let dir = create_unique_stage_dir("battery-pin").unwrap();
    let class = dir.0.join("class");
    fs::create_dir(&class).unwrap();
    let first = battery(&dir.0, "a");
    let next = battery(&dir.0, "b");
    fs::write(first.join("capacity"), "17").unwrap();
    fs::write(next.join("capacity"), "82").unwrap();
    let path = class.join("BAT");
    symlink(&first, &path).unwrap();
    fs::write(first.join("scope"), "System").unwrap();
    let pinned = batteries(&class).0.pop().unwrap();
    fs::remove_file(&path).unwrap();
    symlink(&next, &path).unwrap();
    assert_eq!(fs::read(pinned.path().join("capacity")).unwrap(), b"17");
    assert_eq!(probe(&class).unwrap().percent, 82);
    fs::remove_file(next.join("capacity")).unwrap();
    symlink(first.join("capacity"), next.join("capacity")).unwrap();
    assert!(probe(&class).is_none());
}

#[test]
fn charge_state_from_sysfs_case_whitespace_and_priority() {
    assert_eq!(
        ChargeState::from_sysfs("CHARGING\r\n"),
        ChargeState::Charging
    );
    assert_eq!(
        ChargeState::from_sysfs("  discharging\t"),
        ChargeState::Discharging
    );
    assert_eq!(ChargeState::from_sysfs("Full"), ChargeState::Full);
    assert_eq!(
        ChargeState::from_sysfs("\u{00A0}Not charging\u{3000}"),
        ChargeState::NotCharging
    );
    assert_eq!(
        ChargeState::from_sysfs("Not  charging"),
        ChargeState::Unknown
    );
    assert_eq!(ChargeState::from_sysfs(""), ChargeState::Unknown);
    assert_eq!(ChargeState::from_sysfs("Turbo"), ChargeState::Unknown);

    assert!(ChargeState::Charging.priority() > ChargeState::Discharging.priority());
    assert!(ChargeState::Discharging.priority() > ChargeState::Full.priority());
    assert!(ChargeState::Full.priority() > ChargeState::NotCharging.priority());
    assert!(ChargeState::NotCharging.priority() > ChargeState::Unknown.priority());
}
