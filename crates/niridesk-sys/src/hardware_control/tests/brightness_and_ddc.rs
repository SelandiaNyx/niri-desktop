//! Unit tests for `hardware_control` covering `hwmon` sensor classification/probing,
//! input sanitization & bounds checking, missing and malformed fixtures, and USB edge cases.

use crate::fs_safe::transaction::PrivateStage;
use std::fs;

use super::super::*;

#[test]
fn probes_hwmon_matrix_filtering_invalid_temps_zero_fans_and_suspended_devices() {
    let tmp_guard = PrivateStage::in_runtime("hwmon").unwrap();
    let tmp = tmp_guard.path().to_owned();
    let hwmon_root = tmp.join("hwmon");
    fs::create_dir_all(&hwmon_root).unwrap();

    let h0 = hwmon_root.join("hwmon0");
    fs::create_dir_all(&h0).unwrap();
    fs::write(h0.join("name"), "coretemp\n").unwrap();
    fs::write(h0.join("temp1_input"), "54250\n").unwrap();
    fs::write(h0.join("temp1_label"), "Package id 0\n").unwrap();
    fs::write(h0.join("temp2_input"), "-99000\n").unwrap();
    fs::write(h0.join("temp3_input"), "155000\n").unwrap();

    let h1 = hwmon_root.join("hwmon1");
    fs::create_dir_all(h1.join("device")).unwrap();
    fs::write(h1.join("name"), "nvme\n").unwrap();
    fs::write(h1.join("device/model"), "Samsung SSD 990 PRO\n").unwrap();
    fs::write(h1.join("temp1_input"), "41000\n").unwrap();
    fs::write(h1.join("temp1_label"), "Composite\n").unwrap();

    let h2 = hwmon_root.join("hwmon2");
    fs::create_dir_all(&h2).unwrap();
    fs::write(h2.join("name"), "nct6798\n").unwrap();
    fs::write(h2.join("fan1_input"), "0\n").unwrap();
    fs::write(h2.join("fan2_input"), "1450\n").unwrap();
    fs::write(h2.join("fan2_label"), "CPU Fan\n").unwrap();

    let h3_susp = hwmon_root.join("hwmon3");
    fs::create_dir_all(h3_susp.join("device/power")).unwrap();
    fs::write(h3_susp.join("name"), "amdgpu\n").unwrap();
    fs::write(h3_susp.join("device/power/runtime_status"), "suspended\n").unwrap();
    fs::write(h3_susp.join("temp1_input"), "45000\n").unwrap();

    let readings = probe_all_hwmon_sensors_in(&hwmon_root);
    assert_eq!(readings.len(), 3);
    assert_eq!(readings[0].category, SensorCategory::Cpu);
    assert_eq!(readings[0].label, "Package id 0");
    assert!((readings[0].temp_c.unwrap() - 54.25).abs() < 0.01);

    assert_eq!(readings[1].category, SensorCategory::Storage);
    assert_eq!(readings[1].label, "Samsung SSD 990 PRO (Composite)");

    assert_eq!(readings[2].category, SensorCategory::Motherboard);
    assert_eq!(readings[2].fan_rpm, Some(1450));
    assert_eq!(readings[2].label, "CPU Fan");
}

#[test]
fn hwmon_probes_sanitize_bidi_and_bound_extreme_numbers() {
    let tmp_guard = PrivateStage::in_runtime("sanitize-bounds").unwrap();
    let tmp = tmp_guard.path().to_owned();
    let hwmon_root = tmp.join("hwmon");
    let h0 = hwmon_root.join("hwmon0");
    fs::create_dir_all(&h0).unwrap();
    fs::write(h0.join("name"), "coretemp\n").unwrap();
    fs::write(h0.join("temp1_input"), format!("{}\n", i64::MAX)).unwrap();
    fs::write(h0.join("temp2_input"), format!("{}\n", i64::MIN)).unwrap();
    fs::write(h0.join("temp3_input"), "50000\n").unwrap();
    fs::write(h0.join("temp3_label"), "Core\u{202E}\x07 0\n").unwrap();
    fs::write(h0.join("fan1_input"), format!("{}\n", u64::MAX)).unwrap();
    fs::write(h0.join("fan1_label"), "Pump\u{2066}\x07\n").unwrap();

    let readings = probe_all_hwmon_sensors_in(&hwmon_root);
    assert_eq!(readings.len(), 2);
    assert_eq!(readings[0].label, "Core 0");
    assert_eq!(readings[0].temp_c, Some(50.0));
    assert_eq!(readings[1].label, "Pump");
    assert_eq!(readings[1].fan_rpm, Some(u32::MAX));
}

#[test]
fn absent_or_incomplete_hwmon_trees_do_not_require_host_devices() {
    let tmp_guard = PrivateStage::in_runtime("empty-hwmon").unwrap();
    let tmp = tmp_guard.path().to_owned();
    let root = tmp.join("hwmon");
    assert!(probe_all_hwmon_sensors_in(&root).is_empty());
    let chip = root.join("hwmon3");
    fs::create_dir_all(&chip).unwrap();
    fs::write(chip.join("name"), "coretemp\n").unwrap();
    fs::write(chip.join("temp1_input"), "unknown\n").unwrap();
    assert!(probe_all_hwmon_sensors_in(&root).is_empty());
    fs::write(chip.join("temp1_input"), "61000\n").unwrap();
    fs::write(chip.join("fan1_input"), "1400\n").unwrap();
    let sensors = probe_all_hwmon_sensors_in(&root);
    assert_eq!(sensors.len(), 2);
    for sensor in sensors {
        assert!(!sensor.chip_name.is_empty());
        if let Some(temp) = sensor.temp_c {
            assert!(temp > -40.0 && temp < 150.0);
        }
        if let Some(rpm) = sensor.fan_rpm {
            assert!(rpm > 0);
        }
    }
}

#[test]
fn hwmon_classifies_chips_and_filters_exact_sentinels_and_malformed_inputs() {
    for chip in [
        "coretemp", "k10temp", "zenpower", "cpu_thermal", "x86_pkg_temp", "fam15h_power",
        " CoreTemp ",
    ] {
        assert_eq!(classify_hwmon_chip(chip), SensorCategory::Cpu, "{chip}");
    }
    for chip in ["amdgpu", "xe", "i915", "nouveau", "nvidia", "radeon"] {
        assert_eq!(classify_hwmon_chip(chip), SensorCategory::Gpu, "{chip}");
    }
    for chip in ["nvme", "drivetemp"] {
        assert_eq!(classify_hwmon_chip(chip), SensorCategory::Storage, "{chip}");
    }
    for chip in [
        "acpitz", "spd5118", "jc42", "dell_smm", "thinkpad", "asus-ec-sensors", "asusec",
        "nct6798", "it8688e", "f71882fg", "w83627ehf", "lm75", "gigabyte_wmi", "msi_ec",
    ] {
        assert_eq!(classify_hwmon_chip(chip), SensorCategory::Motherboard, "{chip}");
    }
    for chip in ["BAT0", "corsairpsu", "unknown_chip", ""] {
        assert_eq!(classify_hwmon_chip(chip), SensorCategory::Other, "{chip}");
    }
    for cat in [
        SensorCategory::Cpu, SensorCategory::Gpu, SensorCategory::Storage,
        SensorCategory::Motherboard, SensorCategory::Other,
    ] {
        assert!(!cat.slug().is_empty() && !cat.label(true).is_empty() && !cat.label(false).is_empty());
    }

    let missing_tmp_guard = PrivateStage::in_runtime("hwmon-empty").unwrap();
    let missing_tmp = missing_tmp_guard.path().to_owned();
    assert!(probe_all_hwmon_sensors_in(&missing_tmp.join("missing")).is_empty());

    let tmp_guard = PrivateStage::in_runtime("hwmon-sentinels").unwrap();
    let tmp = tmp_guard.path().to_owned();
    let root = tmp.join("hwmon");
    fs::create_dir_all(&root).unwrap();

    // CPU chip: exact -40/150 bounds, garbage files, Bidi-only label fallback, ignored device/model.
    let cpu = root.join("hwmon0");
    fs::create_dir_all(cpu.join("device")).unwrap();
    fs::write(cpu.join("name"), "k10temp\n").unwrap();
    fs::write(cpu.join("device/model"), "ShouldBeIgnored\n").unwrap();
    for (file, val) in [
        ("temp1_input", "-40000\n"), ("temp2_input", "-39900\n"),
        ("temp2_label", "\u{202E}\u{200B}\x07\n"), ("temp3_input", "0\n"),
        ("temp4_input", "149900\n"), ("temp5_input", "150000\n"),
        ("temp6_input", "-273150\n"), ("temp7_input", "not-a-number\n"),
        ("temp_input", "45000\n"), ("tempX_input", "45000\n"), ("temp8_crit", "95000\n"),
        ("fan1_input", "-500\n"), ("fan2_input", "0\n"),
        ("fan3_input", "1\n"), ("fan4_input", "bad\n"),
    ] {
        fs::write(cpu.join(file), val).unwrap();
    }

    // Storage chip with Bidi-only model must not prepend empty " ()".
    let nvme = root.join("hwmon1");
    fs::create_dir_all(nvme.join("device")).unwrap();
    fs::write(nvme.join("name"), "drivetemp\n").unwrap();
    fs::write(nvme.join("device/model"), "\u{202E}\x07\n").unwrap();
    fs::write(nvme.join("temp1_input"), "38500\n").unwrap();
    fs::write(nvme.join("temp1_label"), "Composite\n").unwrap();

    // `suspending` runtime status must be skipped while `active` GPU is probed.
    let gpu_susp = root.join("hwmon2");
    fs::create_dir_all(gpu_susp.join("device/power")).unwrap();
    fs::write(gpu_susp.join("name"), "xe\n").unwrap();
    fs::write(gpu_susp.join("device/power/runtime_status"), "suspending\n").unwrap();
    fs::write(gpu_susp.join("temp1_input"), "50000\n").unwrap();

    let gpu_act = root.join("hwmon3");
    fs::create_dir_all(gpu_act.join("device/power")).unwrap();
    fs::write(gpu_act.join("name"), "i915\n").unwrap();
    fs::write(gpu_act.join("device/power/runtime_status"), "active\n").unwrap();
    fs::write(gpu_act.join("device/power/control"), "on\n").unwrap();
    fs::write(gpu_act.join("temp1_input"), "61250\n").unwrap();

    // Missing name and Bidi-only name chips must be skipped entirely.
    let no_name = root.join("hwmon4");
    fs::create_dir_all(&no_name).unwrap();
    fs::write(no_name.join("temp1_input"), "42000\n").unwrap();
    let bidi_name = root.join("hwmon5");
    fs::create_dir_all(&bidi_name).unwrap();
    fs::write(bidi_name.join("name"), "\u{202E}\u{2066}\x07\n").unwrap();
    fs::write(bidi_name.join("temp1_input"), "42000\n").unwrap();

    let readings = probe_all_hwmon_sensors_in(&root);
    let summary: Vec<(&str, &str, Option<u32>, SensorCategory)> = readings
        .iter()
        .map(|r| (r.chip_name.as_str(), r.label.as_str(), r.fan_rpm, r.category))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("k10temp", "Fan 3", Some(1), SensorCategory::Cpu),
            ("k10temp", "temp2", None, SensorCategory::Cpu),
            ("k10temp", "temp3", None, SensorCategory::Cpu),
            ("k10temp", "temp4", None, SensorCategory::Cpu),
            ("i915", "temp1", None, SensorCategory::Gpu),
            ("drivetemp", "Composite", None, SensorCategory::Storage),
        ]
    );
    assert!((readings[1].temp_c.unwrap() - (-39.9)).abs() < 0.01);
    assert!((readings[2].temp_c.unwrap() - 0.0).abs() < 0.01);
    assert!((readings[3].temp_c.unwrap() - 149.9).abs() < 0.01);
    assert!((readings[4].temp_c.unwrap() - 61.25).abs() < 0.01);
    assert!((readings[5].temp_c.unwrap() - 38.5).abs() < 0.01);
}

#[test]
fn usb_hex_inventory_rejects_injection() {
    assert_eq!(validate_usb_hex_id(" 0xAbC1 ", "vid").unwrap(), "abc1");
    assert_eq!(validate_usb_hex_id("0X00fF", "pid").unwrap(), "00ff");
    for bad in [
        "", "1", "12", "123", "12345", "0x0x1234", "-123", "123g", "12 34",
        "1234\", RUN+=\"/bin/sh\"", "1234\nACTION==\"add\"", "$(id)", "1234\0", "ab\u{202E}cd",
    ] {
        assert!(validate_usb_hex_id(bad, "vid").is_err(), "must reject {bad:?}");
    }
}
