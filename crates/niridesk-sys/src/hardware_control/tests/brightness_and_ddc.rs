//! Unit tests for `hardware_control` covering `hwmon` sensor classification/probing,
//! input sanitization & bounds checking, read-only live host sanity checks, and USB edge cases.

use std::fs;

use super::super::*;
use super::unique_tmp_dir;
use crate::system_ops::{validate_ini_or_conf_text, write_staged_polkit_file};

#[test]
fn probes_hwmon_matrix_filtering_invalid_temps_zero_fans_and_suspended_devices() {
    let tmp = unique_tmp_dir("hwmon");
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

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn hwmon_and_power_probes_sanitize_bidi_and_bound_extreme_numbers() {
    let tmp = unique_tmp_dir("sanitize-bounds");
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

    let ps = tmp.join("ps");
    let bat = ps.join("BAT0");
    fs::create_dir_all(&bat).unwrap();
    fs::write(bat.join("type"), "Battery\n").unwrap();
    fs::write(bat.join("status"), "Char\u{202E}\x07ging\n").unwrap();
    let zram_sys = tmp.join("zram0");
    fs::create_dir_all(&zram_sys).unwrap();
    fs::write(zram_sys.join("disksize"), "1048576\n").unwrap();
    fs::write(zram_sys.join("comp_algorithm"), "[bad\u{202E}algo] zstd\n").unwrap();
    let status = probe_power_hardware_status_in(
        &PowerProbePaths {
            power_supply_root: &ps,
            logind_conf_path: &tmp.join("no_logind"),
            logind_dropin_dir: &tmp.join("no_logind_d"),
            zram_conf_path: &tmp.join("no_zram_conf"),
            proc_swaps_path: &tmp.join("no_swaps"),
            zram0_sysfs_dir: &zram_sys,
        },
        false,
        false,
    );
    assert_eq!(status.battery_status.as_deref(), Some("Charging"));
    assert_eq!(status.zram_algo, "zstd");

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn probes_live_host_hwmon_usb_and_power_readonly() {
    let sensors = probe_all_hwmon_sensors();
    for s in &sensors {
        assert!(!s.chip_name.is_empty());
        if let Some(t) = s.temp_c {
            assert!(t > -40.0 && t < 150.0);
        }
        if let Some(rpm) = s.fan_rpm {
            assert!(rpm > 0);
        }
    }

    let usbs = probe_usb_peripherals();
    for u in &usbs {
        assert_eq!(u.vendor_id.len(), 4);
        assert_eq!(u.product_id.len(), 4);
    }

    let power = probe_power_hardware_status();
    assert!(!power.handle_power_key.as_logind_value().is_empty());
    assert!(!power.handle_lid_switch.as_logind_value().is_empty());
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

    let missing_tmp = unique_tmp_dir("hwmon-empty");
    assert!(probe_all_hwmon_sensors_in(&missing_tmp.join("missing")).is_empty());
    let _ = fs::remove_dir_all(&missing_tmp);

    let tmp = unique_tmp_dir("hwmon-sentinels");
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
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn usb_autosuspend_rules_reject_injection_roundtrip_and_probe_fallbacks() {
    assert_eq!(validate_usb_hex_id(" 0xAbC1 ", "vid").unwrap(), "abc1");
    assert_eq!(validate_usb_hex_id("0X00fF", "pid").unwrap(), "00ff");
    for bad in [
        "", "1", "12", "123", "12345", "0x0x1234", "-123", "123g", "12 34",
        "1234\", RUN+=\"/bin/sh\"", "1234\nACTION==\"add\"", "$(id)", "1234\0", "ab\u{202E}cd",
    ] {
        assert!(validate_usb_hex_id(bad, "vid").is_err(), "must reject {bad:?}");
    }

    let empty_rules = render_usb_no_autosuspend_rules(&[]);
    assert_eq!(empty_rules.lines().filter(|l| l.starts_with("ACTION==")).count(), 0);
    validate_ini_or_conf_text(&empty_rules).unwrap();

    // Mixed valid/duplicate/out-of-order/malicious pairs: only normalized valid pairs survive, sorted.
    let rendered = render_usb_no_autosuspend_rules(&[
        ("20B1".into(), "3008".into()),
        ("0x046D".into(), "C52B".into()),
        ("046d".into(), "c52b".into()),
        ("1234\", RUN+=\"/bin/sh\"".into(), "0001".into()),
        ("1234".into(), "0001\nACTION==\"add\"".into()),
        ("0x0X1234".into(), "0001".into()),
        ("ab\u{202E}cd".into(), "0001".into()),
    ]);
    let action_lines: Vec<&str> = rendered.lines().filter(|l| l.starts_with("ACTION==")).collect();
    assert_eq!(action_lines.len(), 2);
    assert!(action_lines[0].contains("ATTR{idVendor}==\"046d\", ATTR{idProduct}==\"c52b\""));
    assert!(action_lines[1].contains("ATTR{idVendor}==\"20b1\", ATTR{idProduct}==\"3008\""));
    assert!(!rendered.contains("RUN+="));
    validate_ini_or_conf_text(&rendered).unwrap();

    let mut parsed = parse_usb_no_autosuspend_rules(&rendered);
    assert_eq!(parsed.len(), 2);
    assert!(parsed.contains(&("046d".into(), "c52b".into())));
    assert!(parsed.contains(&("20b1".into(), "3008".into())));

    let mixed_rules = "\
# comment
SUBSYSTEM==\"hidraw\", ATTR{idVendor}==\"1111\", ATTR{idProduct}==\"2222\", ATTR{power/control}=\"on\"
SUBSYSTEM==\"usb\", ATTR{idVendor}==\"1111\", ATTR{idProduct}==\"2222\", ATTR{power/control}=\"auto\"
SUBSYSTEM==\"usb\", ATTR{idVendor}==\"1111\", ATTR{power/control}=\"on\"
SUBSYSTEM==\"usb\", ATTR{idVendor}==\"zzzz\", ATTR{idProduct}==\"2222\", ATTR{power/control}=\"on\"
SUBSYSTEM==\"usb\", ATTR{idVendor}=\"04F2\", ATTR{idProduct}=\"B604\", ATTR{power/control}==\"on\"
";
    parsed = parse_usb_no_autosuspend_rules(mixed_rules);
    assert_eq!(parsed.len(), 1);
    assert!(parsed.contains(&("04f2".into(), "b604".into())));

    // Probe edge cases: non-1d6b Linux hub, invalid IDs, missing/Bidi product, missing power/control.
    let tmp = unique_tmp_dir("usb-edge");
    assert!(probe_usb_peripherals_in(&tmp.join("missing"), &tmp.join("no.rules")).is_empty());
    let usb_root = tmp.join("usb");
    fs::create_dir_all(&usb_root).unwrap();

    let linux_hub = usb_root.join("1-1");
    fs::create_dir_all(&linux_hub).unwrap();
    fs::write(linux_hub.join("idVendor"), "0000\n").unwrap();
    fs::write(linux_hub.join("idProduct"), "0001\n").unwrap();
    fs::write(linux_hub.join("manufacturer"), "Linux 6.12 xhci-hcd\n").unwrap();
    fs::write(linux_hub.join("product"), "xHCI Root Hub\n").unwrap();

    let bad_vid = usb_root.join("1-2");
    fs::create_dir_all(&bad_vid).unwrap();
    fs::write(bad_vid.join("idVendor"), "nothex\n").unwrap();
    fs::write(bad_vid.join("idProduct"), "1234\n").unwrap();

    let no_meta = usb_root.join("1-3");
    fs::create_dir_all(&no_meta).unwrap();
    fs::write(no_meta.join("idVendor"), "0BDA\n").unwrap();
    fs::write(no_meta.join("idProduct"), "8153\n").unwrap();

    let bidi_dev = usb_root.join("1-4");
    fs::create_dir_all(bidi_dev.join("power")).unwrap();
    for (file, val) in [
        ("idVendor", "1234\n"), ("idProduct", "5678\n"),
        ("manufacturer", "Ac\u{202E}\x07me\n"), ("product", "\u{202E}\x07\n"),
        ("speed", "480\u{2066}\n"), ("power/control", "on\u{202E}\n"),
    ] {
        fs::write(bidi_dev.join(file), val).unwrap();
    }

    let list = probe_usb_peripherals_in(&usb_root, &tmp.join("missing.rules"));
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].product_name, "USB 0bda:8153");
    assert_eq!(list[0].power_control, "unknown");
    assert!(!list[0].autosuspend_locked_on && !list[0].persisted_udev_rule);
    assert_eq!(list[1].manufacturer, "Acme");
    assert_eq!(list[1].product_name, "USB 1234:5678");
    assert_eq!(list[1].speed_mbps, "480");
    assert_eq!(list[1].power_control, "on");
    // Raw `power/control` had trailing Bidi char so exact equality with "on" is false.
    assert!(!list[1].autosuspend_locked_on);

    assert!(build_usb_autosuspend_polkit_args(&tmp.join("missing.rules"), "1234", "5678", true).is_err());
    let staged = write_staged_polkit_file(rendered.as_bytes()).unwrap();
    assert!(build_usb_autosuspend_polkit_args(&staged.file_path, "12\n34", "5678", true).is_err());
    assert!(build_usb_autosuspend_polkit_args(&staged.file_path, "1234", "zzzz", false).is_err());
    let _ = fs::remove_dir_all(&tmp);
}
