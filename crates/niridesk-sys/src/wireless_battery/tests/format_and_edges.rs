//! Unit tests for hidraw/USB scanning, BlueZ `main.conf` patching, udev rules rendering,
//! live host read-only smoke checks, and oversized config guards.

use super::super::bluetooth_batt::*;
use super::super::hidpp_razer::*;
use super::super::sysfs_power::*;
use super::super::*;
use super::unique_tmp_dir;
use crate::system_ops::{validate_ini_or_conf_text, write_staged_polkit_file};
use std::fs;
use std::os::unix::fs::PermissionsExt;

#[test]
fn scans_razer_hidraw_dedupes_interfaces_and_flags_udev_permission() {
    let tmp = unique_tmp_dir("razer-scan");
    let sysfs = tmp.join("sysfs");
    let dev = tmp.join("dev");
    fs::create_dir_all(&sysfs).unwrap();
    fs::create_dir_all(&dev).unwrap();

    let razer_desc: [u8; 94] = [
        0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01,
        0x29, 0x05, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x05, 0x81, 0x02, 0x75, 0x01,
        0x95, 0x0b, 0x81, 0x03, 0x05, 0x0c, 0x0a, 0x38, 0x02, 0x15, 0x81, 0x25, 0x7f, 0x75,
        0x08, 0x95, 0x01, 0x81, 0x06, 0x05, 0x01, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75,
        0x08, 0x95, 0x01, 0x81, 0x06, 0x09, 0x30, 0x09, 0x31, 0x16, 0x01, 0x80, 0x26, 0xff,
        0x7f, 0x75, 0x10, 0x95, 0x02, 0x81, 0x06, 0xc0, 0x06, 0x00, 0xff, 0x09, 0x02, 0x15,
        0x00, 0x25, 0x01, 0x75, 0x08, 0x95, 0x5a, 0xb1, 0x01, 0xc0,
    ];
    let mouse_only_desc: [u8; 8] = [0x05, 0x01, 0x09, 0x02, 0x75, 0x08, 0x95, 0x05];

    assert!(has_razer_90b_feature_report(&razer_desc));
    assert!(has_razer_90b_feature_report(&[
        0x75, 0x08, 0x95, 0x5a, 0xb1, 0x01,
    ]));
    assert!(!has_razer_90b_feature_report(&[0x95, 0x5a, 0xb1, 0x01]));
    assert!(!has_razer_90b_feature_report(&mouse_only_desc));

    for (name, input_idx, desc) in [
        ("hidraw7", 0, &razer_desc[..]),
        ("hidraw8", 1, &razer_desc[..]),
        ("hidraw9", 2, &mouse_only_desc[..]),
    ] {
        let d = sysfs.join(name).join("device");
        fs::create_dir_all(&d).unwrap();
        fs::write(
            d.join("uevent"),
            format!(
                "HID_ID=0003:00001532:000000C5\nHID_NAME=Razer DeathAdder V3 HyperSpeed\nHID_PHYS=usb-0000:80:14.0-4/input{input_idx}\n"
            ),
        )
        .unwrap();
        fs::write(d.join("report_descriptor"), desc).unwrap();
        let node = dev.join(name);
        fs::write(&node, b"").unwrap();
        fs::set_permissions(&node, fs::Permissions::from_mode(0o000)).unwrap();
    }

    // Candidate discovery & interface deduplication work regardless of UID.
    let candidates = scan_razer_hidraw_candidates_in(&sysfs, &dev);
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].vid_pid, "1532:00c5");
    assert_eq!(infer_razer_kind(&candidates[0].name), WirelessDeviceKind::Mouse);

    // UID 0 (with CAP_DAC_OVERRIDE) bypasses `0o000` DAC permission denial on mock files,
    // so assert `needs_udev_permission` only when running as an unprivileged user.
    // SAFETY: `libc::geteuid()` is infallible and thread-safe.
    if unsafe { libc::geteuid() } != 0 {
        let probed = probe_razer_hidraw_devices_in(&sysfs, &dev);
        assert_eq!(probed.len(), 1);
        assert_eq!(probed[0].source, WirelessBatterySource::RazerHidraw);
        assert_eq!(probed[0].percent, None);
        assert!(probed[0].needs_udev_permission);
        assert_eq!(probed[0].vid_pid.as_deref(), Some("1532:00c5"));
        assert_eq!(probed[0].kind, WirelessDeviceKind::Mouse);
    }

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn scans_unreported_wireless_usb_excluding_hubs_bt_webcams_argb_and_reported() {
    let tmp = unique_tmp_dir("usb-unreported");

    let mk_usb = |name: &str, vid: &str, pid: &str, cls: &str, iface_cls: &str, mfg: &str, prod: &str| {
        let d = tmp.join(name);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("idVendor"), format!("{vid}\n")).unwrap();
        fs::write(d.join("idProduct"), format!("{pid}\n")).unwrap();
        fs::write(d.join("bDeviceClass"), format!("{cls}\n")).unwrap();
        if !mfg.is_empty() {
            fs::write(d.join("manufacturer"), format!("{mfg}\n")).unwrap();
        }
        if !prod.is_empty() {
            fs::write(d.join("product"), format!("{prod}\n")).unwrap();
        }
        let iface = d.join(format!("{name}:1.0"));
        fs::create_dir_all(&iface).unwrap();
        fs::write(iface.join("bInterfaceClass"), format!("{iface_cls}\n")).unwrap();
    };

    mk_usb("usb1", "1d6b", "0002", "09", "09", "Linux", "xHCI Host Controller");
    mk_usb("3-14", "8087", "0036", "e0", "e0", "", "");
    mk_usb("3-13", "0cf2", "7750", "00", "03", "ENE", "MS-ARGB");
    mk_usb("3-8", "0416", "5021", "00", "03", "Maxsun", "USB_HID");
    mk_usb("3-2", "046d", "082d", "ef", "0e", "Logitech", "HD Pro Webcam C920");
    mk_usb("3-4", "1532", "00c4", "00", "03", "", "Razer DeathAdder V3 HyperSpeed");
    mk_usb("3-5", "2dc8", "5209", "00", "03", "8BitDo", "8BitDo Retro 108 Keyboard");
    mk_usb("3-9.3", "36f9", "d000", "ef", "01", "C-Media Electronics Inc.", "XIBERIA S21 MAX");
    mk_usb("3-10.2", "260d", "3002", "ff", "ff", "", "Controller");

    let reported = vec![WirelessBatteryDevice {
        id: "razer:1532:00c4".into(),
        name: "Razer DeathAdder V3 HyperSpeed".into(),
        kind: WirelessDeviceKind::Mouse,
        source: WirelessBatterySource::RazerHidraw,
        percent: Some(82),
        charging_state: WirelessChargingState::Charging,
        needs_udev_permission: false,
        dev_path: Some("/dev/hidraw7".into()),
        vid_pid: Some("1532:00c4".into()),
        mac_address: None,
    }];

    let unreported = scan_unreported_wireless_usb_in(&tmp, &reported);
    assert_eq!(unreported.len(), 3);
    assert!(unreported.iter().any(|u| {
        u.vid_pid == "2dc8:5209"
            && u.name == "8BitDo Retro 108 Keyboard"
            && u.kind == WirelessDeviceKind::Keyboard
            && u.transport_hint == "2.4GHz USB"
    }));
    assert!(unreported.iter().any(|u| {
        u.vid_pid == "36f9:d000" && u.kind == WirelessDeviceKind::Headset
    }));
    assert!(unreported.iter().any(|u| {
        u.vid_pid == "260d:3002" && u.kind == WirelessDeviceKind::Gamepad
    }));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn losslessly_patches_bluez_main_conf_experimental_and_builds_polkit_args() {
    let sample = "\
[General]
# Default adapter name
#Name = BlueZ

# Enables D-Bus experimental interfaces
# Possible values: true or false
#Experimental = false

# Enables kernel experimental features
#KernelExperimental = false

[Policy]
AutoEnable=true
";
    let enabled_conf = render_bluez_main_conf_experimental(sample, true);
    assert!(enabled_conf.contains("Experimental = true\n"));
    assert!(enabled_conf.contains("# Enables D-Bus experimental interfaces"));
    assert!(enabled_conf.contains("[Policy]\nAutoEnable=true"));
    assert!(!enabled_conf.contains("#Experimental = false"));
    validate_ini_or_conf_text(&enabled_conf).unwrap();

    let tmp = unique_tmp_dir("bluez-conf");
    let conf_path = tmp.join("main.conf");
    assert_eq!(probe_bluez_experimental_in(&conf_path), None);
    fs::write(&conf_path, sample).unwrap();
    assert_eq!(probe_bluez_experimental_in(&conf_path), Some(false));
    fs::write(&conf_path, &enabled_conf).unwrap();
    assert_eq!(probe_bluez_experimental_in(&conf_path), Some(true));

    let disabled_conf = render_bluez_main_conf_experimental(&enabled_conf, false);
    assert!(disabled_conf.contains("Experimental = false\n"));
    fs::write(&conf_path, &disabled_conf).unwrap();
    assert_eq!(probe_bluez_experimental_in(&conf_path), Some(false));

    // Missing Experimental line under [General] and decoy under [Policy] must still work.
    let no_exp_conf = "[General]\nName = Arch\n\n[Policy]\nExperimental = true\n";
    fs::write(&conf_path, no_exp_conf).unwrap();
    assert_eq!(probe_bluez_experimental_in(&conf_path), Some(false));
    let patched_no_exp = render_bluez_main_conf_experimental(no_exp_conf, true);
    assert!(patched_no_exp.contains("[General]\nName = Arch\nExperimental = true\n"));

    // Missing [General] section entirely prepends [General].
    let no_gen = "[LE]\nMinConnectionInterval=6\n";
    let patched_no_gen = render_bluez_main_conf_experimental(no_gen, true);
    assert!(patched_no_gen.starts_with("[General]\nExperimental = true\n"));

    let staged = write_staged_polkit_file(enabled_conf.as_bytes()).unwrap();
    let args = build_bluez_experimental_polkit_args(&staged.file_path).unwrap();
    assert_eq!(args[0], "/usr/bin/sh");
    assert_eq!(args[1], "-euc");
    assert!(args[2].contains("/etc/bluetooth/main.conf"));
    assert!(args[2].contains("bluetooth.service"));
    assert_eq!(args[3], "niridesk-bluez-exp");
    assert_eq!(args[4], staged.file_path.to_string_lossy());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn renders_and_validates_universal_udev_rules_and_polkit_args() {
    let rendered = render_universal_peripheral_udev_rules();
    // Verify exact Razer mouse-only interface scoping via single-device modalias
    // (ATTRS across parent+grandparent never matches; avoids keyboard/macro ip01 and raw usbfs).
    assert!(rendered.contains(
        "KERNEL==\"hidraw*\", SUBSYSTEM==\"hidraw\", SUBSYSTEMS==\"usb\", ATTRS{modalias}==\"usb:v1532p*ic03isc01ip02*\", MODE=\"0660\", TAG+=\"uaccess\""
    ));
    assert!(
        !rendered.contains("ATTR{idVendor}==\"1532\""),
        "must not expose blanket Razer usbfs access"
    );
    assert!(
        !rendered.contains("ATTRS{idVendor}==\"1532\", MODE="),
        "must not expose blanket Razer hidraw access across keyboard interfaces"
    );
    assert!(rendered.contains("ATTRS{idVendor}==\"0cf2\", ATTRS{idProduct}==\"7750\""));
    assert!(rendered.contains("ATTRS{idVendor}==\"0416\", ATTRS{idProduct}==\"5021\""));
    assert_eq!(
        rendered,
        include_str!("../../../../../systemd/udev/65-niridesk-rgb.rules"),
        "wireless_battery.rs udev template drifted from systemd/udev/65-niridesk-rgb.rules"
    );
    validate_ini_or_conf_text(rendered).unwrap();

    let tmp = unique_tmp_dir("udev-rules");
    let rules_path = tmp.join("65-niridesk-rgb.rules");
    assert!(!probe_peripheral_udev_rule_installed_in(&rules_path));

    fs::write(
        &rules_path,
        "# KERNEL==\"hidraw*\", ATTRS{idVendor}==\"1532\"\n",
    )
    .unwrap();
    assert!(!probe_peripheral_udev_rule_installed_in(&rules_path));

    fs::write(&rules_path, rendered).unwrap();
    assert!(probe_peripheral_udev_rule_installed_in(&rules_path));

    let staged = write_staged_polkit_file(rendered.as_bytes()).unwrap();
    let args = build_peripheral_udev_polkit_args(&staged.file_path).unwrap();
    assert_eq!(args[0], "/usr/bin/sh");
    assert_eq!(args[1], "-euc");
    assert!(args[2].contains("/etc/udev/rules.d/65-niridesk-rgb.rules"));
    assert!(args[2].contains("udevadm control --reload-rules"));
    assert_eq!(args[3], "niridesk-udev-periph");

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn live_host_readonly_wireless_battery_probe_smoke_check() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let snap = rt.block_on(probe_wireless_battery_snapshot(None));

    // Verify sorting invariant regardless of attached host hardware.
    for pair in snap.devices.windows(2) {
        let a = &pair[0];
        let b = &pair[1];
        assert!(a.needs_udev_permission <= b.needs_udev_permission);
        if a.needs_udev_permission == b.needs_udev_permission && !a.needs_udev_permission {
            assert!(a.percent.unwrap_or(u8::MAX) <= b.percent.unwrap_or(u8::MAX));
        }
    }
    // Any device needing udev permission MUST have percent == None.
    for dev in &snap.devices {
        if dev.needs_udev_permission {
            assert_eq!(dev.percent, None);
        }
        if let Some(pct) = dev.percent {
            assert!(pct <= 100);
        }
    }
}

#[test]
fn probe_bluez_experimental_returns_none_on_oversized_conf() {
    let dir = std::env::temp_dir().join(format!(
        "niridesk-bluez-oversize-test-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let big = dir.join("main.conf");
    fs::write(&big, vec![b'#'; 260 * 1024]).unwrap();

    assert_eq!(probe_bluez_experimental_in(&big), None);
    let _ = fs::remove_dir_all(&dir);
}
