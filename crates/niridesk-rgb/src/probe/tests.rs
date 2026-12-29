//! Unit tests for `probe` sysfs safety bounds, parsing, classification, permissions, and discovery.
//!
//! Uses isolated RAII temporary directories and synthetic sysfs trees; never touches live
//! `/dev/hidraw*`, GTK display, or process environment variables.

use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::descriptor::{HidReportKind, parse_report_descriptor};
use crate::ene_argb::{ENE_MS_ARGB_PID, ENE_VID};
use crate::razer::{
    RAZER_DA_V3_HYPERSPEED_WIRED_PID, RAZER_DA_V3_HYPERSPEED_WIRELESS_PID, RAZER_VID,
};
use crate::sanitize::BIDI_ALL_17;

use super::classify::classify_device;
use super::discover::probe_hidraw_devices_from;
use super::sysfs::{
    MAX_SYSFS_ATTR_BYTES, inspect_permissions, parse_hid_id, parse_phys_input_index, parse_uevent,
    read_hex_u8, read_sysfs_bytes_bounded, read_trimmed, sanitize_sysfs_text,
};
use super::types::{
    AccessStatus, DevicePermissions, KnownDriver, MAXSUN_COMPANION_PID, MAXSUN_COMPANION_VID,
};

static NEXT_TMP_ID: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory scoped by PID and monotonic counter.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("nd-rgb-{label}-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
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

fn perms_with_status(status: AccessStatus) -> DevicePermissions {
    DevicePermissions {
        mode_octal: Some("0600".to_string()),
        has_posix_acl: status == AccessStatus::ReadWrite,
        readable: matches!(status, AccessStatus::ReadOnly | AccessStatus::ReadWrite),
        writable: status == AccessStatus::ReadWrite,
        status,
    }
}

/// Synthetic HID descriptor: vendor usage page `0xFF72`, Report ID `0xEC`, 64B Output report.
fn ene_report_descriptor_bytes() -> Vec<u8> {
    vec![
        0x06, 0x72, 0xFF, // Usage Page (0xFF72)
        0x09, 0x01, // Usage (0x01)
        0xA1, 0x01, // Collection (Application)
        0x85, 0xEC, // Report ID (0xEC)
        0x09, 0x02, // Usage (0x02)
        0x15, 0x00, // Logical Minimum (0)
        0x26, 0xFF, 0x00, // Logical Maximum (255)
        0x75, 0x08, // Report Size (8)
        0x95, 0x40, // Report Count (64)
        0x91, 0x02, // Output (Data,Var,Abs)
        0xC0, // End Collection
    ]
}

/// Synthetic HID descriptor: vendor usage page `0xFF00`, unnumbered 90B Feature report.
fn razer_90b_feature_descriptor_bytes() -> Vec<u8> {
    vec![
        0x06, 0x00, 0xFF, // Usage Page (0xFF00)
        0x09, 0x01, // Usage (0x01)
        0xA1, 0x01, // Collection (Application)
        0x09, 0x02, // Usage (0x02)
        0x15, 0x00, // Logical Minimum (0)
        0x26, 0xFF, 0x00, // Logical Maximum (255)
        0x75, 0x08, // Report Size (8)
        0x95, 0x5A, // Report Count (90)
        0xB1, 0x02, // Feature (Data,Var,Abs)
        0xC0, // End Collection
    ]
}

/// Synthetic HID descriptor: unnumbered 8B Input report (for Maxsun companion note).
fn unnumbered_8b_input_descriptor_bytes() -> Vec<u8> {
    vec![
        0x06, 0x00, 0xFF, // Usage Page (0xFF00)
        0x09, 0x01, // Usage (0x01)
        0xA1, 0x01, // Collection (Application)
        0x09, 0x02, // Usage (0x02)
        0x75, 0x08, // Report Size (8)
        0x95, 0x08, // Report Count (8)
        0x81, 0x02, // Input (Data,Var,Abs)
        0xC0, // End Collection
    ]
}

#[test]
fn sanitize_sysfs_text_strips_all_17_bidi_all_65_controls_and_collapses_18_unicode_ws() {
    // 1. All 17 canonical Bidi / invisible format scalars must vanish without injecting spaces.
    assert_eq!(BIDI_ALL_17.chars().count(), 17);
    for ch in BIDI_ALL_17.chars() {
        let input = format!("Ra{ch}zer");
        assert_eq!(
            sanitize_sysfs_text(&input),
            "Razer",
            "Bidi/format U+{:04X} was not stripped cleanly",
            ch as u32
        );
    }
    assert_eq!(sanitize_sysfs_text(BIDI_ALL_17), "");

    // 2. All 65 Unicode control characters (U+0000..=U+001F, U+007F..=U+009F).
    // Whitespace controls (\t, \n, \x0B, \x0C, \r, U+0085) collapse to a single space;
    // the remaining 59 controls are stripped without inserting spaces.
    let controls: Vec<char> = ('\u{0000}'..='\u{001F}')
        .chain('\u{007F}'..='\u{009F}')
        .collect();
    assert_eq!(controls.len(), 65);
    for ch in controls {
        assert!(
            ch.is_control(),
            "expected U+{:04X} to be control",
            ch as u32
        );
        let input = format!("A{ch}B");
        let expected = if ch.is_whitespace() { "A B" } else { "AB" };
        assert_eq!(
            sanitize_sysfs_text(&input),
            expected,
            "control U+{:04X} produced unexpected result",
            ch as u32
        );
    }

    // 3. All 18 non-control Unicode whitespace scalars collapse to a single ASCII space
    // and are trimmed at the outer edges.
    let unicode_ws_18: [char; 18] = [
        '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
        '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
        '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
    ];
    for ch in unicode_ws_18 {
        assert!(
            ch.is_whitespace() && !ch.is_control(),
            "expected U+{:04X} to be non-control whitespace",
            ch as u32
        );
        assert_eq!(
            sanitize_sysfs_text(&format!("{ch}{ch}ENE{ch}\u{202E}{ch}ARGB{ch}")),
            "ENE ARGB",
            "whitespace U+{:04X} did not collapse/trim properly",
            ch as u32
        );
    }

    // Mixed run of CJK, punctuation, Bidi, controls, and Unicode whitespace.
    assert_eq!(
        sanitize_sysfs_text("  \u{3000}\u{200B}灯效\x07\u{0085}\u{2066}Controller-1\r\n\u{FEFF}  "),
        "灯效 Controller-1"
    );
}

#[test]
fn read_trimmed_bounds_nonblock_symlinks_utf8_and_hex_edges() {
    let dir = TempDir::new("probe-io");

    // Bidi + control + newline sanitization via file read.
    let poisoned = dir.path().join("product");
    fs::write(
        &poisoned,
        format!("  \t\u{202E}Razer\n\u{0085}Death\x07Adder{BIDI_ALL_17}\x00  "),
    )
    .unwrap();
    assert_eq!(read_trimmed(&poisoned).as_deref(), Some("Razer DeathAdder"));

    // Sysfs symlinks must resolve cleanly (no `O_NOFOLLOW`); dangling symlinks yield None.
    let link = dir.path().join("product-link");
    symlink(&poisoned, &link).unwrap();
    assert_eq!(read_trimmed(&link).as_deref(), Some("Razer DeathAdder"));
    let dangling = dir.path().join("dangling");
    symlink(dir.path().join("missing-target"), &dangling).unwrap();
    assert_eq!(read_trimmed(&dangling), None);

    // Exact cap succeeds; cap + 1 is rejected.
    let exact = dir.path().join("exact");
    let cap = MAX_SYSFS_ATTR_BYTES as usize;
    fs::write(&exact, "x".repeat(cap)).unwrap();
    assert_eq!(read_trimmed(&exact).map(|s| s.len()), Some(cap));
    let big = dir.path().join("big");
    fs::write(&big, "a".repeat(cap + 1)).unwrap();
    assert_eq!(read_sysfs_bytes_bounded(&big, MAX_SYSFS_ATTR_BYTES), None);
    assert_eq!(read_trimmed(&big), None);

    // Empty / whitespace-control-only files yield None.
    let empty = dir.path().join("empty");
    fs::write(&empty, "").unwrap();
    assert_eq!(read_trimmed(&empty), None);
    let only_ctrl = dir.path().join("only_ctrl");
    fs::write(&only_ctrl, format!(" \t\n\u{00A0}{BIDI_ALL_17}\x07")).unwrap();
    assert_eq!(read_trimmed(&only_ctrl), None);

    // Invalid UTF-8 yields Some(bytes) for raw reader and None for text reader.
    let bad_utf8 = dir.path().join("bad_utf8");
    fs::write(&bad_utf8, [0xFF, 0xFE, 0x80]).unwrap();
    assert_eq!(
        read_sysfs_bytes_bounded(&bad_utf8, MAX_SYSFS_ATTR_BYTES).as_deref(),
        Some(&[0xFF, 0xFE, 0x80][..])
    );
    assert_eq!(read_trimmed(&bad_utf8), None);

    // Directories are rejected by `is_file()`.
    let subdir = dir.path().join("subdir");
    fs::create_dir_all(&subdir).unwrap();
    assert_eq!(read_trimmed(&subdir), None);

    // FIFOs do not block under `O_NONBLOCK` and are rejected by `is_file()`.
    let fifo = dir.path().join("fifo");
    let c_fifo = CString::new(fifo.as_os_str().as_bytes()).unwrap();
    // SAFETY: `c_fifo` is a valid NUL-terminated path inside our RAII temp directory.
    let mk = unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) };
    assert_eq!(mk, 0);
    assert_eq!(read_trimmed(&fifo), None);

    // Valid and invalid hex attribute parsing.
    let hex = dir.path().join("bInterfaceNumber");
    for (raw, expected) in [
        ("0x00\n", Some(0x00)),
        ("0x03\r\n", Some(0x03)),
        ("0xff\n", Some(0xFF)),
        ("01\n", Some(0x01)),
        ("FF\n", Some(0xFF)),
        ("0x100\n", None),
        ("zz\n", None),
        ("\n", None),
        ("0X03\n", Some(0x03)),
        ("0XFF\n", Some(0xFF)),
        ("0x0x0a\n", None),
        ("0X0X0a\n", None),
        ("0x\n", None),
    ] {
        fs::write(&hex, raw).unwrap();
        assert_eq!(read_hex_u8(&hex), expected, "raw={raw:?}");
    }
}

#[test]
fn parse_uevent_hid_id_and_phys_index_cover_boundaries_and_quirks() {
    let raw = "DRIVER = hid-generic\r\n\
HID_ID=0003:00000CF2:00007750\r\n\
HID_NAME=ENE MS-ARGB\r\n\
HID_PHYS=usb-0000:00:14.0-2/input1\r\n\
HID_UNIQ=\r\n\
MODALIAS=hid:b0003g0001v00000CF2p00007750=extra\r\n\
UNKNOWN_KEY=ignored\r\n\
NO_EQUALS_LINE\r\n\
DRIVER=usbhid\r\n";
    let parsed = parse_uevent(raw);
    assert_eq!(parsed.driver.as_deref(), Some("usbhid")); // duplicate key: last wins
    assert_eq!(parsed.hid_id.as_deref(), Some("0003:00000CF2:00007750"));
    assert_eq!(parsed.hid_name.as_deref(), Some("ENE MS-ARGB"));
    assert_eq!(
        parsed.hid_phys.as_deref(),
        Some("usb-0000:00:14.0-2/input1")
    );
    assert_eq!(parsed.hid_uniq, None);
    assert_eq!(
        parsed.modalias.as_deref(),
        Some("hid:b0003g0001v00000CF2p00007750=extra")
    );

    assert_eq!(parse_uevent(""), Default::default());

    // `parse_hid_id` valid & boundary cases.
    assert_eq!(
        parse_hid_id(" 0003:00000cf2:00007750 "),
        Some((0x0003, ENE_VID, ENE_MS_ARGB_PID))
    );
    assert_eq!(
        parse_hid_id("FFFF:0000FFFF:0000FFFF"),
        Some((u16::MAX, u16::MAX, u16::MAX))
    );
    assert_eq!(parse_hid_id(""), None);
    assert_eq!(parse_hid_id("0003:00000CF2"), None);
    assert_eq!(parse_hid_id("0003:ZZZZ:7750"), None);
    assert_eq!(parse_hid_id("10000:00000CF2:00007750"), None); // bus overflows u16
    assert_eq!(parse_hid_id("0003:100000000:00007750"), None); // vid overflows u32
    assert_eq!(parse_hid_id("0003:00000CF2:100000000"), None); // pid overflows u32

    // Extra `:segment` and VID/PID values > 0xFFFF must be rejected instead of ignored/truncated.
    assert_eq!(parse_hid_id("0003:00000CF2:00007750:EXTRA"), None);
    assert_eq!(parse_hid_id("0003:00000CF2:00007750:"), None);
    assert_eq!(parse_hid_id("0003:00010CF2:00007750"), None);
    assert_eq!(parse_hid_id("0003:00000CF2:00017750"), None);
    assert_eq!(parse_hid_id("0003:00010CF2:00017750"), None);

    // `parse_phys_input_index` valid & boundary cases.
    assert_eq!(parse_phys_input_index(Some("usb-0/input0")), Some(0));
    assert_eq!(parse_phys_input_index(Some("usb-0/input255")), Some(255));
    assert_eq!(parse_phys_input_index(Some("usb-0/input256")), None);
    assert_eq!(parse_phys_input_index(Some("usb-0/input-1")), None);
    assert_eq!(parse_phys_input_index(Some("usb-0/input1/input3")), Some(3));
    assert_eq!(parse_phys_input_index(Some("usb-0/input1/")), None);
    assert_eq!(parse_phys_input_index(Some("usb-0000:00:14.0-2")), None);
    assert_eq!(parse_phys_input_index(None), None);
    // Missing `"/input"` prefix must return `None` even for numeric strings.
    assert_eq!(parse_phys_input_index(Some("12")), None);
    assert_eq!(parse_phys_input_index(Some("input12")), None);
}

#[test]
fn inspect_permissions_handles_missing_and_mode_bits() {
    let dir = TempDir::new("probe-perms");

    let missing = inspect_permissions(&dir.path().join("nonexistent"));
    assert_eq!(missing.status, AccessStatus::MissingNode);
    assert_eq!(missing.mode_octal, None);
    assert!(!missing.readable);
    assert!(!missing.writable);
    assert!(!missing.has_posix_acl);

    let rw_file = dir.path().join("rw_node");
    fs::write(&rw_file, b"").unwrap();
    fs::set_permissions(&rw_file, fs::Permissions::from_mode(0o600)).unwrap();
    let rw_perms = inspect_permissions(&rw_file);
    assert_eq!(rw_perms.mode_octal.as_deref(), Some("0600"));
    assert!(rw_perms.readable);
    assert!(rw_perms.writable);
    assert_eq!(rw_perms.status, AccessStatus::ReadWrite);

    // Non-root permission states (root ignores DAC read/write bits).
    // SAFETY: `geteuid(2)` is a lock-free, always-succeeding read-only query.
    let is_root = unsafe { libc::geteuid() } == 0;
    if !is_root {
        let ro_file = dir.path().join("ro_node");
        fs::write(&ro_file, b"").unwrap();
        fs::set_permissions(&ro_file, fs::Permissions::from_mode(0o444)).unwrap();
        let ro_perms = inspect_permissions(&ro_file);
        assert_eq!(ro_perms.mode_octal.as_deref(), Some("0444"));
        assert_eq!(ro_perms.status, AccessStatus::ReadOnly);

        let none_file = dir.path().join("none_node");
        fs::write(&none_file, b"").unwrap();
        fs::set_permissions(&none_file, fs::Permissions::from_mode(0o000)).unwrap();
        let none_perms = inspect_permissions(&none_file);
        assert_eq!(none_perms.mode_octal.as_deref(), Some("0000"));
        assert_eq!(none_perms.status, AccessStatus::RootOnlyNeedsUdev);
        // Restore writable mode so teardown never trips on restrictive permissions.
        let _ = fs::set_permissions(&none_file, fs::Permissions::from_mode(0o600));
    }
}

#[test]
fn classify_device_uses_report_descriptors_and_known_driver_helpers_roundtrip() {
    let rw = perms_with_status(AccessStatus::ReadWrite);
    let root_only = perms_with_status(AccessStatus::RootOnlyNeedsUdev);

    let ene_desc = parse_report_descriptor(&ene_report_descriptor_bytes()).unwrap();
    assert!(ene_desc.has_usage_page(0xFF72));
    assert!(ene_desc.find_report(0xEC, HidReportKind::Output).is_some());

    // ENE matched by descriptor even on interface 0.
    let (driver, is_ctrl, note) =
        classify_device(ENE_VID, ENE_MS_ARGB_PID, Some(0), Some(&ene_desc), &rw);
    assert_eq!(driver, KnownDriver::EneMsArgb);
    assert!(!is_ctrl);
    assert!(note.as_deref().unwrap().contains("0xFF72"));

    // Neither interface number nor USB product identity can replace a descriptor.
    let (_, is_ctrl_0, note_0) = classify_device(ENE_VID, ENE_MS_ARGB_PID, Some(0), None, &rw);
    assert!(!is_ctrl_0);
    assert!(note_0.as_deref().unwrap().contains("0cf2:7750"));
    let (_, is_ctrl_1, _) = classify_device(ENE_VID, ENE_MS_ARGB_PID, Some(1), None, &rw);
    assert!(!is_ctrl_1);

    // A matching report descriptor only permits interface zero.
    let razer_desc = parse_report_descriptor(&razer_90b_feature_descriptor_bytes()).unwrap();
    assert!(razer_desc.has_feature_report_of_len(90));
    let (driver, is_ctrl, note) = classify_device(
        RAZER_VID,
        RAZER_DA_V3_HYPERSPEED_WIRELESS_PID,
        Some(0),
        Some(&razer_desc),
        &root_only,
    );
    assert_eq!(driver, KnownDriver::RazerDeathAdderV3HyperSpeed);
    assert!(is_ctrl);
    for interface in [None, Some(1), Some(2)] {
        assert!(
            !classify_device(
                RAZER_VID,
                RAZER_DA_V3_HYPERSPEED_WIRELESS_PID,
                interface,
                Some(&razer_desc),
                &rw
            )
            .1
        );
    }
    assert!(note.as_deref().unwrap().contains("Wireless"));
    assert!(note.as_deref().unwrap().contains("no access"));

    // An accessible mouse interface alone cannot prove the protocol.
    let (_, is_ctrl, note) = classify_device(
        RAZER_VID,
        RAZER_DA_V3_HYPERSPEED_WIRED_PID,
        Some(0),
        None,
        &rw,
    );
    assert!(!is_ctrl);
    let note = note.unwrap();
    assert!(note.contains("Wired"));
    assert!(!note.contains("root-only"));

    // Razer wired auxiliary interface 2 without descriptor.
    let (_, is_ctrl, note) = classify_device(
        RAZER_VID,
        RAZER_DA_V3_HYPERSPEED_WIRED_PID,
        Some(2),
        None,
        &rw,
    );
    assert!(!is_ctrl);
    assert!(note.as_deref().unwrap().contains("auxiliary"));

    // Maxsun companion stays read-only with and without descriptor.
    let maxsun_desc = parse_report_descriptor(&unnumbered_8b_input_descriptor_bytes()).unwrap();
    let (driver, is_ctrl, note) = classify_device(
        MAXSUN_COMPANION_VID,
        MAXSUN_COMPANION_PID,
        Some(0),
        Some(&maxsun_desc),
        &rw,
    );
    assert_eq!(driver, KnownDriver::MaxsunCompanionHid);
    assert!(!is_ctrl);
    assert!(note.as_deref().unwrap().contains("8B unnumbered report"));

    let (_, is_ctrl, note) = classify_device(
        MAXSUN_COMPANION_VID,
        MAXSUN_COMPANION_PID,
        Some(0),
        None,
        &rw,
    );
    assert!(!is_ctrl);
    assert!(
        note.as_deref()
            .unwrap()
            .contains("undocumented HID endpoint")
    );

    // Unknown VID/PID never matches even with a valid ENE descriptor.
    assert_eq!(
        classify_device(0x1234, 0x5678, Some(1), Some(&ene_desc), &rw),
        (KnownDriver::Unknown, false, None)
    );

    // `KnownDriver` string helpers and serde round-trip.
    for (variant, slug) in [
        (KnownDriver::EneMsArgb, "ene_ms_argb"),
        (
            KnownDriver::RazerDeathAdderV3HyperSpeed,
            "razer_deathadder_v3_hyperspeed",
        ),
        (KnownDriver::MaxsunCompanionHid, "maxsun_companion_hid"),
        (KnownDriver::Unknown, "unknown"),
    ] {
        assert_eq!(variant.as_str(), slug);
        assert!(!variant.display_name().is_empty());
        let json = serde_json::to_string(&variant).unwrap();
        assert_eq!(json, format!("\"{slug}\""));
        let decoded: KnownDriver = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, variant);
    }
}

#[test]
fn probe_hidraw_devices_from_reads_usb_parents_descriptor_and_sorts_numerically() {
    let dir = TempDir::new("probe-sort");
    let missing = dir.path().join("does-not-exist");
    assert!(
        probe_hidraw_devices_from(&missing, dir.path(), false)
            .unwrap()
            .is_empty()
    );

    let sysfs = dir.path().join("sys");
    let dev = dir.path().join("dev");
    fs::create_dir_all(&sysfs).unwrap();
    fs::create_dir_all(&dev).unwrap();

    // Non-hidraw entry must be ignored.
    fs::create_dir_all(sysfs.join("ignored-entry")).unwrap();

    // Build realistic USB parent hierarchy:
    //   usb/1-1/{manufacturer,product}
    //   usb/1-1/1-1:1.0/{bInterfaceNumber,bInterfaceClass,bInterfaceSubClass,bInterfaceProtocol}
    //   usb/1-1/1-1:1.0/0003:0CF2:7750.0001/{uevent,report_descriptor}
    let usb_dev = dir.path().join("usb/1-1");
    let usb_iface = usb_dev.join("1-1:1.0");
    let hid_dev = usb_iface.join("0003:0CF2:7750.0001");
    fs::create_dir_all(&hid_dev).unwrap();
    fs::write(usb_dev.join("manufacturer"), "\u{202E}ENE\x07 Tech\n").unwrap();
    fs::write(usb_dev.join("product"), "MS-ARGB\u{200B} Hub\r\n").unwrap();
    fs::write(usb_iface.join("bInterfaceNumber"), "00\n").unwrap();
    fs::write(usb_iface.join("bInterfaceClass"), "03\n").unwrap();
    fs::write(usb_iface.join("bInterfaceSubClass"), "00\n").unwrap();
    fs::write(usb_iface.join("bInterfaceProtocol"), "00\n").unwrap();
    fs::write(
        hid_dev.join("uevent"),
        "DRIVER=hid-generic\nHID_ID=0003:00000CF2:00007750\nHID_PHYS=usb-0000:00:14.0-1/input0\n",
    )
    .unwrap();
    fs::write(
        hid_dev.join("report_descriptor"),
        ene_report_descriptor_bytes(),
    )
    .unwrap();

    fs::create_dir_all(sysfs.join("hidraw2")).unwrap();
    symlink(&hid_dev, sysfs.join("hidraw2/device")).unwrap();

    for (name, uevent) in [
        (
            "hidraw10",
            "HID_ID=0003:00001234:00005678\nHID_NAME=Generic Ten\n",
        ),
        (
            "hidraw0",
            "HID_ID=0003:00001532:000000C5\nHID_PHYS=usb-0/input0\n",
        ),
        ("hidraw4294967296", "HID_ID=0003:00000416:00005021\n"),
        ("hidrawX", "HID_ID=0003:00000416:00005021\n"),
    ] {
        let dev_dir = sysfs.join(name).join("device");
        fs::create_dir_all(&dev_dir).unwrap();
        fs::write(dev_dir.join("uevent"), uevent).unwrap();
    }

    let found = probe_hidraw_devices_from(&sysfs, &dev, false).unwrap();
    let names: Vec<&str> = found.iter().map(|d| d.hidraw_name.as_str()).collect();
    // Ignore overflow, non-numeric names and aliases.
    assert_eq!(names, ["hidraw0", "hidraw2", "hidraw10"]);
    assert!(found.iter().all(|d| d.control.is_none()));
    assert_eq!(
        found,
        probe_hidraw_devices_from(&sysfs, &dev, true).unwrap()
    );

    // HID_PHYS is for display only. No report descriptor means no command.
    assert_eq!(found[0].driver, KnownDriver::RazerDeathAdderV3HyperSpeed);
    assert!(!found[0].is_control_interface);
    assert_eq!(found[0].interface_number, Some(0));
    assert_eq!(found[0].ioctl_info, None);

    // hidraw2: ENE verified from symlinked USB parent + sysfs report_descriptor (even on iface 0).
    let ene = &found[1];
    assert_eq!(ene.driver, KnownDriver::EneMsArgb);
    assert!(!ene.is_control_interface);
    assert!(ene.open_control(KnownDriver::EneMsArgb).is_err());
    assert_eq!(ene.usb_manufacturer.as_deref(), Some("ENE Tech"));
    assert_eq!(ene.usb_product.as_deref(), Some("MS-ARGB Hub"));
    assert_eq!(ene.interface_number, Some(0));
    assert_eq!(ene.interface_class, Some(0x03));
    assert_eq!(ene.interface_subclass, Some(0x00));
    assert_eq!(ene.interface_protocol, Some(0x00));
    assert!(ene.report_descriptor.is_some());
    assert_eq!(ene.permissions.status, AccessStatus::MissingNode);
    assert_eq!(ene.ioctl_info, None);

    // hidraw10: unknown generic device.
    assert_eq!(found[2].vid_pid, "1234:5678");
    assert_eq!(found[2].driver, KnownDriver::Unknown);
    assert!(!found[2].is_control_interface);
}

#[test]
fn reject_shape_mismatches_even_on_known_interfaces() {
    let permissions = DevicePermissions {
        mode_octal: None,
        has_posix_acl: false,
        readable: true,
        writable: true,
        status: AccessStatus::ReadWrite,
    };
    let mut ene = parse_report_descriptor(&ene_report_descriptor_bytes()).unwrap();
    for mismatch in ["short", "page", "direction", "id"] {
        let saved = ene.clone();
        match mismatch {
            "short" => ene.reports[0].bit_length -= 1,
            "page" => ene.reports[0].usage_pages.clear(),
            "direction" => ene.reports[0].kind = HidReportKind::Input,
            _ => ene.reports[0].report_id = 0xed,
        }
        assert!(!classify_device(ENE_VID, ENE_MS_ARGB_PID, Some(1), Some(&ene), &permissions).1);
        ene = saved;
    }
    let mut mouse = parse_report_descriptor(&razer_90b_feature_descriptor_bytes()).unwrap();
    for pid in [
        RAZER_DA_V3_HYPERSPEED_WIRED_PID,
        RAZER_DA_V3_HYPERSPEED_WIRELESS_PID,
    ] {
        for mismatch in ["short", "numbered", "page", "direction"] {
            let saved = mouse.clone();
            match mismatch {
                "short" => mouse.reports[0].bit_length -= 1,
                "page" => mouse.reports[0].usage_pages.clear(),
                "direction" => mouse.reports[0].kind = HidReportKind::Output,
                _ => mouse.uses_numbered_reports = true,
            }
            assert!(!classify_device(RAZER_VID, pid, Some(0), Some(&mouse), &permissions).1);
            mouse = saved;
        }
    }
}

#[test]
fn incomplete_discovery_never_exposes_a_partial_selection() {
    let root = TempDir::new("hidraw-overflow");
    for index in 0..=1024 {
        fs::write(root.path().join(format!("hidraw{index}")), b"").unwrap();
    }
    assert!(probe_hidraw_devices_from(root.path(), root.path(), false).is_err());
}
