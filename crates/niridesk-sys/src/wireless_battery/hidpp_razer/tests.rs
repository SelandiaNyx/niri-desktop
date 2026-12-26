//! Unit tests for `wireless_battery::hidpp_razer` transport, descriptor caps, Bidi sanitizer,
//! and symlink-safe udev Polkit installation script.

use std::env;
use std::fs;
use std::io::ErrorKind;

use super::hidraw_io::LiveHidrawFeatureTransport;
use super::protocol::{has_razer_90b_feature_report, sanitize_hid_device_name};
use super::udev_rules::PERIPHERAL_UDEV_PKEXEC_SCRIPT;
use crate::system_ops::current_unix_ms;

#[test]
fn hidraw_transport_rejects_regular_files_and_symlinks() {
    let tmp = env::temp_dir().join(format!(
        "niridesk-razer-open-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let reg = tmp.join("hidraw_reg");
    let link = tmp.join("hidraw_link");
    fs::write(&reg, b"not-a-char-device").unwrap();
    std::os::unix::fs::symlink(&reg, &link).unwrap();

    let err_reg = LiveHidrawFeatureTransport::open_rw_nonblock(&reg)
        .err()
        .expect("regular file must be rejected");
    assert_eq!(err_reg.kind(), ErrorKind::InvalidInput);

    let err_link = LiveHidrawFeatureTransport::open_rw_nonblock(&link)
        .err()
        .expect("symlink must be rejected");
    assert_eq!(
        err_link.raw_os_error(),
        Some(libc::ELOOP),
        "expected ELOOP for O_NOFOLLOW symlink open"
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn descriptor_parser_caps_push_stack_and_udev_script_rejects_symlink() {
    // 1000-byte repeated Global Push (0xA4) descriptor must return cleanly without unbounded growth.
    let push_bomb = vec![0xA4_u8; 1000];
    assert!(!has_razer_90b_feature_report(&push_bomb));

    let dirty = "  Razer\u{202E}\u{0000}\n\tMouse\u{2066}   V3\u{061C}  ";
    assert_eq!(sanitize_hid_device_name(dirty), "RazerMouse V3");

    assert!(PERIPHERAL_UDEV_PKEXEC_SCRIPT.contains("[ ! -L /etc/udev/rules.d/65-niridesk-rgb.rules ]"));
}

#[test]
fn scanner_rejects_non_numeric_hidraw_names_and_overflowing_hid_id() {
    use super::hidraw_io::scan_razer_hidraw_candidates_in;

    let tmp = env::temp_dir().join(format!(
        "niridesk-razer-scan-guard-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    let _ = fs::remove_dir_all(&tmp);
    let sysfs = tmp.join("sysfs");
    let dev = tmp.join("dev");
    fs::create_dir_all(&dev).unwrap();

    // Malformed non-numeric entry name must be skipped even with a valid Razer descriptor.
    let bad_name = sysfs.join("hidraw_evil").join("device");
    fs::create_dir_all(&bad_name).unwrap();
    fs::write(bad_name.join("uevent"), "HID_ID=0003:00001532:000000B7\n").unwrap();
    fs::write(bad_name.join("report_descriptor"), [0x95_u8, 0x5a, 0xb1]).unwrap();

    // Overflowing VID (0x11532 truncates to 0x1532 if cast directly) must be rejected.
    let overflow_vid = sysfs.join("hidraw0").join("device");
    fs::create_dir_all(&overflow_vid).unwrap();
    fs::write(overflow_vid.join("uevent"), "HID_ID=0003:00011532:000000B7\n").unwrap();
    fs::write(overflow_vid.join("report_descriptor"), [0x95_u8, 0x5a, 0xb1]).unwrap();

    assert!(scan_razer_hidraw_candidates_in(&sysfs, &dev).is_empty());
    let _ = fs::remove_dir_all(&tmp);
}
