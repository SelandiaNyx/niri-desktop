//! Unit tests for `niridesk-rgb::hidraw` polling, non-blocking open guards, ioctl encoding,
//! descriptor layout bounds, mock transport, and Bidi/control metadata sanitization.
//!
//! - **What this file owns**: Isolated, zero-hardware tests covering compile-time ABI/layout
//!   invariants, `_IOC` bit-field encoding and 14-bit wraparound, [`HidrawDevice`] poll/I/O and
//!   open guards (via RAII temp dirs and `libc::mkfifo`), [`MockHidTransport`],
//!   [`RecordedPacket`], [`format_hex_bytes`], and canonical Bidi/control/whitespace sanitization.
//! - **Safety boundaries**: Never opens or writes to any live `/dev/hidraw*` node, mutates no
//!   environment variables, and cleans up every temporary filesystem entry on drop.

use std::ffi::CString;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::mem::{align_of, offset_of, size_of};
use std::os::fd::FromRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::RgbError;
use crate::sanitize::BIDI_ALL_17;

use super::ioctl::{
    HID_IOCTL_STRING_BUF_LEN, HID_MAX_DESCRIPTOR_SIZE, HIDIOCGRAWINFO, HIDIOCGRDESC,
    HIDIOCGRDESCSIZE, HIDRAW_MAX_FEATURE_REPORT_LEN, HidrawIoctlInfo, MAX_HID_STRING_CHARS,
    RawHidrawDevinfo, RawHidrawReportDescriptor, hidiocgfeature, hidiocgrawname, hidiocgrawphys,
    hidiocgrawuniq, hidiocsfeature, hidiocsoutput, ioc_size, linux_ioc, sanitize_hid_string,
    validate_feature_report_len,
};
use super::{
    HidTransferKind, HidTransport, HidrawDevice, MockHidTransport, RecordedPacket, format_hex_bytes,
};

type PipePair = (File, File);
type IoctlPair = (libc::Ioctl, u32);

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Canonical Unicode `White_Space` scalars (25 total: 5 ASCII C0, ASCII space, C1 NEL, 18 others).
const UNICODE_WHITESPACE_ALL: [char; 25] = [
    '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{0085}', '\u{00A0}',
    '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}',
    '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}',
    '\u{3000}',
];

/// RAII temporary directory removed automatically on drop (including test panics).
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-rgb-hidraw-{prefix}-{}-{stamp}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn make_pipe_pair() -> PipePair {
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: `fds` points to 2 writable integers; `O_CLOEXEC` prevents FD leaks.
    assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
    // SAFETY: `pipe2` returned two fresh owned descriptors.
    unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) }
}

fn make_pipe_device(file: File, label: &str) -> HidrawDevice {
    HidrawDevice {
        path: PathBuf::from(label),
        file,
    }
}

fn create_fifo(path: &Path) {
    let c_path = CString::new(path.as_os_str().as_bytes()).expect("fifo path has no NUL");
    // SAFETY: `c_path` is a valid NUL-terminated path inside our RAII temp directory.
    assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
}

fn all_65_c0_del_c1_controls() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for code in 0x00_u32..=0x1F {
        out.push(char::from_u32(code).expect("valid C0 scalar"));
    }
    out.push('\u{007F}');
    for code in 0x80_u32..=0x9F {
        out.push(char::from_u32(code).expect("valid C1 scalar"));
    }
    assert_eq!(out.len(), 65);
    out
}

#[test]
fn const_ioctl_constants_and_kernel_struct_layouts() {
    const { assert!(HID_MAX_DESCRIPTOR_SIZE == 4096) };
    const { assert!(HIDRAW_MAX_FEATURE_REPORT_LEN == 16_383) };
    const { assert!(HID_IOCTL_STRING_BUF_LEN == 256) };
    const { assert!(MAX_HID_STRING_CHARS + 1 == HID_IOCTL_STRING_BUF_LEN) };
    const { assert!(BIDI_ALL_17.len() == 50) }; // 1×2B (U+061C) + 16×3B (U+20xx/U+FEFF)
    const { assert!(UNICODE_WHITESPACE_ALL.len() == 25) };

    const { assert!(size_of::<RawHidrawDevinfo>() == 8) };
    const { assert!(align_of::<RawHidrawDevinfo>() == 4) };
    const { assert!(offset_of!(RawHidrawDevinfo, bustype) == 0) };
    const { assert!(offset_of!(RawHidrawDevinfo, vendor) == 4) };
    const { assert!(offset_of!(RawHidrawDevinfo, product) == 6) };

    const { assert!(size_of::<RawHidrawReportDescriptor>() == 4 + HID_MAX_DESCRIPTOR_SIZE) };
    const { assert!(offset_of!(RawHidrawReportDescriptor, size) == 0) };
    const { assert!(offset_of!(RawHidrawReportDescriptor, value) == 4) };

    // Exact Linux x86_64 `_IOC` encodings (`<asm-generic/ioctl.h>`, magic `'H'` = 0x48).
    let expected: &[IoctlPair] = &[
        (HIDIOCGRDESCSIZE, 0x8004_4801),
        (HIDIOCGRDESC, 0x9004_4802),
        (HIDIOCGRAWINFO, 0x8008_4803),
        (hidiocgrawname(HID_IOCTL_STRING_BUF_LEN), 0x8100_4804),
        (hidiocgrawphys(HID_IOCTL_STRING_BUF_LEN), 0x8100_4805),
        (hidiocsfeature(64), 0xC040_4806),
        (hidiocgfeature(64), 0xC040_4807),
        (hidiocgrawuniq(HID_IOCTL_STRING_BUF_LEN), 0x8100_4808),
        (hidiocsoutput(91), 0xC05B_480B),
    ];
    for &(actual, want) in expected {
        assert_eq!(actual as u32, want);
    }

    // `linux_ioc` masks size to 14 bits, proving why `validate_feature_report_len` is mandatory.
    assert_eq!(ioc_size(linux_ioc(0, b'H', 0x00, 0)), 0);
    assert_eq!(ioc_size(hidiocgrawphys(0)), 0);
    assert_eq!(
        ioc_size(hidiocgrawname(HID_IOCTL_STRING_BUF_LEN)),
        HID_IOCTL_STRING_BUF_LEN
    );
    assert_eq!(
        ioc_size(hidiocgrawname(HID_IOCTL_STRING_BUF_LEN + 1)),
        HID_IOCTL_STRING_BUF_LEN + 1
    );
    assert_eq!(
        ioc_size(hidiocsfeature(HIDRAW_MAX_FEATURE_REPORT_LEN)),
        HIDRAW_MAX_FEATURE_REPORT_LEN
    );
    assert_eq!(ioc_size(hidiocsfeature(HIDRAW_MAX_FEATURE_REPORT_LEN + 1)), 0);
    assert_eq!(ioc_size(hidiocsfeature(HIDRAW_MAX_FEATURE_REPORT_LEN + 2)), 1);
    assert_eq!(
        ioc_size(hidiocgfeature(HIDRAW_MAX_FEATURE_REPORT_LEN + 65)),
        64
    );
    assert_eq!(
        ioc_size(hidiocgrawname(usize::MAX)),
        HIDRAW_MAX_FEATURE_REPORT_LEN
    );

    let def_info = RawHidrawDevinfo::default();
    assert_eq!((def_info.bustype, def_info.vendor, def_info.product), (0, 0, 0));
    let def_desc = RawHidrawReportDescriptor::default();
    assert_eq!(def_desc.size, 0);
    assert!(def_desc.value.iter().all(|&b| b == 0));
}

#[test]
fn validate_feature_report_len_enforces_14bit_bounds() {
    for short in [0_usize, 1] {
        assert!(matches!(
            validate_feature_report_len(short),
            Err(RgbError::ShortTransfer { expected: 2, actual }) if actual == short
        ));
    }

    for ok in [2_usize, 3, 64, 91, HIDRAW_MAX_FEATURE_REPORT_LEN] {
        assert!(validate_feature_report_len(ok).is_ok(), "len={ok}");
    }

    for over in [
        HIDRAW_MAX_FEATURE_REPORT_LEN + 1,
        HIDRAW_MAX_FEATURE_REPORT_LEN + 2,
        32_768,
        u32::MAX as usize,
        usize::MAX,
    ] {
        assert!(matches!(
            validate_feature_report_len(over),
            Err(RgbError::OutOfRange {
                name: "hid_feature_report_len",
                value,
                min: 2,
                max,
            }) if value == over as u64 && max == HIDRAW_MAX_FEATURE_REPORT_LEN as u64
        ));
    }
}

#[test]
fn sanitize_hid_string_strips_all_17_bidi_all_65_controls_and_collapses_whitespace() {
    assert_eq!(sanitize_hid_string(""), None);
    assert_eq!(sanitize_hid_string(BIDI_ALL_17), None);

    assert_eq!(BIDI_ALL_17.chars().count(), 17);
    for ch in BIDI_ALL_17.chars() {
        let wrapped = format!("A{ch}B");
        assert_eq!(
            sanitize_hid_string(&wrapped).as_deref(),
            Some("AB"),
            "bidi U+{:04X} must be stripped without space",
            ch as u32
        );
    }

    let controls = all_65_c0_del_c1_controls();
    let all_controls_str: String = controls.iter().collect();
    assert_eq!(sanitize_hid_string(&all_controls_str), None);
    for ch in controls {
        let wrapped = format!("A{ch}B");
        let expected = if ch.is_whitespace() { "A B" } else { "AB" };
        assert_eq!(
            sanitize_hid_string(&wrapped).as_deref(),
            Some(expected),
            "control U+{:04X}",
            ch as u32
        );
    }

    let all_ws: String = UNICODE_WHITESPACE_ALL.iter().collect();
    assert_eq!(sanitize_hid_string(&all_ws), None);
    for ws in UNICODE_WHITESPACE_ALL {
        let sandwiched = format!("{ws}{ws}Razer{ws}\u{202E}{ws}V3{ws}{ws}");
        assert_eq!(
            sanitize_hid_string(&sandwiched).as_deref(),
            Some("Razer V3"),
            "whitespace U+{:04X}",
            ws as u32
        );
    }

    // Mixed dirty string and adjacent non-format scalars preserved.
    let dirty = "  Razer\u{202E}\u{0000}\n\tMouse\u{2066}   V3\u{061C}\u{200E}\u{200F}\u{2069}  ";
    assert_eq!(sanitize_hid_string(dirty).as_deref(), Some("Razer Mouse V3"));
    assert_eq!(
        sanitize_hid_string("光-RGB\u{061B}\u{2010}1").as_deref(),
        Some("光-RGB\u{061B}\u{2010}1")
    );
}

#[test]
fn sanitize_hid_string_caps_by_chars_and_trims_trailing_truncated_space() {
    let exact = "A".repeat(MAX_HID_STRING_CHARS);
    assert_eq!(sanitize_hid_string(&exact).as_deref(), Some(exact.as_str()));

    let over = "A".repeat(MAX_HID_STRING_CHARS + 40);
    let cleaned = sanitize_hid_string(&over).expect("non-empty");
    assert_eq!(cleaned.chars().count(), MAX_HID_STRING_CHARS);

    // Multi-byte UTF-8 capped strictly by char count without splitting codepoints.
    let cjk = "光".repeat(MAX_HID_STRING_CHARS + 10);
    let cjk_clean = sanitize_hid_string(&cjk).expect("non-empty");
    assert_eq!(cjk_clean.chars().count(), MAX_HID_STRING_CHARS);
    assert_eq!(cjk_clean.len(), MAX_HID_STRING_CHARS * "光".len());

    // Bidi/control chars do not consume the character cap budget.
    let with_bidi = format!("{}\u{202E}\u{0007}B", "A".repeat(MAX_HID_STRING_CHARS - 1));
    let bidi_clean = sanitize_hid_string(&with_bidi).expect("non-empty");
    assert_eq!(bidi_clean.chars().count(), MAX_HID_STRING_CHARS);
    assert!(bidi_clean.ends_with('B'));

    // Space right at the cap boundary is trimmed after truncation.
    let trailing_sp = format!("{} B", "A".repeat(MAX_HID_STRING_CHARS - 1));
    let trimmed = sanitize_hid_string(&trailing_sp).expect("non-empty");
    assert_eq!(trimmed.chars().count(), MAX_HID_STRING_CHARS - 1);
    assert!(!trimmed.ends_with(' '));
}

#[test]
fn hidraw_poll_and_write_handle_data_partial_reads_timeout_and_hup() {
    let (read_end, mut write_end) = make_pipe_pair();
    let mut reader = make_pipe_device(read_end, "virtual-hidraw-reader");
    assert_eq!(reader.device_path(), Path::new("virtual-hidraw-reader"));
    let mut buf = [0_u8; 16];

    // Timeout when no input arrives (both timed and zero-timeout non-blocking probe).
    assert!(matches!(
        reader.read_input_report(&mut buf, 20),
        Err(RgbError::Timeout { timeout_ms: 20 })
    ));
    assert!(matches!(
        reader.read_input_report(&mut buf, 0),
        Err(RgbError::Timeout { timeout_ms: 0 })
    ));

    // Readable data arrives cleanly; empty buffer returns Ok(0) without consuming bytes.
    write_end.write_all(&[1, 2, 3, 4, 5, 6]).expect("write pipe");
    let mut empty = [];
    assert_eq!(reader.read_input_report(&mut empty, 200).expect("zero read"), 0);

    // `timeout_ms == 0` performs at least one `poll(fd, 1, 0)` attempt and reads queued bytes.
    let mut zero_buf = [0_u8; 2];
    let n0 = reader
        .read_input_report(&mut zero_buf, 0)
        .expect("non-blocking read with queued bytes");
    assert_eq!(&zero_buf[..n0], &[1, 2]);

    // Partial read slices across two calls, plus `timeout_ms == -1` (infinite poll) when ready.
    let mut small = [0_u8; 2];
    let n1 = reader.read_input_report(&mut small, -1).expect("read next 2");
    assert_eq!(&small[..n1], &[3, 4]);
    let n2 = reader.read_input_report(&mut buf, 200).expect("read tail");
    assert_eq!(&buf[..n2], &[5, 6]);

    // Buffered bytes written before writer hangup (`POLLIN | POLLHUP`) drain before `BrokenPipe`.
    write_end.write_all(&[9, 8]).expect("write trailing");
    drop(write_end);
    let n3 = reader.read_input_report(&mut buf, 200).expect("drain trailing");
    assert_eq!(&buf[..n3], &[9, 8]);
    match reader.read_input_report(&mut buf, 200) {
        Err(RgbError::HidIo { source, .. }) => {
            assert_eq!(source.kind(), ErrorKind::BrokenPipe);
        }
        other => panic!("expected BrokenPipe on POLLHUP, got {other:?}"),
    }

    // `write_output_report` writes cleanly and surfaces `BrokenPipe` when reader drops.
    let (r2, w2) = make_pipe_pair();
    let mut writer = make_pipe_device(w2, "virtual-hidraw-writer");
    assert_eq!(writer.write_output_report(&[0x00, 0xAA, 0x55]).expect("write"), 3);
    let mut rx = [0_u8; 3];
    let mut r2 = r2;
    r2.read_exact(&mut rx).expect("read back");
    assert_eq!(rx, [0x00, 0xAA, 0x55]);
    drop(r2);
    assert!(matches!(
        writer.write_output_report(&[0x00, 0x01]),
        Err(RgbError::HidIo { source, .. }) if source.kind() == ErrorKind::BrokenPipe
    ));
}

#[test]
fn hidraw_feature_and_info_ioctls_guard_lengths_and_fail_cleanly_on_pipe() {
    let (read_end, _write_end) = make_pipe_pair();
    let mut dev = make_pipe_device(read_end, "virtual-hidraw-ioctl");

    // Length guards reject short/overlong buffers before issuing any ioctl syscall.
    let mut one = [0_u8; 1];
    assert!(matches!(
        dev.send_feature_report(&[]),
        Err(RgbError::ShortTransfer { expected: 2, actual: 0 })
    ));
    assert!(matches!(
        dev.send_feature_report(&one),
        Err(RgbError::ShortTransfer { expected: 2, actual: 1 })
    ));
    assert!(matches!(
        dev.get_feature_report(&mut []),
        Err(RgbError::ShortTransfer { expected: 2, actual: 0 })
    ));
    assert!(matches!(
        dev.get_feature_report(&mut one),
        Err(RgbError::ShortTransfer { expected: 2, actual: 1 })
    ));

    let too_big = vec![0_u8; HIDRAW_MAX_FEATURE_REPORT_LEN + 1];
    assert!(matches!(
        dev.send_feature_report(&too_big),
        Err(RgbError::OutOfRange { name: "hid_feature_report_len", .. })
    ));
    let mut too_big_mut = too_big;
    assert!(matches!(
        dev.get_feature_report(&mut too_big_mut),
        Err(RgbError::OutOfRange { name: "hid_feature_report_len", .. })
    ));

    // Valid-length ioctls on a non-hidraw pipe fail cleanly with `RgbError::Ioctl`.
    let mut report = [0_u8; 8];
    assert!(matches!(
        dev.send_feature_report(&report),
        Err(RgbError::Ioctl { op: "HIDIOCSFEATURE", .. })
    ));
    assert!(matches!(
        dev.get_feature_report(&mut report),
        Err(RgbError::Ioctl { op: "HIDIOCGFEATURE", .. })
    ));
    assert!(matches!(
        dev.query_read_only_info(),
        Err(RgbError::Ioctl { op: "HIDIOCGRAWINFO", .. })
    ));
    assert!(matches!(
        dev.read_report_descriptor_ioctl(),
        Err(RgbError::Ioctl { op: "HIDIOCGRDESCSIZE", .. })
    ));
}

#[test]
fn open_guards_reject_missing_regular_dir_symlink_and_fifo_without_blocking() {
    let dir = TempDir::new("open-guards");

    // Non-existent path -> DeviceNotFound.
    let missing = dir.path().join("does-not-exist");
    assert!(matches!(
        HidrawDevice::open_read_only(&missing),
        Err(RgbError::DeviceNotFound(_))
    ));
    assert!(matches!(
        HidrawDevice::open_read_write(&missing),
        Err(RgbError::DeviceNotFound(_))
    ));

    // Regular file -> rejected by `is_char_device()` check (InvalidInput).
    let reg = dir.path().join("regular-file");
    fs::write(&reg, b"not-hidraw").expect("write regular file");
    for res in [HidrawDevice::open_read_only(&reg), HidrawDevice::open_read_write(&reg)] {
        assert!(matches!(
            res,
            Err(RgbError::HidIo { source, .. }) if source.kind() == ErrorKind::InvalidInput
        ));
    }

    // Directory -> rejected without panicking.
    assert!(matches!(
        HidrawDevice::open_read_only(dir.path()),
        Err(RgbError::HidIo { .. })
    ));
    assert!(matches!(
        HidrawDevice::open_read_write(dir.path()),
        Err(RgbError::HidIo { .. })
    ));

    // Symlink to regular file and dangling symlink -> `O_NOFOLLOW` fails with `ELOOP`.
    let link_reg = dir.path().join("link-to-reg");
    symlink(&reg, &link_reg).expect("symlink regular");
    let link_dangling = dir.path().join("link-dangling");
    symlink(&missing, &link_dangling).expect("symlink dangling");
    for target in [&link_reg, &link_dangling] {
        for res in [HidrawDevice::open_read_only(target), HidrawDevice::open_read_write(target)] {
            assert!(matches!(
                res,
                Err(RgbError::HidIo { source, .. }) if source.raw_os_error() == Some(libc::ELOOP)
            ));
        }
    }

    // FIFO -> `O_NONBLOCK` prevents hanging; `is_char_device()` rejects with `InvalidInput`.
    let fifo = dir.path().join("fake-hidraw-fifo");
    create_fifo(&fifo);
    assert!(matches!(
        HidrawDevice::open_read_only(&fifo),
        Err(RgbError::HidIo { source, .. }) if source.kind() == ErrorKind::InvalidInput
    ));
    assert!(matches!(
        HidrawDevice::open_read_write(&fifo),
        Err(RgbError::HidIo { source, .. }) if source.kind() == ErrorKind::InvalidInput
    ));
}

#[test]
fn format_hex_recorded_packet_mock_transport_and_ioctl_info_serde() {
    assert_eq!(format_hex_bytes(&[]), "");
    assert_eq!(format_hex_bytes(&[0x00]), "00");
    assert_eq!(
        format_hex_bytes(&[0x00, 0x0A, 0x7F, 0x80, 0xFF]),
        "00 0a 7f 80 ff"
    );

    let empty_pkt = RecordedPacket::new(HidTransferKind::InputReport, &[]);
    assert_eq!((empty_pkt.report_id, empty_pkt.len), (0, 0));
    assert_eq!(empty_pkt.bytes_hex, "");

    let pkt = RecordedPacket::new(HidTransferKind::SetFeatureReport, &[0xEC, 0x35, 0x00]);
    assert_eq!((pkt.report_id, pkt.len), (0xEC, 3));
    assert_eq!(pkt.bytes_hex, "ec 35 00");
    let pkt_json = serde_json::to_value(&pkt).expect("serialize RecordedPacket");
    assert_eq!(pkt_json["kind"], "set_feature_report");
    assert!(pkt_json.get("bytes").is_none());

    // MockHidTransport + `&mut T` blanket HidTransport impl.
    let mut mock = MockHidTransport::new("virtual-mock-0");
    assert_eq!(mock.device_path(), Path::new("virtual-mock-0"));
    mock.push_input_reply(vec![0x01, 0x02, 0x03, 0x04, 0x05]);
    mock.push_feature_reply(vec![0x09, 0x0A, 0x0B]);

    let transport = &mut mock;
    assert_eq!(transport.write_output_report(&[0x02, 0xFF]).expect("out"), 2);
    assert_eq!(transport.send_feature_report(&[0x00, 0x11, 0x22]).expect("feat"), 3);

    let mut in_buf = [0_u8; 3];
    assert_eq!(transport.read_input_report(&mut in_buf, 50).expect("in"), 3);
    assert_eq!(in_buf, [0x01, 0x02, 0x03]);
    assert!(matches!(
        transport.read_input_report(&mut in_buf, 77),
        Err(RgbError::Timeout { timeout_ms: 77 })
    ));

    let mut feat_buf = [0_u8; 2];
    assert_eq!(transport.get_feature_report(&mut feat_buf).expect("gfeat"), 2);
    assert_eq!(feat_buf, [0x09, 0x0A]);
    assert!(matches!(
        transport.get_feature_report(&mut feat_buf),
        Err(RgbError::Timeout { timeout_ms: 0 })
    ));

    assert_eq!(mock.sent.len(), 2);
    assert_eq!(mock.sent[0].kind, HidTransferKind::OutputReport);
    assert_eq!(mock.sent[1].kind, HidTransferKind::SetFeatureReport);

    // HidrawIoctlInfo serde round-trip.
    let info = HidrawIoctlInfo {
        bustype: 0x0003,
        vendor_id: 0x1532,
        product_id: 0x00B6,
        raw_name: Some("Razer Mouse".to_string()),
        raw_phys: None,
        raw_uniq: Some("ABC-123".to_string()),
        report_descriptor_size: 128,
    };
    let json = serde_json::to_string(&info).expect("serialize HidrawIoctlInfo");
    let decoded: HidrawIoctlInfo = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(decoded, info);
}
