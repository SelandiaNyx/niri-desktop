//! Unit tests for `probe` sysfs safety bounds, parsing, classification, and discovery.
//!
//! Uses isolated temporary directories and synthetic sysfs trees; never touches live `/dev/hidraw*`.

use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use crate::ene_argb::{ENE_MS_ARGB_PID, ENE_VID};
use crate::razer::{RAZER_DA_V3_HYPERSPEED_WIRED_PID, RAZER_DA_V3_HYPERSPEED_WIRELESS_PID, RAZER_VID};

use super::classify::classify_device;
use super::discover::probe_hidraw_devices_from;
use super::sysfs::{
    MAX_SYSFS_ATTR_BYTES, parse_hid_id, parse_phys_input_index, parse_uevent, read_hex_u8,
    read_trimmed,
};
use super::types::{
    AccessStatus, DevicePermissions, KnownDriver, MAXSUN_COMPANION_PID, MAXSUN_COMPANION_VID,
};

fn temp_test_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("nd-rgb-{label}-{}-{nanos}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn perms_with_status(status: AccessStatus) -> DevicePermissions {
    DevicePermissions {
        mode_octal: Some("0600".to_string()),
        has_posix_acl: status == AccessStatus::ReadWrite,
        readable: matches!(status, AccessStatus::ReadOnly | AccessStatus::ReadWrite),
        writable: status == AccessStatus::ReadWrite,
        status,
    }
}

#[test]
fn read_trimmed_bounds_nonblock_follows_symlinks_and_sanitizes_bidi() {
    let dir = temp_test_dir("probe");

    let poisoned = dir.join("product");
    fs::write(&poisoned, "  \t\u{202E}Razer\n\u{0085}Death\x07Adder\u{2066}\x00  ").unwrap();
    assert_eq!(read_trimmed(&poisoned).as_deref(), Some("Razer DeathAdder"));

    // Sysfs symlinks must resolve cleanly (no `O_NOFOLLOW`).
    let link = dir.join("product-link");
    symlink(&poisoned, &link).unwrap();
    assert_eq!(read_trimmed(&link).as_deref(), Some("Razer DeathAdder"));

    // Valid hex attribute parsing remains intact.
    let hex = dir.join("bInterfaceNumber");
    fs::write(&hex, "0x03\r\n").unwrap();
    assert_eq!(read_hex_u8(&hex), Some(0x03));
    fs::write(&hex, "01\n").unwrap();
    assert_eq!(read_hex_u8(&hex), Some(0x01));

    // Empty / control-only files yield None.
    let empty = dir.join("empty");
    fs::write(&empty, " \t\n\u{202E}\x07").unwrap();
    assert_eq!(read_trimmed(&empty), None);

    // Oversized (> 4096 B) files are rejected.
    let big = dir.join("big");
    fs::write(&big, "a".repeat(MAX_SYSFS_ATTR_BYTES as usize + 1)).unwrap();
    assert_eq!(read_trimmed(&big), None);

    // FIFOs do not block under `O_NONBLOCK` and are rejected by `is_file()`.
    let fifo = dir.join("fifo");
    let c_fifo = CString::new(fifo.as_os_str().as_bytes()).unwrap();
    // SAFETY: `c_fifo` is a valid NUL-terminated path in our temp directory.
    let mk = unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) };
    assert_eq!(mk, 0);
    assert_eq!(read_trimmed(&fifo), None);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn parse_uevent_hid_id_and_phys_index_handle_valid_and_malformed_inputs() {
    let raw = "\
DRIVER=hid-generic
HID_ID=0003:00000CF2:00007750
HID_NAME=ENE MS-ARGB
HID_PHYS=usb-0000:00:14.0-2/input1
HID_UNIQ=
MODALIAS=hid:b0003g0001v00000CF2p00007750
NO_EQUALS_LINE
";
    let parsed = parse_uevent(raw);
    assert_eq!(parsed.driver.as_deref(), Some("hid-generic"));
    assert_eq!(parsed.hid_id.as_deref(), Some("0003:00000CF2:00007750"));
    assert_eq!(parsed.hid_name.as_deref(), Some("ENE MS-ARGB"));
    assert_eq!(
        parsed.hid_phys.as_deref(),
        Some("usb-0000:00:14.0-2/input1")
    );
    assert_eq!(parsed.hid_uniq, None);
    assert_eq!(
        parsed.modalias.as_deref(),
        Some("hid:b0003g0001v00000CF2p00007750")
    );

    assert_eq!(
        parse_hid_id(" 0003:00000CF2:00007750 "),
        Some((0x0003, ENE_VID, ENE_MS_ARGB_PID))
    );
    assert_eq!(parse_hid_id("0003:ZZZZ:7750"), None);
    assert_eq!(parse_hid_id("incomplete"), None);

    assert_eq!(parse_phys_input_index(parsed.hid_phys.as_deref()), Some(1));
    assert_eq!(parse_phys_input_index(Some("usb-0000:00:14.0-2")), None);
    assert_eq!(parse_phys_input_index(None), None);
}

#[test]
fn classify_device_distinguishes_control_auxiliary_and_readonly_targets() {
    let rw = perms_with_status(AccessStatus::ReadWrite);
    let root_only = perms_with_status(AccessStatus::RootOnlyNeedsUdev);

    let (driver, is_ctrl, note) = classify_device(ENE_VID, ENE_MS_ARGB_PID, Some(1), None, &rw);
    assert_eq!(driver, KnownDriver::EneMsArgb);
    assert!(is_ctrl);
    assert!(note.is_some());

    let (driver, is_ctrl, note) = classify_device(
        RAZER_VID,
        RAZER_DA_V3_HYPERSPEED_WIRELESS_PID,
        Some(0),
        None,
        &root_only,
    );
    assert_eq!(driver, KnownDriver::RazerDeathAdderV3HyperSpeed);
    assert!(is_ctrl);
    assert!(note.as_deref().unwrap().contains("Wireless"));
    assert!(note.as_deref().unwrap().contains("root-only"));

    let (driver, is_ctrl, note) = classify_device(
        RAZER_VID,
        RAZER_DA_V3_HYPERSPEED_WIRED_PID,
        Some(2),
        None,
        &rw,
    );
    assert_eq!(driver, KnownDriver::RazerDeathAdderV3HyperSpeed);
    assert!(!is_ctrl);
    assert!(note.as_deref().unwrap().contains("Wired"));
    assert!(note.as_deref().unwrap().contains("auxiliary"));

    let (driver, is_ctrl, note) =
        classify_device(MAXSUN_COMPANION_VID, MAXSUN_COMPANION_PID, Some(0), None, &rw);
    assert_eq!(driver, KnownDriver::MaxsunCompanionHid);
    assert!(!is_ctrl);
    assert!(note.as_deref().unwrap().contains("never written"));

    let (driver, is_ctrl, note) = classify_device(0x1234, 0x5678, Some(0), None, &rw);
    assert_eq!(driver, KnownDriver::Unknown);
    assert!(!is_ctrl);
    assert_eq!(note, None);
}

#[test]
fn probe_hidraw_devices_from_sorts_numerically_and_handles_missing_roots() {
    let dir = temp_test_dir("probe-sort");
    let missing = dir.join("does-not-exist");
    assert!(probe_hidraw_devices_from(&missing, &dir, false).unwrap().is_empty());

    let sysfs = dir.join("sys");
    let dev = dir.join("dev");
    fs::create_dir_all(&sysfs).unwrap();
    fs::create_dir_all(&dev).unwrap();

    // Non-hidraw entry must be ignored.
    fs::create_dir_all(sysfs.join("ignored-entry")).unwrap();

    for (name, uevent) in [
        (
            "hidraw10",
            "HID_ID=0003:00001234:00005678\nHID_NAME=Generic Ten\n",
        ),
        (
            "hidraw2",
            "HID_ID=0003:00000CF2:00007750\nHID_PHYS=usb-0000:00:14.0-1/input1\n",
        ),
        ("hidrawX", "HID_ID=0003:00000416:00005021\n"),
    ] {
        let dev_dir = sysfs.join(name).join("device");
        fs::create_dir_all(&dev_dir).unwrap();
        fs::write(dev_dir.join("uevent"), uevent).unwrap();
    }

    let found = probe_hidraw_devices_from(&sysfs, &dev, false).unwrap();
    let names: Vec<&str> = found.iter().map(|d| d.hidraw_name.as_str()).collect();
    assert_eq!(names, vec!["hidraw2", "hidraw10", "hidrawX"]);
    assert_eq!(found[0].driver, KnownDriver::EneMsArgb);
    assert_eq!(found[0].interface_number, Some(1));
    assert_eq!(found[0].permissions.status, AccessStatus::MissingNode);
    assert_eq!(found[1].vid_pid, "1234:5678");
    assert_eq!(found[2].driver, KnownDriver::MaxsunCompanionHid);
    assert!(!found[2].is_control_interface);

    let _ = fs::remove_dir_all(&dir);
}
