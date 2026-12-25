//! 100% read-only Linux `/sys/class/hidraw` device discovery & permission inspection.
//!
//! Hardware Safety Iron Rule:
//! `probe` ONLY reads `/sys/class/hidraw/*/device/{uevent,report_descriptor}`, parent USB
//! sysfs attributes, `/dev/hidraw*` filesystem metadata/ACL, and safe `O_RDONLY` ioctls
//! (`HIDIOCGRAWINFO`, `HIDIOCGRDESCSIZE`, `HIDIOCGRAWNAME/PHYS/UNIQ`).
//! It NEVER opens a device for writing and NEVER transmits a single byte to hardware.

use std::ffi::CString;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::descriptor::{ParsedReportDescriptor, parse_report_descriptor};
use crate::ene_argb::{ENE_MS_ARGB_PID, ENE_REPORT_ID, ENE_USAGE_PAGE, ENE_VID};
use crate::error::RgbError;
use crate::hidraw::{HID_MAX_DESCRIPTOR_SIZE, HidrawDevice, HidrawIoctlInfo};

/// Hard cap for reading `/sys/class/hidraw/*/device/uevent`.
const MAX_SYSFS_UEVENT_BYTES: u64 = 16 * 1024;
/// Hard cap for reading small sysfs attributes (`manufacturer`, `product`, `bInterface*`).
const MAX_SYSFS_ATTR_BYTES: u64 = 4096;

fn read_sysfs_bytes_bounded(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    // Open with `O_NONBLOCK` and intentionally WITHOUT `O_NOFOLLOW` so kernel `/sys/*`
    // symlinks resolve cleanly while `is_file()` rejects FIFOs, dirs, and device nodes.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > max_bytes {
        return None;
    }
    Some(buf)
}
use crate::razer::{
    RAZER_DA_V3_HYPERSPEED_WIRED_PID, RAZER_DA_V3_HYPERSPEED_WIRELESS_PID, RAZER_REPORT_LEN,
    RAZER_VID,
};

/// Winbond / Maxsun motherboard companion USB_HID VID (`0x0416`) & PID (`0x5021`).
pub const MAXSUN_COMPANION_VID: u16 = 0x0416;
pub const MAXSUN_COMPANION_PID: u16 = 0x5021;

/// Known hardware driver classification matched during read-only probing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KnownDriver {
    /// ENE Technology, Inc. MS-ARGB (`0cf2:7750`) motherboard ARGB USB HID controller.
    EneMsArgb,
    /// Razer DeathAdder V3 HyperSpeed (`1532:00c5` wireless / `1532:00c4` wired).
    #[serde(rename = "razer_deathadder_v3_hyperspeed")]
    RazerDeathAdderV3HyperSpeed,
    /// Winbond / Maxsun `USB_HID` companion controller (`0416:5021`) — read-only documented.
    MaxsunCompanionHid,
    /// Unmatched generic HID device.
    Unknown,
}

impl KnownDriver {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EneMsArgb => "ene_ms_argb",
            Self::RazerDeathAdderV3HyperSpeed => "razer_deathadder_v3_hyperspeed",
            Self::MaxsunCompanionHid => "maxsun_companion_hid",
            Self::Unknown => "unknown",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::EneMsArgb => "ENE MS-ARGB Motherboard Controller",
            Self::RazerDeathAdderV3HyperSpeed => "Razer DeathAdder V3 HyperSpeed",
            Self::MaxsunCompanionHid => "Maxsun Companion USB_HID (Read-Only Documented)",
            Self::Unknown => "Unmatched HID Device",
        }
    }
}

/// Access & `uaccess` permission state of `/dev/hidraw*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessStatus {
    /// Current user has both read and write access (e.g. via `uaccess` POSIX ACL or group).
    ReadWrite,
    /// Current user has read-only access.
    ReadOnly,
    /// Root-only device node (`0600` without matching ACL); requires a udev `uaccess` rule.
    RootOnlyNeedsUdev,
    /// `/dev/hidraw*` node does not exist.
    MissingNode,
}

/// Detailed permission and POSIX ACL (`uaccess`) status for a `/dev/hidraw*` node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePermissions {
    pub mode_octal: Option<String>,
    pub has_posix_acl: bool,
    pub readable: bool,
    pub writable: bool,
    pub status: AccessStatus,
}

/// Complete read-only probe record for a single Linux `/dev/hidraw*` endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HidrawDeviceInfo {
    pub hidraw_name: String,
    pub dev_path: PathBuf,
    pub sysfs_path: PathBuf,
    pub bus_type: u16,
    pub vendor_id: u16,
    pub product_id: u16,
    pub vid_pid: String,
    pub kernel_driver: Option<String>,
    pub hid_name: Option<String>,
    pub hid_phys: Option<String>,
    pub hid_uniq: Option<String>,
    pub modalias: Option<String>,
    pub usb_manufacturer: Option<String>,
    pub usb_product: Option<String>,
    pub interface_number: Option<u8>,
    pub interface_class: Option<u8>,
    pub interface_subclass: Option<u8>,
    pub interface_protocol: Option<u8>,
    pub permissions: DevicePermissions,
    pub ioctl_info: Option<HidrawIoctlInfo>,
    pub report_descriptor: Option<ParsedReportDescriptor>,
    pub driver: KnownDriver,
    pub is_control_interface: bool,
    pub notes: Option<String>,
}

/// Discover and inspect all `/sys/class/hidraw/hidraw*` devices strictly read-only.
pub fn probe_hidraw_devices() -> Result<Vec<HidrawDeviceInfo>, RgbError> {
    probe_hidraw_devices_from(Path::new("/sys/class/hidraw"), Path::new("/dev"), true)
}

/// Discover hidraw devices from custom sysfs/dev roots (enables deterministic unit testing).
pub fn probe_hidraw_devices_from(
    sysfs_root: &Path,
    dev_root: &Path,
    query_readonly_ioctl: bool,
) -> Result<Vec<HidrawDeviceInfo>, RgbError> {
    if !sysfs_root.exists() {
        return Ok(Vec::new());
    }

    let mut entries: Vec<(u32, String, PathBuf)> = Vec::new();
    for entry in fs::read_dir(sysfs_root)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("hidraw") {
            continue;
        }
        let sort_key = name
            .strip_prefix("hidraw")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(u32::MAX);
        entries.push((sort_key, name, entry.path()));
    }
    entries.sort_by_key(|(idx, _, _)| *idx);

    let mut devices = Vec::with_capacity(entries.len());
    for (_, name, sysfs_path) in entries {
        devices.push(inspect_single_hidraw(
            &name,
            &sysfs_path,
            dev_root,
            query_readonly_ioctl,
        ));
    }

    Ok(devices)
}

/// Locate the ENE MS-ARGB (`0cf2:7750`) controller endpoint via read-only probe.
pub fn find_ene_ms_argb_device() -> Result<HidrawDeviceInfo, RgbError> {
    let devices = probe_hidraw_devices()?;
    devices
        .into_iter()
        .find(|d| d.driver == KnownDriver::EneMsArgb && d.is_control_interface)
        .ok_or_else(|| {
            RgbError::DeviceNotFound(format!(
                "ENE MS-ARGB ({ENE_VID:04x}:{ENE_MS_ARGB_PID:04x}) not found in /sys/class/hidraw"
            ))
        })
}

/// Locate the Razer DeathAdder V3 HyperSpeed (`1532:00c5` / `1532:00c4`) Feature Report control endpoint.
pub fn find_razer_control_device() -> Result<HidrawDeviceInfo, RgbError> {
    let devices = probe_hidraw_devices()?;
    devices
        .into_iter()
        .find(|d| d.driver == KnownDriver::RazerDeathAdderV3HyperSpeed && d.is_control_interface)
        .ok_or_else(|| {
            RgbError::DeviceNotFound(format!(
                "Razer DeathAdder V3 HyperSpeed control interface ({RAZER_VID:04x}:{RAZER_DA_V3_HYPERSPEED_WIRELESS_PID:04x} or {RAZER_DA_V3_HYPERSPEED_WIRED_PID:04x}) not found"
            ))
        })
}

fn inspect_single_hidraw(
    hidraw_name: &str,
    sysfs_path: &Path,
    dev_root: &Path,
    query_readonly_ioctl: bool,
) -> HidrawDeviceInfo {
    let dev_path = dev_root.join(hidraw_name);
    let device_dir = sysfs_path.join("device");

    let uevent_text = read_sysfs_bytes_bounded(&device_dir.join("uevent"), MAX_SYSFS_UEVENT_BYTES)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let uevent = parse_uevent(&uevent_text);

    let (bus_type, vendor_id, product_id) = uevent
        .hid_id
        .as_deref()
        .and_then(parse_hid_id)
        .unwrap_or((0, 0, 0));

    // Resolve parent USB interface (`device/..`) and parent USB device (`device/../..`).
    let canonical_dev = fs::canonicalize(&device_dir).ok();
    let usb_iface_dir = canonical_dev.as_deref().and_then(Path::parent);
    let usb_dev_dir = usb_iface_dir.and_then(Path::parent);

    let interface_number = usb_iface_dir
        .and_then(|d| read_hex_u8(&d.join("bInterfaceNumber")))
        .or_else(|| parse_phys_input_index(uevent.hid_phys.as_deref()));
    let interface_class = usb_iface_dir.and_then(|d| read_hex_u8(&d.join("bInterfaceClass")));
    let interface_subclass = usb_iface_dir.and_then(|d| read_hex_u8(&d.join("bInterfaceSubClass")));
    let interface_protocol = usb_iface_dir.and_then(|d| read_hex_u8(&d.join("bInterfaceProtocol")));

    let usb_manufacturer = usb_dev_dir.and_then(|d| read_trimmed(&d.join("manufacturer")));
    let usb_product = usb_dev_dir.and_then(|d| read_trimmed(&d.join("product")));

    let permissions = inspect_permissions(&dev_path);

    // Read-only report descriptor directly from sysfs (world-readable on Linux even for root-only /dev/hidraw*).
    let report_descriptor =
        read_sysfs_bytes_bounded(&device_dir.join("report_descriptor"), HID_MAX_DESCRIPTOR_SIZE as u64)
            .and_then(|bytes| parse_report_descriptor(&bytes).ok());

    // Safe read-only ioctl verification ONLY when current user can open O_RDONLY.
    let ioctl_info = if query_readonly_ioctl && permissions.readable {
        HidrawDevice::open_read_only(&dev_path)
            .ok()
            .and_then(|h| h.query_read_only_info().ok())
    } else {
        None
    };

    let (driver, is_control_interface, notes) = classify_device(
        vendor_id,
        product_id,
        interface_number,
        report_descriptor.as_ref(),
        &permissions,
    );

    HidrawDeviceInfo {
        hidraw_name: hidraw_name.to_string(),
        dev_path,
        sysfs_path: sysfs_path.to_path_buf(),
        bus_type,
        vendor_id,
        product_id,
        vid_pid: format!("{vendor_id:04x}:{product_id:04x}"),
        kernel_driver: uevent.driver,
        hid_name: uevent.hid_name,
        hid_phys: uevent.hid_phys,
        hid_uniq: uevent.hid_uniq,
        modalias: uevent.modalias,
        usb_manufacturer,
        usb_product,
        interface_number,
        interface_class,
        interface_subclass,
        interface_protocol,
        permissions,
        ioctl_info,
        report_descriptor,
        driver,
        is_control_interface,
        notes,
    }
}

/// Match VID/PID, interface number, and report descriptor signature to a known driver.
pub fn classify_device(
    vendor_id: u16,
    product_id: u16,
    interface_number: Option<u8>,
    descriptor: Option<&ParsedReportDescriptor>,
    permissions: &DevicePermissions,
) -> (KnownDriver, bool, Option<String>) {
    match (vendor_id, product_id) {
        (ENE_VID, ENE_MS_ARGB_PID) => {
            let has_ec_desc = descriptor.is_some_and(|d| {
                d.has_usage_page(ENE_USAGE_PAGE)
                    && d.reports.iter().any(|r| r.report_id == ENE_REPORT_ID)
            });
            let is_ctrl = has_ec_desc || interface_number == Some(1);
            let note = if has_ec_desc {
                "Verified ENE MS-ARGB vendor usage page 0xFF72 / Report ID 0xEC (64B payload + 1B ID = 65B wire)".to_string()
            } else {
                "Matched ENE MS-ARGB VID:PID (0cf2:7750)".to_string()
            };
            (KnownDriver::EneMsArgb, is_ctrl, Some(note))
        }
        (RAZER_VID, RAZER_DA_V3_HYPERSPEED_WIRELESS_PID | RAZER_DA_V3_HYPERSPEED_WIRED_PID) => {
            let has_90b_feature =
                descriptor.is_some_and(|d| d.has_feature_report_of_len(RAZER_REPORT_LEN));
            let is_ctrl = has_90b_feature || interface_number == Some(0);
            let mode_label = if product_id == RAZER_DA_V3_HYPERSPEED_WIRELESS_PID {
                "Wireless"
            } else {
                "Wired"
            };
            let note = if is_ctrl {
                if permissions.status == AccessStatus::RootOnlyNeedsUdev {
                    format!(
                        "Razer DeathAdder V3 HyperSpeed ({mode_label}) 90B Vendor Feature Report control interface; root-only until udev uaccess rule is installed"
                    )
                } else {
                    format!(
                        "Razer DeathAdder V3 HyperSpeed ({mode_label}) 90B Vendor Feature Report control interface"
                    )
                }
            } else {
                format!(
                    "Razer DeathAdder V3 HyperSpeed ({mode_label}) auxiliary HID interface (non-control)"
                )
            };
            (
                KnownDriver::RazerDeathAdderV3HyperSpeed,
                is_ctrl,
                Some(note),
            )
        }
        (MAXSUN_COMPANION_VID, MAXSUN_COMPANION_PID) => {
            let desc_hint = descriptor
                .and_then(|d| d.reports.first())
                .map(|r| format!("{}B unnumbered report", r.payload_bytes))
                .unwrap_or_else(|| "undocumented HID endpoint".into());
            let note = format!(
                "Winbond/Maxsun motherboard companion USB_HID ({desc_hint}); read-only documented (never written)"
            );
            (KnownDriver::MaxsunCompanionHid, false, Some(note))
        }
        _ => (KnownDriver::Unknown, false, None),
    }
}

#[derive(Default)]
struct UeventFields {
    driver: Option<String>,
    hid_id: Option<String>,
    hid_name: Option<String>,
    hid_phys: Option<String>,
    hid_uniq: Option<String>,
    modalias: Option<String>,
}

fn parse_uevent(text: &str) -> UeventFields {
    let mut out = UeventFields::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        let val = if v.is_empty() {
            None
        } else {
            Some(v.to_string())
        };
        match k.trim() {
            "DRIVER" => out.driver = val,
            "HID_ID" => out.hid_id = val,
            "HID_NAME" => out.hid_name = val,
            "HID_PHYS" => out.hid_phys = val,
            "HID_UNIQ" => out.hid_uniq = val,
            "MODALIAS" => out.modalias = val,
            _ => {}
        }
    }
    out
}

/// Parse `HID_ID=BBBB:VVVVVVVV:PPPPPPPP` (e.g. `0003:00000CF2:00007750`).
pub fn parse_hid_id(raw: &str) -> Option<(u16, u16, u16)> {
    let mut parts = raw.trim().split(':');
    let bus = u16::from_str_radix(parts.next()?, 16).ok()?;
    let vid = u32::from_str_radix(parts.next()?, 16).ok()? as u16;
    let pid = u32::from_str_radix(parts.next()?, 16).ok()? as u16;
    Some((bus, vid, pid))
}

fn parse_phys_input_index(phys: Option<&str>) -> Option<u8> {
    let phys = phys?;
    let idx = phys.rsplit("/input").next()?;
    idx.parse::<u8>().ok()
}

fn is_bidi_or_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Collapse whitespace (including `\r`/`\n`/`\t`/`\u{0085}`) BEFORE filtering `is_control()`,
/// strip Bidi/format and control characters, and trim outer whitespace.
fn sanitize_sysfs_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_SYSFS_ATTR_BYTES as usize));
    let mut prev_ws = true;
    for ch in raw.chars() {
        if is_bidi_or_format_char(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        out.push(ch);
        prev_ws = false;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

fn read_trimmed(path: &Path) -> Option<String> {
    let bytes = read_sysfs_bytes_bounded(path, MAX_SYSFS_ATTR_BYTES)?;
    let text = std::str::from_utf8(&bytes).ok()?;
    let clean = sanitize_sysfs_text(text);
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

fn read_hex_u8(path: &Path) -> Option<u8> {
    let raw = read_trimmed(path)?;
    u8::from_str_radix(raw.trim_start_matches("0x"), 16).ok()
}

fn inspect_permissions(dev_path: &Path) -> DevicePermissions {
    let Ok(meta) = fs::metadata(dev_path) else {
        return DevicePermissions {
            mode_octal: None,
            has_posix_acl: false,
            readable: false,
            writable: false,
            status: AccessStatus::MissingNode,
        };
    };

    let mode = meta.permissions().mode() & 0o777;
    let mode_octal = Some(format!("{mode:04o}"));

    let c_path = CString::new(dev_path.as_os_str().as_bytes()).ok();
    let (readable, writable, has_posix_acl) = if let Some(ref cp) = c_path {
        // SAFETY: `cp` is a valid NUL-terminated C string; `access(2)` and `getxattr(2)` are read-only metadata queries.
        let r = unsafe { libc::access(cp.as_ptr(), libc::R_OK) == 0 };
        let w = unsafe { libc::access(cp.as_ptr(), libc::W_OK) == 0 };
        let acl_name = c"system.posix_acl_access";
        let acl_len =
            unsafe { libc::getxattr(cp.as_ptr(), acl_name.as_ptr(), std::ptr::null_mut(), 0) };
        (r, w, acl_len > 0)
    } else {
        (false, false, false)
    };

    let status = if readable && writable {
        AccessStatus::ReadWrite
    } else if readable {
        AccessStatus::ReadOnly
    } else {
        AccessStatus::RootOnlyNeedsUdev
    };

    DevicePermissions {
        mode_octal,
        has_posix_acl,
        readable,
        writable,
        status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;
    use std::os::unix::fs::symlink;

    #[test]
    fn read_trimmed_bounds_nonblock_follows_symlinks_and_sanitizes_bidi() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("nd-rgb-probe-{}-{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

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
}
