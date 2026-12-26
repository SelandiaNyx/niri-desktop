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
