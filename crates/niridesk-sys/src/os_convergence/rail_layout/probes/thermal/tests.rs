//! Synthetic class links only. Watch OPEN events, because dropping an
//! unwanted temperature after reading it is already too late to save power.
use super::*;
use crate::system_ops::create_unique_stage_dir;
use rustix::fs::inotify;
use std::fs;
use std::mem::MaybeUninit;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

fn query(zone: &str) -> DeclarativeStatusCapsule {
    DeclarativeStatusCapsule {
        id: "heat".into(),
        label: "T".into(),
        enabled: true,
        interval_secs: 20,
        hide_when_inactive: false,
        probe: DeclarativeProbeKind::SysfsThermal {
            zone_name: zone.into(),
            warn_c: 85,
        },
    }
}

fn chip(root: &Path, node: &str, name: &str, temp: &str) -> PathBuf {
    let zone = node.starts_with("thermal_zone");
    let parent = root.join(if zone { "class/thermal" } else { "class/hwmon" });
    let device = root.join("devices").join(node);
    fs::create_dir_all(&parent).unwrap();
    fs::create_dir_all(device.join("device/power")).unwrap();
    fs::write(device.join(if zone { "type" } else { "name" }), name).unwrap();
    let input = device.join(if zone { "temp" } else { "temp1_input" });
    fs::write(&input, temp).unwrap();
    symlink(format!("../../devices/{node}"), parent.join(node)).unwrap();
    input
}

#[test]
fn only_matching_inputs_open_once_for_overlapping_enabled_queries() {
    let root = create_unique_stage_dir("rail-queries").unwrap();
    let cpu = chip(&root.0, "hwmon1", "k10temp\n", "88000\n");
    let board = chip(&root.0, "hwmon2", "nct6775", "91000");
    let zone = chip(&root.0, "thermal_zone7", "x86_pkg_temp", "94000");
    let watch = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
    let flags = inotify::WatchFlags::OPEN | inotify::WatchFlags::CLOSE_NOWRITE;
    let cpu_wd = inotify::add_watch(&watch, &cpu, flags).unwrap();
    inotify::add_watch(&watch, &board, flags).unwrap();
    inotify::add_watch(&watch, &zone, flags).unwrap();
    let mut off = query("");
    off.enabled = false;
    let values = Readings::capture(&root.0, [&query("k10"), &query("10Temp"), &off]);
    assert_eq!(values.peak(" K10 "), Some((88, "k10temp")));
    assert_eq!(values.peak("10temp"), Some((88, "k10temp")));
    assert_eq!(values.peak(""), None);
    let mut buf = [MaybeUninit::uninit(); 512];
    let mut events = inotify::Reader::new(watch, &mut buf);
    for flag in [inotify::ReadFlags::OPEN, inotify::ReadFlags::CLOSE_NOWRITE] {
        let event = events.next().unwrap();
        assert_eq!(event.wd(), cpu_wd);
        assert!(event.events().contains(flag));
    }
    assert!(matches!(events.next(), Err(rustix::io::Errno::WOULDBLOCK)));
    // A new cycle has no stale temperature or query filter.
    let next = Readings::capture(&root.0, [&query(""), &query("nct")]);
    assert_eq!(next.peak(""), Some((94, "x86_pkg_temp")));
    assert_eq!(next.peak("nct"), Some((91, "nct6775")));
}

#[test]
fn storage_unknown_and_idle_devices_stay_closed_even_for_named_queries() {
    let root = create_unique_stage_dir("rail-idle").unwrap();
    chip(&root.0, "hwmon0", "coretemp", "56000");
    let watch = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
    for (node, name, state, mode, power) in [
        ("hwmon1", "nvme", "active", "on", "D0"),
        ("hwmon2", "drivetemp", "active", "on", "D0"),
        ("hwmon3", "vendor_sensor", "active", "on", "D0"),
        ("hwmon4", "amdgpu", "suspended", "on", "D3cold"),
        ("hwmon5", "xe", "active", "auto", "D0"),
        ("hwmon6", "nouveau", "active", "on", "D3hot"),
        ("thermal_zone2", "nvme", "active", "on", "D0"),
        ("thermal_zone3", "nvidia", "suspending", "on", "D0"),
        ("thermal_zone4", "acpitz", "suspended", "on", "D0"),
    ] {
        let input = chip(&root.0, node, name, "91000");
        let device = input.parent().unwrap().join("device");
        fs::write(device.join("power/runtime_status"), state).unwrap();
        fs::write(device.join("power/control"), mode).unwrap();
        fs::write(device.join("power_state"), power).unwrap();
        inotify::add_watch(&watch, &input, inotify::WatchFlags::OPEN).unwrap();
        assert_eq!(Readings::capture(&root.0, [&query(name)]).peak(name), None);
    }
    assert_eq!(
        Readings::capture(&root.0, [&query("")]).peak(""),
        Some((56, "coretemp"))
    );
    let mut buf = [MaybeUninit::uninit(); 512];
    let mut events = inotify::Reader::new(watch, &mut buf);
    assert!(matches!(events.next(), Err(rustix::io::Errno::WOULDBLOCK)));

    let dev = root.0.join("devices/hwmon4/device");
    fs::write(dev.join("power/runtime_status"), "active").unwrap();
    fs::write(dev.join("power_state"), "D0").unwrap();
    assert_eq!(
        Readings::capture(&root.0, [&query("amdgpu")]).peak("amdgpu"),
        Some((91, "amdgpu"))
    );
    assert!(events.next().is_ok());
}

#[test]
fn recycled_class_links_cannot_redirect_the_pinned_input() {
    let root = create_unique_stage_dir("rail-replug").unwrap();
    chip(&root.0, "hwmon1", "coretemp", "54000");
    let disk = chip(&root.0, "hwmon2", "nvme", "95000");
    let watch = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
    inotify::add_watch(&watch, &disk, inotify::WatchFlags::OPEN).unwrap();
    let alias = Path::new("class/hwmon/hwmon1");
    let mut saved = None;
    Sources::open(&root.0).unwrap().hwmon(|sensor| {
        if sensor.name() == "coretemp" {
            saved = Some(sensor);
        }
    });
    let saved = saved.unwrap();
    assert_eq!(saved.millidegrees(), Some(54000));
    fs::remove_file(root.0.join(alias)).unwrap();
    symlink("../../devices/hwmon2", root.0.join(alias)).unwrap();
    let mut readings = Readings::default();
    readings.peak.insert(String::new(), None);
    readings.consider(&saved);
    assert_eq!(readings.peak(""), None);
    assert_eq!(Readings::capture(&root.0, [&query("")]).peak(""), None);
    let mut buf = [MaybeUninit::uninit(); 512];
    let mut events = inotify::Reader::new(watch, &mut buf);
    assert!(matches!(events.next(), Err(rustix::io::Errno::WOULDBLOCK)));
}

#[test]
fn malformed_nodes_and_oversized_values_are_isolated() {
    let root = create_unique_stage_dir("rail-bounds").unwrap();
    chip(
        &root.0,
        "hwmon1",
        "coretemp",
        &format!("88000{}", " ".repeat(124)),
    );
    chip(&root.0, "hwmon2", "cpu\u{202e}_thermal", "91000");
    chip(&root.0, "thermal_zone1", "x86_pkg", "140001");
    chip(&root.0, "thermal_zoneabc", "x86_pkg", "93000");
    let old = chip(&root.0, "hwmon3", "k10temp", "62000");
    let input = chip(&root.0, "hwmon4", "zenpower", "61000");
    fs::remove_file(&input).unwrap();
    symlink(&old, &input).unwrap();
    assert_eq!(
        Readings::capture(&root.0, [&query("zenpower")]).peak("zenpower"),
        None
    );
    let values = Readings::capture(&root.0, [&query(""), &query("../devices")]);
    assert_eq!(values.peak(""), Some((62, "k10temp")));
    assert_eq!(values.peak("../devices"), None);
}
