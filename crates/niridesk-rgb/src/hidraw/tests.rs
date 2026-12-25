//! Unit tests for `niridesk-rgb::hidraw` polling, non-blocking open guards, ioctl length
//! bounds, and Bidi/control metadata sanitization.
//!
//! - **What this file owns**: Isolated, zero-hardware tests covering [`HidrawDevice`] poll
//!   handling, FIFO/non-char-device rejection without blocking, `_IOC` buffer-length validation,
//!   and Bidi-safe string sanitization.
//! - **Safety boundaries**: Never opens or writes to any live `/dev/hidraw*` node.

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::os::fd::FromRawFd;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::RgbError;

use super::ioctl::{
    HID_IOCTL_STRING_BUF_LEN, HIDRAW_MAX_FEATURE_REPORT_LEN, MAX_HID_STRING_CHARS, hidiocgrawname,
    hidiocgrawphys, ioc_size, sanitize_hid_string, validate_feature_report_len,
};
use super::{HidTransport, HidrawDevice};

fn make_pipe_pair() -> (File, File) {
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: `fds` points to 2 writable integers; `O_CLOEXEC` prevents FD leaks.
    assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
    // SAFETY: `pipe2` returned two fresh owned descriptors.
    unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) }
}

#[test]
fn hidraw_poll_handles_data_timeout_and_pollhup_cleanly() {
    let (read_end, mut write_end) = make_pipe_pair();
    let mut dev = HidrawDevice {
        path: PathBuf::from("/dev/null"),
        file: read_end,
    };
    let mut buf = [0_u8; 16];

    // Timeout when no input arrives.
    assert!(matches!(
        dev.read_input_report(&mut buf, 20),
        Err(RgbError::Timeout { timeout_ms: 20 })
    ));

    // Readable input arrives cleanly.
    write_end.write_all(&[1, 2, 3, 4]).unwrap();
    let n = dev.read_input_report(&mut buf, 200).unwrap();
    assert_eq!(&buf[..n], &[1, 2, 3, 4]);

    // Writer hangup (`POLLHUP` without `POLLIN`) fails cleanly with `BrokenPipe` instead of hanging.
    drop(write_end);
    match dev.read_input_report(&mut buf, 200) {
        Err(RgbError::HidIo { source, .. }) => {
            assert_eq!(source.kind(), ErrorKind::BrokenPipe);
        }
        other => panic!("expected BrokenPipe on POLLHUP, got {other:?}"),
    }
}

#[test]
fn sanitize_hid_string_and_ioctl_length_validation_guard_boundaries() {
    // Bidi override/isolate and control characters are stripped while normal spaces collapse.
    let dirty = "  Razer\u{202E}\u{0000}\n\tMouse\u{2066}   V3\u{061C}\u{200E}\u{200F}\u{2069}  ";
    assert_eq!(sanitize_hid_string(dirty).as_deref(), Some("Razer Mouse V3"));

    // Control-only / Bidi-only strings collapse to None.
    assert_eq!(sanitize_hid_string("\u{0000}\n\r\t\u{202E}\u{2066}"), None);

    // Overlong strings are capped at MAX_HID_STRING_CHARS.
    let long = "A".repeat(MAX_HID_STRING_CHARS + 40);
    let cleaned = sanitize_hid_string(&long).unwrap();
    assert_eq!(cleaned.chars().count(), MAX_HID_STRING_CHARS);

    // `_IOC` size decoding matches encoded string buffer lengths.
    assert_eq!(
        ioc_size(hidiocgrawname(HID_IOCTL_STRING_BUF_LEN)),
        HID_IOCTL_STRING_BUF_LEN
    );
    assert_eq!(ioc_size(hidiocgrawphys(0)), 0);
    assert_eq!(
        ioc_size(hidiocgrawname(HID_IOCTL_STRING_BUF_LEN + 1)),
        HID_IOCTL_STRING_BUF_LEN + 1
    );

    // Feature report length validation blocks < 2 and >= 16_384 (14-bit _IOC wraparound).
    assert!(matches!(
        validate_feature_report_len(0),
        Err(RgbError::ShortTransfer {
            expected: 2,
            actual: 0
        })
    ));
    assert!(matches!(
        validate_feature_report_len(1),
        Err(RgbError::ShortTransfer {
            expected: 2,
            actual: 1
        })
    ));
    assert!(validate_feature_report_len(2).is_ok());
    assert!(validate_feature_report_len(HIDRAW_MAX_FEATURE_REPORT_LEN).is_ok());
    assert!(matches!(
        validate_feature_report_len(HIDRAW_MAX_FEATURE_REPORT_LEN + 1),
        Err(RgbError::OutOfRange {
            name: "hid_feature_report_len",
            ..
        })
    ));
}

#[test]
fn open_read_write_refuses_fifo_without_blocking() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "niridesk-rgb-hidraw-fifo-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    let fifo = dir.join("fake-hidraw-fifo");
    let status = Command::new("mkfifo")
        .arg("--")
        .arg(&fifo)
        .status()
        .expect("mkfifo should be available on Arch Linux");
    assert!(status.success(), "mkfifo failed with {status}");

    // Without `O_NONBLOCK`, opening a FIFO read-only blocks waiting for a writer.
    assert!(matches!(
        HidrawDevice::open_read_only(&fifo),
        Err(RgbError::HidIo { source, .. }) if source.kind() == ErrorKind::InvalidInput
    ));
    // `open_read_write` must also pass `O_NONBLOCK` and reject non-char-device FIFOs cleanly.
    assert!(matches!(
        HidrawDevice::open_read_write(&fifo),
        Err(RgbError::HidIo { source, .. }) if source.kind() == ErrorKind::InvalidInput
    ));

    let _ = fs::remove_dir_all(&dir);
}
