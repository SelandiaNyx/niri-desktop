//! Unit tests for `hardware_control` (mocked `hwmon`, USB autosuspend, battery/logind/ZRAM probes,
//! validators, Polkit argv builders, and read-only live host sanity checks).

use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;
use crate::system_ops::{validate_ini_or_conf_text, write_staged_polkit_file};

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let p = env::temp_dir().join(format!("niridesk-hw-{tag}-{}-{nanos}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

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
fn usb_peripheral_probe_skips_root_hubs_and_renders_validated_udev_rules() {
    let tmp = unique_tmp_dir("usb");
    let usb_root = tmp.join("usb");
    let rules_path = tmp.join("66-niridesk-usb-no-autosuspend.rules");
    fs::create_dir_all(&usb_root).unwrap();

    // Root hub & interface node must be skipped
    let hub = usb_root.join("usb1");
    fs::create_dir_all(hub.join("power")).unwrap();
    fs::write(hub.join("idVendor"), "1d6b\n").unwrap();
    fs::write(hub.join("idProduct"), "0002\n").unwrap();
    fs::write(hub.join("product"), "xHCI Host Controller\n").unwrap();

    let iface = usb_root.join("3-4:1.0");
    fs::create_dir_all(&iface).unwrap();

    // Real USB mouse (no manufacturer file, locked on, persisted rule)
    let mouse = usb_root.join("3-4");
    fs::create_dir_all(mouse.join("power")).unwrap();
    fs::write(mouse.join("idVendor"), "1532\n").unwrap();
    fs::write(mouse.join("idProduct"), "00C4\n").unwrap();
    fs::write(mouse.join("product"), "Razer DeathAdder V3 HyperSpeed\n").unwrap();
    fs::write(mouse.join("speed"), "12\n").unwrap();
    fs::write(mouse.join("power/control"), "on\n").unwrap();

    // Real USB DAC (auto, not persisted)
    let dac = usb_root.join("3-9");
    fs::create_dir_all(dac.join("power")).unwrap();
    fs::write(dac.join("idVendor"), "20b1\n").unwrap();
    fs::write(dac.join("idProduct"), "3008\n").unwrap();
    fs::write(dac.join("manufacturer"), "XMOS\n").unwrap();
    fs::write(dac.join("product"), "USB Audio 2.0\n").unwrap();
    fs::write(dac.join("speed"), "480\n").unwrap();
    fs::write(dac.join("power/control"), "auto\n").unwrap();

    let rules_text = render_usb_no_autosuspend_rules(&[
        ("1532".into(), "00C4".into()),
        ("bad!".into(), "1234".into()),
        ("1532".into(), "00c4".into()),
    ]);
    assert!(rules_text.contains(
        "ACTION==\"add|change\", SUBSYSTEM==\"usb\", ATTR{idVendor}==\"1532\", ATTR{idProduct}==\"00c4\", ATTR{power/control}=\"on\", ATTR{power/autosuspend}=\"-1\"\n"
    ));
    assert!(!rules_text.contains("bad!"));
    validate_ini_or_conf_text(&rules_text).unwrap();
    fs::write(&rules_path, &rules_text).unwrap();

    let list = probe_usb_peripherals_in(&usb_root, &rules_path);
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].sysfs_id, "3-4");
    assert_eq!(list[0].vendor_id, "1532");
    assert_eq!(list[0].product_id, "00c4");
    assert!(list[0].autosuspend_locked_on);
    assert!(list[0].persisted_udev_rule);

    assert_eq!(list[1].sysfs_id, "3-9");
    assert_eq!(list[1].manufacturer, "XMOS");
    assert!(!list[1].autosuspend_locked_on);
    assert!(!list[1].persisted_udev_rule);

    assert!(validate_usb_hex_id("1532", "vid").is_ok());
    assert!(validate_usb_hex_id("153Z", "vid").is_err());
    assert!(validate_usb_hex_id("153", "vid").is_err());

    let staged = write_staged_polkit_file(rules_text.as_bytes()).unwrap();
    let polkit_on =
        build_usb_autosuspend_polkit_args(&staged.file_path, "20B1", "3008", true).unwrap();
    assert_eq!(polkit_on[4], staged.file_path.to_string_lossy());
    assert_eq!(polkit_on[5], USB_NO_AUTOSUSPEND_RULES_PATH);
    assert_eq!(polkit_on[6], "20b1");
    assert_eq!(polkit_on[7], "3008");
    assert!(polkit_on[2].starts_with("umask 077;"));
    assert!(polkit_on[2].contains("[ -L \"$2\" ]"));
    let polkit_off =
        build_usb_autosuspend_polkit_args(&staged.file_path, "20B1", "3008", false).unwrap();
    assert!(polkit_off[2].starts_with("umask 077;"));
    assert!(polkit_off[2].contains("[ -L \"$2\" ]"));
    assert!(polkit_off[2].contains("[ ! -L \"$d/idVendor\" ]"));
    assert!(polkit_off[2].contains("printf \"auto\""));
    assert_eq!(polkit_off[6], "20b1");
    assert!(validate_usb_hex_id("0x0X1234", "vid").is_err());
    let usb_err = validate_usb_hex_id("ab\u{202E}\x07", "vid")
        .unwrap_err()
        .to_string();
    assert!(!usb_err.contains('\u{202E}') && !usb_err.contains('\x07'));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn battery_logind_zram_and_maintenance_units_probe_render_and_validate() {
    let tmp = unique_tmp_dir("power");
    let ps = tmp.join("power_supply");
    let bat = ps.join("BAT0");
    fs::create_dir_all(&bat).unwrap();
    fs::write(bat.join("type"), "Battery\n").unwrap();
    fs::write(bat.join("capacity"), "78\n").unwrap();
    fs::write(bat.join("status"), "Not charging\n").unwrap();
    fs::write(bat.join("charge_control_end_threshold"), "80\n").unwrap();

    // Wireless mouse HID battery must not shadow primary BAT0
    let hid_bat = ps.join("hidpp_battery_0");
    fs::create_dir_all(&hid_bat).unwrap();
    fs::write(hid_bat.join("type"), "Battery\n").unwrap();
    fs::write(hid_bat.join("scope"), "Device\n").unwrap();
    fs::write(hid_bat.join("capacity"), "45\n").unwrap();

    let logind_conf = tmp.join("logind.conf");
    let logind_d = tmp.join("logind.conf.d");
    fs::create_dir_all(&logind_d).unwrap();
    fs::write(&logind_conf, "[Login]\n#HandlePowerKey=poweroff\n").unwrap();
    fs::write(
        logind_d.join("50-niridesk-power.conf"),
        render_logind_power_dropin(PowerKeyAction::Lock, PowerKeyAction::Ignore),
    )
    .unwrap();

    let zram_conf = tmp.join("zram-generator.conf");
    let zram_rendered = render_zram_generator_conf("min(ram / 2, 16384)", "zstd").unwrap();
    validate_ini_or_conf_text(&zram_rendered).unwrap();
    fs::write(&zram_conf, &zram_rendered).unwrap();

    let swaps = tmp.join("swaps");
    fs::write(
        &swaps,
        "Filename\tType\tSize\tUsed\tPriority\n/dev/zram0 partition 16777212 0 100\n",
    )
    .unwrap();
    let zram0_sys = tmp.join("zram0");
    fs::create_dir_all(&zram0_sys).unwrap();
    fs::write(zram0_sys.join("disksize"), "17179869184\n").unwrap();

    let status = probe_power_hardware_status_in(
        &PowerProbePaths {
            power_supply_root: &ps,
            logind_conf_path: &logind_conf,
            logind_dropin_dir: &logind_d,
            zram_conf_path: &zram_conf,
            proc_swaps_path: &swaps,
            zram0_sysfs_dir: &zram0_sys,
        },
        true,
        true,
    );
    assert_eq!(status.battery_name.as_deref(), Some("BAT0"));
    assert_eq!(status.battery_percent, Some(78));
    assert_eq!(status.battery_status.as_deref(), Some("Not charging"));
    assert!(status.charge_threshold_supported);
    assert_eq!(status.charge_threshold_end, Some(80));
    assert_eq!(status.handle_power_key, PowerKeyAction::Lock);
    assert_eq!(status.handle_lid_switch, PowerKeyAction::Ignore);
    assert_eq!(status.zram_size_expr, "min(ram / 2, 16384)");
    assert_eq!(status.zram_algo, "zstd");
    assert!(status.zram_active);
    assert!(status.oomd_active);
    assert!(status.fstrim_timer_active);

    // Battery threshold clamping & validation
    let bat_conf =
        render_battery_threshold_tmpfiles_conf("BAT0", "charge_control_end_threshold", 30)
            .unwrap();
    assert!(
        bat_conf.contains("w- /sys/class/power_supply/BAT0/charge_control_end_threshold - - - - 50")
    );
    assert!(
        render_battery_threshold_tmpfiles_conf("../BAT0", "charge_control_end_threshold", 80)
            .is_err()
    );

    // ZRAM validation rejects arbitrary shell/code and unsupported algos
    assert!(render_zram_generator_conf("16384", "lz4").is_ok());
    assert!(render_zram_generator_conf("ram / 2", "lzo-rle").is_ok());
    assert!(render_zram_generator_conf("16384; rm -rf /", "zstd").is_err());
    assert!(render_zram_generator_conf("128", "zstd").is_err());
    assert!(render_zram_generator_conf("ram / 2", "gzip").is_err());

    // Maintenance unit allowlist check
    assert_eq!(
        build_maintenance_unit_polkit_args("systemd-oomd.service", true).unwrap(),
        vec!["systemctl", "enable", "--now", "systemd-oomd.service"]
    );
    assert_eq!(
        build_maintenance_unit_polkit_args("fstrim.timer", false).unwrap(),
        vec!["systemctl", "disable", "--now", "fstrim.timer"]
    );
    assert!(build_maintenance_unit_polkit_args("dbus.service", false).is_err());

    // Staged Polkit arg builders for logind, battery threshold, and ZRAM
    let staged_logind = write_staged_polkit_file(
        render_logind_power_dropin(PowerKeyAction::Poweroff, PowerKeyAction::Suspend).as_bytes(),
    )
    .unwrap();
    let logind_args = build_logind_power_polkit_args(&staged_logind.file_path).unwrap();
    assert_eq!(
        logind_args.last().map(String::as_str),
        Some(LOGIND_POWER_DROPIN_PATH)
    );

    let staged_bat = write_staged_polkit_file(bat_conf.as_bytes()).unwrap();
    let bat_args = build_battery_threshold_polkit_args(&staged_bat.file_path).unwrap();
    assert_eq!(
        bat_args.last().map(String::as_str),
        Some(BATTERY_THRESHOLD_TMPFILES_PATH)
    );

    let staged_zram = write_staged_polkit_file(zram_rendered.as_bytes()).unwrap();
    let zram_args = build_zram_polkit_args(&staged_zram.file_path).unwrap();
    assert_eq!(
        zram_args.last().map(String::as_str),
        Some(ZRAM_GENERATOR_DROPIN_PATH)
    );
    assert!(
        zram_args[2].contains("systemctl restart systemd-zram-setup@zram0.service")
            && !zram_args[2].contains("restart systemd-zram-setup@zram0.service || true"),
        "zram reload errors must propagate with rollback"
    );
    for script in [&logind_args[2], &bat_args[2], &zram_args[2]] {
        assert!(script.starts_with("umask 077;"), "missing umask 077: {script}");
        assert!(script.contains("[ -L \"$2\" ]"), "missing symlink guard: {script}");
        assert!(script.contains("if [ -n \"$orig\" ]; then rm -f -- \"$orig\"; fi;"));
    }
    let zram_bidi_err = render_zram_generator_conf("ram\u{202E}/2", "zstd")
        .unwrap_err()
        .to_string();
    assert!(!zram_bidi_err.contains('\u{202E}'));
    assert!(zram_bidi_err.contains("control/bidi"));
    let bat_err = validate_battery_name("BAT\u{202E}\x07").unwrap_err().to_string();
    assert!(!bat_err.contains('\u{202E}') && !bat_err.contains('\x07'));
    let unit_err = build_maintenance_unit_polkit_args("evil\u{202E}\x07.service", true)
        .unwrap_err()
        .to_string();
    assert!(!unit_err.contains('\u{202E}') && !unit_err.contains('\x07'));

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

#[test]
fn zram_logind_battery_and_maintenance_edge_cases() {
    for action in PowerKeyAction::ALL {
        assert_eq!(PowerKeyAction::from_logind_value(action.as_logind_value()), Some(action));
        assert!(!action.label(true).is_empty() && !action.label(false).is_empty());
    }
    assert_eq!(PowerKeyAction::from_logind_value("  SuSpEnD \t"), Some(PowerKeyAction::Suspend));
    for bad in ["", "reboot", "poweroff\nExecStart=/bin/sh", "ignore\u{202E}"] {
        assert_eq!(PowerKeyAction::from_logind_value(bad), None, "{bad:?}");
    }

    let tmp = unique_tmp_dir("power-edge");
    let logind_conf = tmp.join("logind.conf");
    let logind_d = tmp.join("logind.conf.d");
    fs::create_dir_all(&logind_d).unwrap();
    fs::write(
        &logind_conf,
        "[Sleep]\nHandlePowerKey=ignore\n[Login]\nHandlePowerKey=poweroff ; inline\nHandleLidSwitch=suspend\n",
    )
    .unwrap();
    let dropin_rendered = render_logind_power_dropin(PowerKeyAction::Lock, PowerKeyAction::Hibernate);
    validate_ini_or_conf_text(&dropin_rendered).unwrap();
    fs::write(logind_d.join("50-niridesk-power.conf"), &dropin_rendered).unwrap();
    // Invalid later drop-in must not clobber valid setting; inline comment still parses.
    fs::write(
        logind_d.join("99-override.conf"),
        "[Login]\nHandlePowerKey=bogus\nHandleLidSwitch=ignore # keep comment\n[Other]\nHandlePowerKey=poweroff\n",
    )
    .unwrap();

    // Battery priority (BAT* before ACPI_BAT), Device-scoped BAT_MOUSE skipped, clamping, charge_stop_threshold.
    let ps = tmp.join("ps");
    let acpi = ps.join("ACPI_BAT");
    fs::create_dir_all(&acpi).unwrap();
    fs::write(acpi.join("type"), "Battery\n").unwrap();
    fs::write(acpi.join("capacity"), "50\n").unwrap();
    let bat_mouse = ps.join("BAT_MOUSE");
    fs::create_dir_all(&bat_mouse).unwrap();
    fs::write(bat_mouse.join("type"), "Battery\n").unwrap();
    fs::write(bat_mouse.join("scope"), "Device\n").unwrap();
    let bat1 = ps.join("BAT1");
    fs::create_dir_all(&bat1).unwrap();
    fs::write(bat1.join("type"), "Battery\n").unwrap();
    fs::write(bat1.join("capacity"), "127\n").unwrap();
    fs::write(bat1.join("charge_stop_threshold"), "115\n").unwrap();

    let zram_sys = tmp.join("zram0");
    fs::create_dir_all(&zram_sys).unwrap();
    fs::write(zram_sys.join("disksize"), format!("{}\n", 8 * 1024 * 1024_u64)).unwrap();
    fs::write(zram_sys.join("comp_algorithm"), "lzo [lz4] zstd\n").unwrap();

    let status = probe_power_hardware_status_in(
        &PowerProbePaths {
            power_supply_root: &ps,
            logind_conf_path: &logind_conf,
            logind_dropin_dir: &logind_d,
            zram_conf_path: &tmp.join("no-zram.conf"),
            proc_swaps_path: &tmp.join("no-swaps"),
            zram0_sysfs_dir: &zram_sys,
        },
        false,
        false,
    );
    assert_eq!(status.battery_name.as_deref(), Some("BAT1"));
    assert_eq!(status.battery_percent, Some(100));
    assert!(status.charge_threshold_supported);
    assert_eq!(status.charge_threshold_end, Some(100));
    assert_eq!(status.handle_power_key, PowerKeyAction::Lock);
    assert_eq!(status.handle_lid_switch, PowerKeyAction::Ignore);
    assert!(status.zram_active);
    assert_eq!(status.zram_size_expr, "8");
    assert_eq!(status.zram_algo, "lz4");

    // ZRAM active via /proc/swaps even when disksize is 0.
    let swaps = tmp.join("swaps");
    fs::write(&swaps, "Filename\tType\n/dev/zram0 partition 1024\n").unwrap();
    let zram_zero = tmp.join("zram0-zero");
    fs::create_dir_all(&zram_zero).unwrap();
    fs::write(zram_zero.join("disksize"), "0\n").unwrap();
    let swap_only = probe_power_hardware_status_in(
        &PowerProbePaths {
            power_supply_root: &tmp.join("no-ps"),
            logind_conf_path: &tmp.join("no-logind"),
            logind_dropin_dir: &tmp.join("no-logind.d"),
            zram_conf_path: &tmp.join("no-zram.conf"),
            proc_swaps_path: &swaps,
            zram0_sysfs_dir: &zram_zero,
        },
        false,
        false,
    );
    assert!(swap_only.zram_active);
    assert_eq!(swap_only.zram_algo, "zstd");
    assert_eq!(swap_only.zram_size_expr, "");

    let max_bat_name = "a".repeat(32);
    for valid_bat in ["BAT0", "CMB0", "BATT", "sbs-20-000b", max_bat_name.as_str()] {
        assert_eq!(validate_battery_name(valid_bat).unwrap(), valid_bat);
    }
    let over_bat_name = "B".repeat(33);
    for bad_bat in ["", "-BAT0", "BAT..0", "BAT/0", "BAT 0", "BAT0\nevil", "BAT0;id", over_bat_name.as_str()] {
        assert!(validate_battery_name(bad_bat).is_err(), "must reject {bad_bat:?}");
    }
    let min_bat = render_battery_threshold_tmpfiles_conf("CMB0", "charge_stop_threshold", 0).unwrap();
    assert!(min_bat.contains("w- /sys/class/power_supply/CMB0/charge_stop_threshold - - - - 50"));
    let max_bat = render_battery_threshold_tmpfiles_conf("BAT0", "charge_control_end_threshold", u8::MAX).unwrap();
    assert!(max_bat.contains("w- /sys/class/power_supply/BAT0/charge_control_end_threshold - - - - 100"));
    let attr_err = render_battery_threshold_tmpfiles_conf("BAT0", "charge_start\u{202E}_threshold", 80)
        .unwrap_err()
        .to_string();
    assert!(!attr_err.contains('\u{202E}'));

    for ok_expr in ["256", "262144", " 4096 ", "ram", "ram * 2", "max(min(ram, 8192), 4096)"] {
        let out = render_zram_generator_conf(ok_expr, " zstd ").unwrap();
        validate_ini_or_conf_text(&out).unwrap();
    }
    let long_zram = "ram+1".repeat(13);
    for bad_expr in [
        "", "   ", "0", "255", "262145", "999999999", "min(4096, 8192)", "min(ram / 2, 8192",
        "ram / 2)", ")ram(", "foo(ram)", "ram / cpu", "ram_1", "1.5 * ram", "ram\nExec=sh",
        "ram$(id)", "ram`id`", "ram\0", long_zram.as_str(),
    ] {
        assert!(render_zram_generator_conf(bad_expr, "zstd").is_err(), "must reject {bad_expr:?}");
    }
    let algo_err = render_zram_generator_conf("ram / 2", "zstd\u{202E}").unwrap_err().to_string();
    assert!(!algo_err.contains('\u{202E}'));

    for unit in ALLOWED_MAINTENANCE_UNITS {
        assert_eq!(
            build_maintenance_unit_polkit_args(&format!(" {unit} "), true).unwrap(),
            vec!["systemctl", "enable", "--now", *unit]
        );
        assert_eq!(
            build_maintenance_unit_polkit_args(unit, false).unwrap(),
            vec!["systemctl", "disable", "--now", *unit]
        );
    }
    for bad_unit in ["", "sshd.service", "systemd-logind.service", "fstrim.timer\nevil", "../fstrim.timer"] {
        assert!(build_maintenance_unit_polkit_args(bad_unit, true).is_err(), "must reject {bad_unit:?}");
    }
    let _ = fs::remove_dir_all(&tmp);
}
