//! Disposable hwmon fixtures. An OPEN event is already significant even
//! if a later parser discards that value. No real device is contacted.

use super::*;
use crate::system_ops::create_unique_stage_dir;
use rustix::fs::inotify;
use std::fs;
use std::mem::MaybeUninit;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

fn chip(root: &Path, id: u16, name: &str, input: &str) -> PathBuf {
    let class = root.join("class/hwmon");
    let device = root.join(format!("devices/sensor{id}"));
    fs::create_dir_all(&class).unwrap();
    fs::create_dir_all(device.join("device/power")).unwrap();
    fs::write(device.join("name"), format!("{name}\n")).unwrap();
    fs::write(device.join("temp1_input"), input).unwrap();
    fs::write(device.join("device/model"), "private model").unwrap();
    symlink(
        format!("../../devices/sensor{id}"),
        class.join(format!("hwmon{id}")),
    )
    .unwrap();
    device
}

#[test]
fn memory_sampling_does_not_open_disk_inputs_or_device_identities() {
    let root = create_unique_stage_dir("host-dimm").unwrap();
    let watch = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
    for (id, chip_name) in ["nvme", "drivetemp", "other", "amdgpu", "acpitz"]
        .into_iter()
        .enumerate()
    {
        let node = chip(&root.0, id as u16, chip_name, "92000");
        for file in ["temp1_input", "device/model"] {
            inotify::add_watch(&watch, node.join(file), inotify::WatchFlags::OPEN).unwrap();
        }
    }
    let cpu = chip(&root.0, 6, "k10temp", "47800\n");
    let a = chip(&root.0, 7, "spd5118", "38500");
    let b = chip(&root.0, 8, "jc42", "41000");
    for device in [&cpu, &a, &b] {
        inotify::add_watch(
            &watch,
            device.join("device/model"),
            inotify::WatchFlags::OPEN,
        )
        .unwrap();
    }
    let mut sampler = Sampler::default();
    let snapshot = sampler.sample(&root.0, true);
    assert_eq!(snapshot.package, Some(47.8));
    assert_eq!(snapshot.memory.len(), 2);
    assert_eq!(snapshot.memory[0].temp_c, 41.0);
    assert_eq!(snapshot.memory[1].temp_c, 38.5);
    assert!(!snapshot.memory[1].label.contains("private"));
    let mut data = [MaybeUninit::uninit(); 512];
    let mut events = inotify::Reader::new(watch, &mut data);
    assert!(matches!(events.next(), Err(rustix::io::Errno::WOULDBLOCK)));
    fs::read(a.join("device/model")).unwrap();
    assert!(events.next().is_ok());
}

#[test]
fn cpu_only_path_skips_dimms_and_rejects_cached_class_reuse() {
    let root = create_unique_stage_dir("host-cpu").unwrap();
    let direct = chip(&root.0, 0, "coretemp", "63000");
    let memory = chip(&root.0, 1, "jc42", "41000");
    let disk = chip(&root.0, 2, "nvme", "87000");
    chip(&root.0, 3, "cpu_thermal", "42000");
    let watch = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
    for device in [&memory, &disk] {
        inotify::add_watch(
            &watch,
            device.join("temp1_input"),
            inotify::WatchFlags::OPEN,
        )
        .unwrap();
    }
    let mut sampler = Sampler::default();
    for _ in 0..2 {
        let cpu = sampler.sample(&root.0, false);
        assert_eq!(cpu.package, Some(63.0));
        assert!(cpu.memory.is_empty());
    }
    inotify::add_watch(
        &watch,
        direct.join("temp1_input"),
        inotify::WatchFlags::OPEN,
    )
    .unwrap();
    let alias = root.0.join("class/hwmon/hwmon0");
    fs::remove_file(&alias).unwrap();
    symlink("../../devices/sensor2", &alias).unwrap();
    assert_eq!(sampler.sample(&root.0, false).package, Some(42.0));
    let mut data = [MaybeUninit::uninit(); 512];
    let mut events = inotify::Reader::new(watch, &mut data);
    assert!(matches!(events.next(), Err(rustix::io::Errno::WOULDBLOCK)));
}

#[test]
fn indirect_fallback_never_hides_a_returning_package_sensor() {
    let root = create_unique_stage_dir("host-fallback").unwrap();
    let cpu = chip(&root.0, 0, "zenpower", "unavailable");
    chip(&root.0, 1, "acpitz", "29000");
    let mut sampler = Sampler::default();
    assert_eq!(sampler.sample(&root.0, false).package, Some(29.0));
    fs::write(cpu.join("temp1_input"), "56000").unwrap();
    assert_eq!(sampler.sample(&root.0, false).package, Some(56.0));
}

#[test]
fn missing_invalid_or_suspended_inputs_have_no_placeholder_temperature() {
    let root = create_unique_stage_dir("host-missing").unwrap();
    let sensor = chip(&root.0, 0, "coretemp", "50000");
    let memory = chip(&root.0, 1, "jc42", "37000");
    let mut sampler = Sampler::default();
    assert_eq!(sampler.sample(&root.0, false).package, Some(50.0));
    fs::write(sensor.join("name"), "drivetemp\n").unwrap();
    fs::write(memory.join("device/power/runtime_status"), "suspended").unwrap();
    let watch = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
    for device in [&sensor, &memory] {
        inotify::add_watch(
            &watch,
            device.join("temp1_input"),
            inotify::WatchFlags::OPEN,
        )
        .unwrap();
    }
    assert!(sampler.sample(&root.0, false).package.is_none());
    let missing = sampler.sample(&root.0, true);
    assert!(missing.package.is_none() && missing.memory.is_empty());
    let mut data = [MaybeUninit::uninit(); 512];
    let mut events = inotify::Reader::new(watch, &mut data);
    assert!(matches!(events.next(), Err(rustix::io::Errno::WOULDBLOCK)));
    fs::write(memory.join("device/power/runtime_status"), "active").unwrap();
    for malformed in ["", "-", "no reading", "9223372036854775808", "65536000"] {
        fs::write(memory.join("temp1_input"), malformed).unwrap();
        assert!(sampler.sample(&root.0, true).memory.is_empty());
    }
    fs::write(memory.join("temp1_input"), "0\n").unwrap();
    assert_eq!(sampler.sample(&root.0, true).memory[0].temp_c, 0.0);
}
