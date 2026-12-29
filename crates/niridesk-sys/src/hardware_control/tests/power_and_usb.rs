//! Unit tests for `hardware_control` covering USB autosuspend probing/udev rendering,
//! battery charge thresholds, logind power actions, ZRAM config, and maintenance units.

use std::fs;

use super::super::*;
use super::unique_tmp_dir;
use crate::system_ops::{validate_ini_or_conf_text, write_staged_polkit_file};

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
    let zram_rendered =
        niridesk_config::zram::patch_dropin("", "min(ram / 2, 16384)", "zstd").unwrap();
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
    // The next-boot config above is zstd. A missing or different sysfs
    // algorithm must never be filled in from that future configuration.
    assert_eq!(
        super::super::power_probe::probe_zram0_runtime_in(&zram0_sys),
        (Some(17_179_869_184), None)
    );
    fs::write(zram0_sys.join("comp_algorithm"), "zstd [lz4]\n").unwrap();
    assert_eq!(
        super::super::power_probe::probe_zram0_runtime_in(&zram0_sys),
        (Some(17_179_869_184), Some("lz4".to_owned()))
    );
    assert!(status.oomd_active);
    assert!(status.fstrim_timer_active);

    // Battery threshold clamping & validation
    let bat_conf =
        render_battery_threshold_tmpfiles_conf("BAT0", "charge_control_end_threshold", 30).unwrap();
    assert!(
        bat_conf
            .contains("w- /sys/class/power_supply/BAT0/charge_control_end_threshold - - - - 50")
    );
    assert!(
        render_battery_threshold_tmpfiles_conf("../BAT0", "charge_control_end_threshold", 80)
            .is_err()
    );

    // ZRAM validation rejects arbitrary shell/code and unsupported algos
    assert!(niridesk_config::zram::patch_dropin("", "16384", "lz4").is_ok());
    assert!(niridesk_config::zram::patch_dropin("", "ram / 2", "lzo-rle").is_ok());
    assert!(niridesk_config::zram::patch_dropin("", "16384; rm -rf /", "zstd").is_err());
    assert!(niridesk_config::zram::patch_dropin("", "128", "zstd").is_err());
    assert!(niridesk_config::zram::patch_dropin("", "ram / 2", "gzip").is_err());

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

    // Staged Polkit arg builders for logind and battery thresholds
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

    assert_eq!(
        ZRAM_GENERATOR_DROPIN_PATH,
        niridesk_config::zram::DROPIN_PATH
    );
    for script in [&logind_args[2], &bat_args[2]] {
        assert!(
            script.starts_with("umask 077;"),
            "missing umask 077: {script}"
        );
        assert!(
            script.contains("[ -L \"$2\" ]"),
            "missing symlink guard: {script}"
        );
        assert!(script.contains("if [ -n \"$orig\" ]; then rm -f -- \"$orig\"; fi;"));
    }
    let zram_bidi_err = niridesk_config::zram::patch_dropin("", "ram\u{202E}/2", "zstd")
        .unwrap_err()
        .to_string();
    assert!(!zram_bidi_err.contains('\u{202E}'));
    assert!(zram_bidi_err.contains("control/bidi"));
    let bat_err = validate_battery_name("BAT\u{202E}\x07")
        .unwrap_err()
        .to_string();
    assert!(!bat_err.contains('\u{202E}') && !bat_err.contains('\x07'));
    let unit_err = build_maintenance_unit_polkit_args("evil\u{202E}\x07.service", true)
        .unwrap_err()
        .to_string();
    assert!(!unit_err.contains('\u{202E}') && !unit_err.contains('\x07'));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn zram_logind_battery_and_maintenance_edge_cases() {
    for action in PowerKeyAction::ALL {
        assert_eq!(
            PowerKeyAction::from_logind_value(action.as_logind_value()),
            Some(action)
        );
        assert!(!action.label(true).is_empty() && !action.label(false).is_empty());
    }
    assert_eq!(
        PowerKeyAction::from_logind_value("  SuSpEnD \t"),
        Some(PowerKeyAction::Suspend)
    );
    for bad in [
        "",
        "reboot",
        "poweroff\nExecStart=/bin/sh",
        "ignore\u{202E}",
    ] {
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
    let dropin_rendered =
        render_logind_power_dropin(PowerKeyAction::Lock, PowerKeyAction::Hibernate);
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
    fs::write(
        zram_sys.join("disksize"),
        format!("{}\n", 8 * 1024 * 1024_u64),
    )
    .unwrap();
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
    for bad_bat in [
        "",
        "-BAT0",
        "BAT..0",
        "BAT/0",
        "BAT 0",
        "BAT0\nevil",
        "BAT0;id",
        over_bat_name.as_str(),
    ] {
        assert!(
            validate_battery_name(bad_bat).is_err(),
            "must reject {bad_bat:?}"
        );
    }
    let min_bat =
        render_battery_threshold_tmpfiles_conf("CMB0", "charge_stop_threshold", 0).unwrap();
    assert!(min_bat.contains("w- /sys/class/power_supply/CMB0/charge_stop_threshold - - - - 50"));
    let max_bat =
        render_battery_threshold_tmpfiles_conf("BAT0", "charge_control_end_threshold", u8::MAX)
            .unwrap();
    assert!(
        max_bat
            .contains("w- /sys/class/power_supply/BAT0/charge_control_end_threshold - - - - 100")
    );
    let attr_err =
        render_battery_threshold_tmpfiles_conf("BAT0", "charge_start\u{202E}_threshold", 80)
            .unwrap_err()
            .to_string();
    assert!(!attr_err.contains('\u{202E}'));

    for ok_expr in [
        "256",
        "262144",
        " 4096 ",
        "ram",
        "ram * 2",
        "max(min(ram, 8192), 4096)",
    ] {
        let out = niridesk_config::zram::patch_dropin("", ok_expr, " zstd ").unwrap();
        validate_ini_or_conf_text(&out).unwrap();
    }
    let long_zram = "ram+1".repeat(13);
    for bad_expr in [
        "",
        "   ",
        "0",
        "255",
        "262145",
        "999999999",
        "min(4096, 8192)",
        "min(ram / 2, 8192",
        "ram / 2)",
        ")ram(",
        "foo(ram)",
        "ram / cpu",
        "ram_1",
        "1.5 * ram",
        "ram\nExec=sh",
        "ram$(id)",
        "ram`id`",
        "ram\0",
        long_zram.as_str(),
    ] {
        assert!(
            niridesk_config::zram::patch_dropin("", bad_expr, "zstd").is_err(),
            "must reject {bad_expr:?}"
        );
    }
    let algo_err = niridesk_config::zram::patch_dropin("", "ram / 2", "zstd\u{202E}")
        .unwrap_err()
        .to_string();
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
    for bad_unit in [
        "",
        "sshd.service",
        "systemd-logind.service",
        "fstrim.timer\nevil",
        "../fstrim.timer",
    ] {
        assert!(
            build_maintenance_unit_polkit_args(bad_unit, true).is_err(),
            "must reject {bad_unit:?}"
        );
    }
    let _ = fs::remove_dir_all(&tmp);
}
