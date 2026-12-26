//! Unit tests for `wireless_battery::hidpp_razer` transport, protocol framing, descriptor caps,
//! Bidi/control sanitization, bounded sysfs scanning, and symlink-safe udev Polkit helpers.

use std::collections::VecDeque;
use std::env;
use std::fs::{self, Permissions};
use std::io::{self, ErrorKind};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::hidraw_io::{
    LiveHidrawFeatureTransport, probe_razer_hidraw_devices_in, scan_razer_hidraw_candidates_in,
};
use super::protocol::{
    MAX_HID_DEVICE_NAME_CHARS, MAX_HID_PUSH_STACK_DEPTH, MAX_HID_REPORT_DESC_BYTES,
    RazerFeatureTransport, build_razer_readonly_report, has_razer_90b_feature_report,
    infer_razer_kind, query_razer_battery_over_transport, razer_raw_battery_to_percent,
    razer_report_crc8, sanitize_hid_device_name,
};
use super::udev_rules::{
    PERIPHERAL_UDEV_PKEXEC_SCRIPT, build_peripheral_udev_polkit_args,
    probe_peripheral_udev_rule_installed_in, render_universal_peripheral_udev_rules,
};
use crate::system_ops::{SystemOpsError, current_unix_ms};
use crate::wireless_battery::types::{
    RAZER_CLASS_POWER, RAZER_CMD_GET_BATTERY_LEVEL, RAZER_CMD_GET_CHARGING_STATUS,
    RAZER_HIDRAW_BUF_LEN, RAZER_REPORT_LEN, RAZER_STATUS_BUSY, RAZER_STATUS_OK,
    RAZER_TX_ID_CANDIDATES, WirelessBatterySource, WirelessChargingState, WirelessDeviceKind,
};

type RazerQueryResult = Result<Option<(u8, WirelessChargingState)>, io::Error>;
type FeatureBuf = [u8; RAZER_HIDRAW_BUF_LEN];
type ReportBuf = [u8; RAZER_REPORT_LEN];

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory under `std::env::temp_dir()` with automatic cleanup.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "niridesk-razer-test-{tag}-{}-{}-{seq}",
            std::process::id(),
            current_unix_ms()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_mock_hidraw_node(sysfs: &Path, node: &str, uevent: &str, desc: Option<&[u8]>) -> PathBuf {
    let device_dir = sysfs.join(node).join("device");
    fs::create_dir_all(&device_dir).expect("create mock sysfs device dir");
    fs::write(device_dir.join("uevent"), uevent).expect("write mock uevent");
    if let Some(bytes) = desc {
        fs::write(device_dir.join("report_descriptor"), bytes).expect("write mock descriptor");
    }
    device_dir
}

#[derive(Default)]
struct ScriptedRazerTransport {
    sent: Vec<FeatureBuf>,
    replies: VecDeque<io::Result<FeatureBuf>>,
    fail_send_on: Option<usize>,
}

impl ScriptedRazerTransport {
    fn push_reply(&mut self, status: u8, tx: u8, len: u8, cls: u8, cmd: u8, arg1: u8) {
        let mut report: ReportBuf = [0u8; RAZER_REPORT_LEN];
        (report[0], report[1], report[5], report[6], report[7], report[9]) =
            (status, tx, len, cls, cmd, arg1);
        report[88] = razer_report_crc8(&report);
        let mut buf: FeatureBuf = [0u8; RAZER_HIDRAW_BUF_LEN];
        buf[1..].copy_from_slice(&report);
        self.replies.push_back(Ok(buf));
    }

    fn push_err(&mut self, kind: ErrorKind) {
        self.replies.push_back(Err(io::Error::new(kind, "scripted")));
    }
}

impl RazerFeatureTransport for ScriptedRazerTransport {
    fn send_feature(&mut self, buf: &FeatureBuf) -> io::Result<()> {
        assert_eq!(buf[0], 0x00, "report ID prefix must be 0x00");
        assert_eq!(buf[7], RAZER_CLASS_POWER);
        assert!(buf[8] == RAZER_CMD_GET_BATTERY_LEVEL || buf[8] == RAZER_CMD_GET_CHARGING_STATUS);
        let idx = self.sent.len();
        self.sent.push(*buf);
        if self.fail_send_on == Some(idx) {
            return Err(io::Error::new(ErrorKind::BrokenPipe, "send failure"));
        }
        Ok(())
    }

    fn get_feature(&mut self, buf: &mut FeatureBuf) -> io::Result<()> {
        *buf = self
            .replies
            .pop_front()
            .unwrap_or_else(|| Err(io::Error::new(ErrorKind::UnexpectedEof, "no reply")))?;
        Ok(())
    }
}

#[test]
fn hidraw_transport_rejects_regular_files_and_symlinks() {
    let tmp = TempDir::new("open");
    let (reg, link) = (tmp.path().join("hidraw_reg"), tmp.path().join("hidraw_link"));
    fs::write(&reg, b"not-a-char-device").unwrap();
    std::os::unix::fs::symlink(&reg, &link).unwrap();

    let err_reg = LiveHidrawFeatureTransport::open_rw_nonblock(&reg).err().expect("reg");
    assert_eq!(err_reg.kind(), ErrorKind::InvalidInput);
    let err_link = LiveHidrawFeatureTransport::open_rw_nonblock(&link).err().expect("link");
    assert_eq!(err_link.raw_os_error(), Some(libc::ELOOP));
}

#[test]
fn hidraw_transport_rejects_missing_path_directory_and_fifo() {
    let tmp = TempDir::new("open-extra");
    let (missing, dir, fifo) = (
        tmp.path().join("does-not-exist"),
        tmp.path().join("subdir"),
        tmp.path().join("hidraw_fifo"),
    );
    fs::create_dir_all(&dir).unwrap();

    assert_eq!(
        LiveHidrawFeatureTransport::open_rw_nonblock(&missing).err().unwrap().kind(),
        ErrorKind::NotFound
    );
    assert_eq!(
        LiveHidrawFeatureTransport::open_rw_nonblock(&dir).err().unwrap().raw_os_error(),
        Some(libc::EISDIR)
    );

    let c_fifo = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
    // SAFETY: `c_fifo` is a valid NUL-terminated path inside our owned temp directory.
    assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);
    assert_eq!(
        LiveHidrawFeatureTransport::open_rw_nonblock(&fifo).err().unwrap().kind(),
        ErrorKind::InvalidInput
    );
}

#[test]
fn descriptor_parser_caps_push_stack_and_udev_script_rejects_symlink() {
    assert!(!has_razer_90b_feature_report(&vec![0xA4_u8; 1000]));
    assert_eq!(
        sanitize_hid_device_name("  Razer\u{202E}\u{0000}\n\tMouse\u{2066}   V3\u{061C}  "),
        "RazerMouse V3"
    );
    assert!(
        PERIPHERAL_UDEV_PKEXEC_SCRIPT
            .contains("[ ! -L /etc/udev/rules.d/65-niridesk-rgb.rules ]")
    );
}

#[test]
fn scanner_rejects_non_numeric_hidraw_names_and_overflowing_hid_id() {
    let tmp = TempDir::new("scan-guard");
    let (sysfs, dev) = (tmp.path().join("sysfs"), tmp.path().join("dev"));
    fs::create_dir_all(&dev).unwrap();

    write_mock_hidraw_node(
        &sysfs,
        "hidraw_evil",
        "HID_ID=0003:00001532:000000B7\n",
        Some(&[0x75, 0x08, 0x95, 0x5a, 0xb1, 0x01]),
    );
    write_mock_hidraw_node(
        &sysfs,
        "hidraw0",
        "HID_ID=0003:00011532:000000B7\n",
        Some(&[0x75, 0x08, 0x95, 0x5a, 0xb1, 0x01]),
    );
    assert!(scan_razer_hidraw_candidates_in(&sysfs, &dev).is_empty());
}

#[test]
fn razer_battery_percent_conversion_is_monotonic_and_bounded() {
    const {
        assert!(razer_raw_battery_to_percent(0) == 0);
        assert!(razer_raw_battery_to_percent(1) == 0);
        assert!(razer_raw_battery_to_percent(2) == 1);
        assert!(razer_raw_battery_to_percent(127) == 50);
        assert!(razer_raw_battery_to_percent(128) == 50);
        assert!(razer_raw_battery_to_percent(204) == 80);
        assert!(razer_raw_battery_to_percent(254) == 100);
        assert!(razer_raw_battery_to_percent(255) == 100);
    }

    let mut prev = 0_u8;
    for raw in 0..=u8::MAX {
        let pct = razer_raw_battery_to_percent(raw);
        assert!(pct <= 100 && pct >= prev, "bad pct={pct} for raw={raw} (prev={prev})");
        assert_eq!(pct, ((u16::from(raw) * 100 + 127) / 255).min(100) as u8);
        prev = pct;
    }
}

#[test]
fn razer_report_crc8_covers_only_bytes_2_through_87_and_build_frames_readonly() {
    const {
        assert!(RAZER_REPORT_LEN == 90);
        assert!(RAZER_HIDRAW_BUF_LEN == 91);
    }

    let zeros = [0_u8; RAZER_REPORT_LEN];
    assert_eq!(razer_report_crc8(&zeros), 0);
    // 86 bytes (indices 2..88) of 0xFF is an even count, so XOR folds to 0x00.
    assert_eq!(razer_report_crc8(&[0xFF_u8; RAZER_REPORT_LEN]), 0);

    for idx in [0, 1, 88, 89] {
        let mut r = zeros;
        r[idx] = 0xA5;
        assert_eq!(razer_report_crc8(&r), 0, "index {idx} must be excluded");
    }
    for idx in 2..88 {
        let mut r = zeros;
        r[idx] = (idx as u8).wrapping_mul(3) | 1;
        assert_eq!(razer_report_crc8(&r), r[idx], "index {idx} must be included");
    }

    for cmd in [RAZER_CMD_GET_BATTERY_LEVEL, RAZER_CMD_GET_CHARGING_STATUS] {
        let expected_crc = 0x02 ^ RAZER_CLASS_POWER ^ cmd;
        for tx_id in [0x00, 0x1F, 0x3F, 0xFF] {
            let r = build_razer_readonly_report(tx_id, cmd);
            assert_eq!((r[0], r[1], r[5], r[6], r[7], r[89]), (0, tx_id, 2, RAZER_CLASS_POWER, cmd, 0));
            assert_eq!(&r[2..5], &[0, 0, 0]);
            assert!(r[8..88].iter().all(|&b| b == 0));
            assert_eq!(r[88], expected_crc);
            assert_eq!(r[88], razer_report_crc8(&r));
        }
    }
}

#[test]
fn build_razer_readonly_report_rejects_non_readonly_opcodes() {
    for bad_cmd in [0x00, 0x04, 0x7F, 0x81, 0x82, 0x83, 0x85, 0xFF] {
        let res = catch_unwind(AssertUnwindSafe(|| build_razer_readonly_report(0x1F, bad_cmd)));
        assert!(res.is_err(), "opcode 0x{bad_cmd:02x} must panic");
    }
}

#[test]
fn sanitize_hid_device_name_strips_bidi_controls_and_caps_scalars() {
    const {
        assert!(MAX_HID_DEVICE_NAME_CHARS == 96);
    }

    assert_eq!(sanitize_hid_device_name(""), "");
    assert_eq!(sanitize_hid_device_name("   \u{00A0}\u{2003}\u{3000}  "), "");
    assert_eq!(sanitize_hid_device_name("\x00\x07\x1b\x7f\u{009F}"), "");
    for ch in ALL_17_BIDI {
        assert_eq!(sanitize_hid_device_name(&format!("A{ch}B")), "AB", "{ch:?}");
        assert_eq!(sanitize_hid_device_name(&ch.to_string()), "");
    }
    assert_eq!(
        sanitize_hid_device_name("  \u{202E} Viper\u{00A0}\u{2003}\u{3000}V3  Pro  "),
        "Viper V3 Pro"
    );

    let exact = "x".repeat(MAX_HID_DEVICE_NAME_CHARS);
    assert_eq!(sanitize_hid_device_name(&exact), exact);
    assert_eq!(sanitize_hid_device_name(&"x".repeat(MAX_HID_DEVICE_NAME_CHARS + 20)).chars().count(), 96);

    // Space placed at scalar #96 is popped at the end, yielding 95 visible chars.
    let trailing_at_cap = format!("{} Z", "a".repeat(MAX_HID_DEVICE_NAME_CHARS - 1));
    let cleaned = sanitize_hid_device_name(&trailing_at_cap);
    assert_eq!(cleaned.chars().count(), MAX_HID_DEVICE_NAME_CHARS - 1);
    assert!(!cleaned.ends_with(' '));
    assert_eq!(sanitize_hid_device_name(&"雷蛇无线鼠标".repeat(20)).chars().count(), 96);
}

#[test]
fn descriptor_parser_handles_split_features_report_ids_push_pop_and_long_items() {
    // Non-matching: empty, Input (0x81), Output (0x91), 712 bits, 728 bits.
    for desc in [
        &[][..],
        &[0x75, 8, 0x95, 90, 0x81, 0x02],
        &[0x75, 8, 0x95, 90, 0x91, 0x02],
        &[0x75, 8, 0x95, 89, 0xB1, 0x02],
        &[0x75, 8, 0x95, 91, 0xB1, 0x02],
        // Same 720 bits split across two distinct Report IDs must NOT match.
        &[0x85, 0x01, 0x75, 8, 0x95, 45, 0xB1, 0x02, 0x85, 0x02, 0xB1, 0x02],
    ] {
        assert!(!has_razer_90b_feature_report(desc), "unexpected match for {desc:02x?}");
    }

    // Matching: 1-byte (0xB1) & 2-byte (0xB2) Feature items, split same ID, 16*45, 1*720,
    // Push/Pop restore, Pop on empty stack, skipped 0xFE long item, masked multi-byte Report ID.
    for desc in [
        &[0x85, 0x05, 0x75, 8, 0x95, 45, 0xB1, 0x02, 0xB2, 0x02, 0x00][..],
        &[0x75, 16, 0x95, 45, 0xB1, 0x02],
        &[0x75, 1, 0x96, 0xD0, 0x02, 0xB2, 0x02, 0x00],
        &[0x85, 0x03, 0x75, 8, 0x95, 90, 0xA4, 0x85, 0x09, 0x75, 1, 0x95, 1, 0xB4, 0xB1, 0x02],
        &[0xB4, 0x75, 16, 0x95, 45, 0xB1, 0x02],
        &[0xFE, 0x03, 0xAA, 0x01, 0x02, 0x03, 0x75, 16, 0x95, 45, 0xB1, 0x02],
        &[0x86, 0x04, 0x01, 0x75, 8, 0x95, 45, 0xB1, 0x02, 0x85, 0x04, 0xB1, 0x02],
    ] {
        assert!(has_razer_90b_feature_report(desc), "expected match for {desc:02x?}");
    }
}

#[test]
fn descriptor_parser_handles_truncation_overflow_and_caps() {
    const {
        assert!(MAX_HID_PUSH_STACK_DEPTH == 32);
        assert!(MAX_HID_REPORT_DESC_BYTES == 4096);
    }

    for bad in [
        &[0x75][..],
        &[0x76, 0x08],
        &[0x77, 0x08, 0x00, 0x00],
        &[0xFE],
        &[0xFE, 0x02],
        &[0xFE, 0x05, 0x01, 0x02, 0x03],
        // Truncated 2-byte Feature item (0xB2 needs 2 data bytes).
        &[0x75, 8, 0x95, 90, 0xB2, 0x02],
        // Saturating multiply overflow (u32::MAX * u32::MAX) must not panic or wrap to 720.
        &[0x77, 0xFF, 0xFF, 0xFF, 0xFF, 0x97, 0xFF, 0xFF, 0xFF, 0xFF, 0xB1, 0x02],
    ] {
        assert!(!has_razer_90b_feature_report(bad), "unexpected match for {bad:02x?}");
    }

    // Spoofed `95 5a b1` (and full `75 08 95 5a b1 01`) inside a `0xFE` long item must NOT match.
    for spoof in [
        &[0xFE, 0x03, 0xAA, 0x95, 0x5A, 0xB1][..],
        &[0xFE, 0x06, 0xAA, 0x75, 0x08, 0x95, 0x5A, 0xB1, 0x01],
        // Truncated bare `95 5a b1` or missing Report Size (0x75, 0x08) must NOT match without parser state.
        &[0x95, 0x5A, 0xB1],
        &[0x95, 0x5A, 0xB1, 0x01],
    ] {
        assert!(!has_razer_90b_feature_report(spoof), "spoofed descriptor matched: {spoof:02x?}");
    }

    // Sequence after byte 4096 is ignored; ending right at byte 4096 matches.
    let valid_90b = [0x75_u8, 0x08, 0x95, 0x5A, 0xB1, 0x01];
    let mut past_cap = vec![0x00_u8; MAX_HID_REPORT_DESC_BYTES - (valid_90b.len() - 1)];
    past_cap.extend_from_slice(&valid_90b);
    assert!(!has_razer_90b_feature_report(&past_cap));

    let mut at_cap = vec![0x00_u8; MAX_HID_REPORT_DESC_BYTES - valid_90b.len()];
    at_cap.extend_from_slice(&valid_90b);
    assert!(has_razer_90b_feature_report(&at_cap));

    // Exactly 32 nested pushes still parse the trailing 90B feature;
    // the 33rd push breaks out of the parser loop even for literal `75 08 95 5a b1 01` bytes.
    let mut push_32 = vec![0xA4_u8; MAX_HID_PUSH_STACK_DEPTH];
    push_32.extend_from_slice(&[0x75, 16, 0x95, 45, 0xB1, 0x02]);
    assert!(has_razer_90b_feature_report(&push_32));

    let mut push_33 = vec![0xA4_u8; MAX_HID_PUSH_STACK_DEPTH + 1];
    push_33.extend_from_slice(&[0x75, 16, 0x95, 45, 0xB1, 0x02]);
    assert!(!has_razer_90b_feature_report(&push_33));

    let mut push_33_razer = vec![0xA4_u8; MAX_HID_PUSH_STACK_DEPTH + 1];
    push_33_razer.extend_from_slice(&valid_90b);
    assert!(!has_razer_90b_feature_report(&push_33_razer));
}

#[test]
fn query_razer_battery_handles_charging_boundaries_errors_and_kind_inference() {
    let query = |t: &mut ScriptedRazerTransport, retries: u8| -> RazerQueryResult {
        query_razer_battery_over_transport(t, Duration::ZERO, Duration::ZERO, retries)
    };

    // 99% (raw=252) charging => Charging; 100% (raw=254) charging => Full.
    for (raw, expected) in [(252, (99, WirelessChargingState::Charging)), (254, (100, WirelessChargingState::Full))] {
        let mut t = ScriptedRazerTransport::default();
        t.push_reply(RAZER_STATUS_OK, 0x1F, 0x02, 0x07, 0x80, raw);
        t.push_reply(RAZER_STATUS_OK, 0x1F, 0x02, 0x07, 0x84, 1);
        assert_eq!(query(&mut t, 4).unwrap(), Some(expected));
    }

    // 0x84 I/O error or unsupported status degrades gracefully to Unknown while keeping %.
    let mut chg_err = ScriptedRazerTransport::default();
    chg_err.push_reply(RAZER_STATUS_OK, 0x1F, 0x02, 0x07, 0x80, 128);
    chg_err.push_err(ErrorKind::TimedOut);
    assert_eq!(query(&mut chg_err, 4).unwrap(), Some((50, WirelessChargingState::Unknown)));

    let mut chg_unsup = ScriptedRazerTransport::default();
    chg_unsup.push_reply(RAZER_STATUS_OK, 0x1F, 0x02, 0x07, 0x80, 204);
    chg_unsup.push_reply(0x05, 0x1F, 0x02, 0x07, 0x84, 1);
    assert_eq!(query(&mut chg_unsup, 4).unwrap(), Some((80, WirelessChargingState::Unknown)));

    // Short data_size (< 2) falls through to next tx_id without retrying.
    let mut short_data = ScriptedRazerTransport::default();
    short_data.push_reply(RAZER_STATUS_OK, 0x1F, 0x01, 0x07, 0x80, 200);
    short_data.push_reply(RAZER_STATUS_OK, 0x3F, 0x02, 0x07, 0x80, 128);
    short_data.push_reply(RAZER_STATUS_OK, 0x3F, 0x02, 0x07, 0x84, 0);
    assert_eq!(query(&mut short_data, 4).unwrap(), Some((50, WirelessChargingState::Discharging)));
    assert_eq!(short_data.sent.len(), 3);

    // Wrong command class retries until matching frame arrives.
    let mut wrong_class = ScriptedRazerTransport::default();
    wrong_class.push_reply(RAZER_STATUS_OK, 0x1F, 0x02, 0x00, 0x80, 200);
    wrong_class.push_reply(RAZER_STATUS_OK, 0x1F, 0x02, 0x07, 0x80, 204);
    wrong_class.push_reply(RAZER_STATUS_OK, 0x1F, 0x02, 0x07, 0x84, 0);
    assert_eq!(query(&mut wrong_class, 2).unwrap(), Some((80, WirelessChargingState::Discharging)));

    // max_busy_retries == 0 performs exactly one get_feature per tx_id.
    let mut no_retry = ScriptedRazerTransport::default();
    for &tx in &RAZER_TX_ID_CANDIDATES {
        no_retry.push_reply(RAZER_STATUS_BUSY, tx, 0x02, 0x07, 0x80, 0);
    }
    assert_eq!(query(&mut no_retry, 0).unwrap(), None);
    assert_eq!(no_retry.sent.len(), RAZER_TX_ID_CANDIDATES.len());

    // send_feature / get_feature I/O errors during 0x80 propagate immediately.
    let mut send_fail = ScriptedRazerTransport { fail_send_on: Some(0), ..Default::default() };
    assert_eq!(query(&mut send_fail, 4).unwrap_err().kind(), ErrorKind::BrokenPipe);
    assert_eq!(send_fail.sent.len(), 1);

    let mut get_fail = ScriptedRazerTransport::default();
    get_fail.push_err(ErrorKind::PermissionDenied);
    assert_eq!(query(&mut get_fail, 4).unwrap_err().kind(), ErrorKind::PermissionDenied);

    assert_eq!(infer_razer_kind(""), WirelessDeviceKind::Mouse);
    assert_eq!(infer_razer_kind("Razer Cobra Pro"), WirelessDeviceKind::Mouse);
    assert_eq!(infer_razer_kind("Razer BlackWidow V4 Keyboard"), WirelessDeviceKind::Keyboard);
    assert_eq!(infer_razer_kind("Razer BlackShark V2 Headset"), WirelessDeviceKind::Headset);
    assert_eq!(infer_razer_kind("Razer Wolverine Controller"), WirelessDeviceKind::Gamepad);
}

#[test]
fn scanner_sorts_numerically_filters_bad_entries_and_dedups_by_vid_pid_and_phys() {
    let tmp = TempDir::new("scan-matrix");
    let (sysfs, dev) = (tmp.path().join("sysfs"), tmp.path().join("dev"));
    fs::create_dir_all(&dev).unwrap();
    assert!(scan_razer_hidraw_candidates_in(&tmp.path().join("missing"), &dev).is_empty());

    let valid_desc = [0x75_u8, 0x08, 0x95, 0x5A, 0xB1, 0x01];
    for name in ["hidraw", "hidraw-1", "hidraw1a", "other0", "hidraw999999999999"] {
        write_mock_hidraw_node(&sysfs, name, "HID_ID=0003:00001532:000000B7\n", Some(&valid_desc));
    }
    for (idx, uevent, desc) in [
        (0, "HID_ID=0003:0000046D:0000C547\n", Some(&valid_desc[..])),
        (1, "HID_ID=0003:0000153G:000000B7\n", Some(&valid_desc[..])),
        (3, "HID_ID=0003::000000B7\n", Some(&valid_desc[..])),
        (4, "HID_ID=0003:000000001532:000000B7\n", Some(&valid_desc[..])),
        (5, "HID_NAME=No ID\n", Some(&valid_desc[..])),
        (6, "HID_ID=0003:00001532:000000B7\n", None),
    ] {
        write_mock_hidraw_node(&sysfs, &format!("hidraw{idx}"), uevent, desc);
    }

    let big_uevent = format!("HID_ID=0003:00001532:000000B7\n{}", "A".repeat(17 * 1024));
    write_mock_hidraw_node(&sysfs, "hidraw7", &big_uevent, Some(&valid_desc));
    let mut big_desc = valid_desc.to_vec();
    big_desc.resize(MAX_HID_REPORT_DESC_BYTES + 1, 0x00);
    write_mock_hidraw_node(&sysfs, "hidraw8", "HID_ID=0003:00001532:000000B7\n", Some(&big_desc));

    // Numeric ordering: hidraw2 must win over hidraw10 for the same (1532:00b7, phys_a).
    for (name, uevent) in [
        ("hidraw10", "HID_ID=0003:00001532:000000B7\nHID_PHYS=usb-0000:01:00.0-1/input1\nHID_NAME=Dup\n"),
        ("hidraw2", "HID_ID=0003:00001532:000000B7\nHID_PHYS=usb-0000:01:00.0-1/input0\nHID_NAME=Primary\n"),
        ("hidraw11", "HID_ID=0003:00001532:000000B7\nHID_PHYS=usb-0000:01:00.0-2/input0\nHID_NAME=SecondPhys\n"),
        ("hidraw12", "HID_ID=0003:00001532:000000C5\nHID_PHYS=usb-0000:01:00.0-1/input0\nHID_NAME=OtherPid\n"),
    ] {
        write_mock_hidraw_node(&sysfs, name, uevent, Some(&valid_desc));
    }

    let cands = scan_razer_hidraw_candidates_in(&sysfs, &dev);
    let summary: Vec<(&str, &str, &str)> =
        cands.iter().map(|c| (c.hidraw_name.as_str(), c.vid_pid.as_str(), c.name.as_str())).collect();
    assert_eq!(
        summary,
        vec![
            ("hidraw2", "1532:00b7", "Primary"),
            ("hidraw11", "1532:00b7", "SecondPhys"),
            ("hidraw12", "1532:00c5", "OtherPid"),
        ]
    );
}

#[test]
fn scanner_name_fallbacks_and_probe_degrades_on_non_char_dev_node() {
    let tmp = TempDir::new("name-fallback");
    let (sysfs, dev) = (tmp.path().join("sysfs"), tmp.path().join("dev"));
    fs::create_dir_all(&dev).unwrap();
    let valid_desc = [0x75_u8, 0x08, 0x95, 0x5A, 0xB1, 0x01];

    write_mock_hidraw_node(
        &sysfs,
        "hidraw0",
        "HID_ID=0003:00001532:000000B7\nHID_NAME=\u{202E}\x00  \u{2066}\nHID_PHYS=phys-a/input0\n",
        Some(&valid_desc),
    );
    write_mock_hidraw_node(
        &sysfs,
        "hidraw1",
        "HID_ID=0003:00001532:000000C5\nHID_PHYS=phys-b/input0\n",
        Some(&valid_desc),
    );
    write_mock_hidraw_node(
        &sysfs,
        "hidraw2",
        "HID_ID=0003:00001532:000000D0\nHID_PHYS=phys-c/input0\n",
        Some(&valid_desc),
    );
    fs::write(sysfs.join("product"), "  Razer\u{202E} Viper V3 Pro  \n").unwrap();

    // Writable regular file at dev/hidraw1 exercises `InvalidInput` rejection (not udev permission),
    // and symlink at dev/hidraw2 exercises `ELOOP` rejection (not udev permission).
    let fake_dev = dev.join("hidraw1");
    fs::write(&fake_dev, b"regular-file").unwrap();
    fs::set_permissions(&fake_dev, Permissions::from_mode(0o600)).unwrap();
    let fake_link = dev.join("hidraw2");
    std::os::unix::fs::symlink(&fake_dev, &fake_link).unwrap();

    let probed = probe_razer_hidraw_devices_in(&sysfs, &dev);
    assert_eq!(probed.len(), 3);
    for (dev_info, expected_id, expected_name, expected_needs_udev) in [
        (&probed[0], "razer-hidraw:1532:00b7:phys-a", "Razer Device (1532:00b7)", true),
        (&probed[1], "razer-hidraw:1532:00c5:phys-b", "Razer Viper V3 Pro", false),
        (&probed[2], "razer-hidraw:1532:00d0:phys-c", "Razer Viper V3 Pro", false),
    ] {
        assert_eq!(dev_info.id, expected_id);
        assert_eq!(dev_info.name, expected_name);
        assert_eq!(dev_info.source, WirelessBatterySource::RazerHidraw);
        assert_eq!(dev_info.percent, None);
        assert_eq!(dev_info.charging_state, WirelessChargingState::Unknown);
        assert_eq!(dev_info.needs_udev_permission, expected_needs_udev);
    }
}

#[test]
fn udev_rule_probe_and_polkit_args_enforce_strict_guards() {
    let rules = render_universal_peripheral_udev_rules();
    assert!(rules.contains("ATTRS{idVendor}==\"0cf2\", ATTRS{idProduct}==\"7750\""));
    assert!(rules.contains("ATTRS{idVendor}==\"0416\", ATTRS{idProduct}==\"5021\""));
    assert!(rules.contains("ATTRS{modalias}==\"usb:v1532p*ic03isc01ip02*\""));
    assert!(!rules.contains("ATTRS{idVendor}==\"1532\"") && !rules.contains("ATTR{idVendor}==\"1532\""));

    for snippet in [
        "set -eu;",
        "[ ! -L /etc/udev/rules.d/65-niridesk-rgb.rules ]",
        "install -Dm0644",
        "udevadm control --reload-rules",
        "ID_VENDOR_ID=0cf2",
        "ID_VENDOR_ID=0416",
        "ID_VENDOR_ID=1532",
    ] {
        assert!(PERIPHERAL_UDEV_PKEXEC_SCRIPT.contains(snippet), "missing: {snippet}");
    }

    let tmp = TempDir::new("udev-probe");
    let p = tmp.path().join("65-niridesk-rgb.rules");
    assert!(!probe_peripheral_udev_rule_installed_in(&p));

    for inactive in [
        "",
        "   \n\t\n",
        "# ATTRS{modalias}==\"usb:v1532p*ic03isc01ip02*\"\n",
        "  # ATTRS{idVendor}==\"1532\"\n",
        "KERNEL==\"hidraw*\", ATTRS{idVendor}==\"046d\", MODE=\"0660\"\n",
    ] {
        fs::write(&p, inactive).unwrap();
        assert!(!probe_peripheral_udev_rule_installed_in(&p), "{inactive:?}");
    }
    for active in [
        "  KERNEL==\"hidraw*\", ATTRS{modalias}==\"usb:v1532p*ic03isc01ip02*\", TAG+=\"uaccess\"\n",
        "KERNEL==\"hidraw*\", ATTRS{idVendor}==\"1532\", MODE=\"0660\"\n",
    ] {
        fs::write(&p, active).unwrap();
        assert!(probe_peripheral_udev_rule_installed_in(&p), "{active:?}");
    }

    let oversized = format!(
        "KERNEL==\"hidraw*\", ATTRS{{modalias}}==\"usb:v1532p*ic03isc01ip02*\", TAG+=\"uaccess\"\n{}",
        "#".repeat(65 * 1024)
    );
    fs::write(&p, oversized).unwrap();
    assert!(!probe_peripheral_udev_rule_installed_in(&p));

    let staged = tmp.path().join("staged.rules");
    fs::write(&staged, rules).unwrap();
    fs::set_permissions(&staged, Permissions::from_mode(0o600)).unwrap();
    let argv = build_peripheral_udev_polkit_args(&staged).unwrap();
    assert_eq!(
        argv,
        vec![
            "/usr/bin/sh",
            "-euc",
            PERIPHERAL_UDEV_PKEXEC_SCRIPT,
            "niridesk-udev-periph",
            staged.to_str().unwrap(),
        ]
    );

    fs::set_permissions(&staged, Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(build_peripheral_udev_polkit_args(&staged), Err(SystemOpsError::PermissionDenied(_))));
    let staged_link = tmp.path().join("staged_link.rules");
    std::os::unix::fs::symlink(&staged, &staged_link).unwrap();
    assert!(matches!(build_peripheral_udev_polkit_args(&staged_link), Err(SystemOpsError::PermissionDenied(_))));
    assert!(matches!(build_peripheral_udev_polkit_args(tmp.path()), Err(SystemOpsError::PermissionDenied(_))));
    assert!(matches!(build_peripheral_udev_polkit_args(&tmp.path().join("nope.rules")), Err(SystemOpsError::Io(_))));
}
