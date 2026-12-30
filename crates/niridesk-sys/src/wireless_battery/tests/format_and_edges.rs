//! Synthetic USB recognition and passive-only snapshot policies. No live
//! device, service, privilege, or system configuration dependencies.

use crate::fs_safe::transaction::PrivateStage;
use super::super::sysfs_power::*;
use super::super::*;
use std::fs;

#[test]
fn scans_unreported_wireless_usb_excluding_hubs_bt_webcams_argb_and_reported() {
    let tmp_guard = PrivateStage::in_runtime("usb-unreported").unwrap();
    let tmp = tmp_guard.path().to_owned();

    let mk_usb =
        |name: &str, vid: &str, pid: &str, cls: &str, iface_cls: &str, mfg: &str, prod: &str| {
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

    mk_usb(
        "usb1",
        "1d6b",
        "0002",
        "09",
        "09",
        "Linux",
        "xHCI Host Controller",
    );
    mk_usb("3-14", "8087", "0036", "e0", "e0", "", "");
    mk_usb("3-13", "0cf2", "7750", "00", "03", "ENE", "MS-ARGB");
    mk_usb("3-8", "0416", "5021", "00", "03", "Maxsun", "USB_HID");
    mk_usb(
        "3-2",
        "046d",
        "082d",
        "ef",
        "0e",
        "Logitech",
        "HD Pro Webcam C920",
    );
    mk_usb(
        "3-4",
        "1532",
        "00c4",
        "00",
        "03",
        "",
        "Razer DeathAdder V3 HyperSpeed",
    );
    mk_usb(
        "3-5",
        "2dc8",
        "5209",
        "00",
        "03",
        "8BitDo",
        "8BitDo Retro 108 Keyboard",
    );
    mk_usb(
        "3-9.3",
        "36f9",
        "d000",
        "ef",
        "01",
        "C-Media Electronics Inc.",
        "XIBERIA S21 MAX",
    );
    mk_usb("3-10.2", "260d", "3002", "ff", "ff", "", "Controller");

    let reported = vec![WirelessBatteryDevice {
        id: "razer:1532:00c4".into(),
        name: "Razer DeathAdder V3 HyperSpeed".into(),
        kind: WirelessDeviceKind::Mouse,
        source: WirelessBatterySource::RazerHidraw,
        percent: Some(82),
        charging_state: WirelessChargingState::Charging,
        level: None,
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
    assert!(
        unreported
            .iter()
            .any(|u| { u.vid_pid == "36f9:d000" && u.kind == WirelessDeviceKind::Headset })
    );
    assert!(
        unreported
            .iter()
            .any(|u| { u.vid_pid == "260d:3002" && u.kind == WirelessDeviceKind::Gamepad })
    );
}

#[test]
fn empty_or_absent_sources_do_not_claim_a_battery_or_require_permissions() {
    let dir_guard = PrivateStage::in_runtime("unavailable").unwrap();
    let dir = dir_guard.path().to_owned();
    for root in [&dir, &dir.join("missing")] {
        assert!(super::super::kernel_supply::fixture_targets(root).is_empty());
        assert!(scan_unreported_wireless_usb_in(root, &[]).is_empty());
    }
}

#[test]
fn unverified_vendor_match_is_only_a_usb_hint() {
    let dir_guard = PrivateStage::in_runtime("unverified").unwrap();
    let dir = dir_guard.path().to_owned();
    let receiver = dir.join("1-1");
    fs::create_dir_all(receiver.join("1-1:1.0")).unwrap();
    for (path, value) in [
        ("idVendor", "1532"),
        ("idProduct", "ffff"),
        ("bDeviceClass", "00"),
        ("product", "Unknown wireless mouse"),
        ("1-1:1.0/bInterfaceClass", "03"),
    ] {
        fs::write(receiver.join(path), value).unwrap();
    }
    let hints = scan_unreported_wireless_usb_in(&dir, &[]);
    assert_eq!(hints.len(), 1);
    assert_eq!(hints[0].vid_pid, "1532:ffff");
    assert!(super::super::kernel_supply::fixture_targets(&dir).is_empty());
}
