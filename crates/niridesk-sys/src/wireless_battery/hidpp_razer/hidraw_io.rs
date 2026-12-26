//! Hardened Linux `hidraw` sysfs scanner and `O_NOFOLLOW` + character-device verified ioctl
//! transport for read-only Razer battery polling.

use std::collections::BTreeSet;
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use super::protocol::{
    MAX_HID_REPORT_DESC_BYTES, RazerFeatureTransport, has_razer_90b_feature_report,
    infer_razer_kind, query_razer_battery_over_transport, sanitize_hid_device_name,
};
use crate::deep_kernel::read_trimmed_file;
use crate::fs_safe;
use crate::wireless_battery::types::{
    DEV_ROOT, RAZER_BUSY_RETRY_WAIT, RAZER_CLASS_POWER, RAZER_CMD_GET_BATTERY_LEVEL,
    RAZER_CMD_GET_CHARGING_STATUS, RAZER_CMD_WAIT, RAZER_HIDRAW_BUF_LEN, RAZER_MAX_BUSY_RETRIES,
    RAZER_VID, RazerHidrawCandidate, SYSFS_HIDRAW_ROOT, WirelessBatteryDevice,
    WirelessBatterySource, WirelessChargingState,
};

// Linux `<linux/hidraw.h>` / `<asm-generic/ioctl.h>` encoding constants.
const IOC_NRBITS: u32 = 8;
const IOC_TYPEBITS: u32 = 8;
const IOC_SIZEBITS: u32 = 14;
const IOC_NRSHIFT: u32 = 0;
const IOC_TYPESHIFT: u32 = IOC_NRSHIFT + IOC_NRBITS;
const IOC_SIZESHIFT: u32 = IOC_TYPESHIFT + IOC_TYPEBITS;
const IOC_DIRSHIFT: u32 = IOC_SIZESHIFT + IOC_SIZEBITS;
const IOC_WRITE: u32 = 1;
const IOC_READ: u32 = 2;
const HIDRAW_IOCTL_MAGIC: u8 = b'H';
const MAX_SYSFS_UEVENT_BYTES: usize = 16 * 1024;
const MAX_HIDRAW_DIR_SCAN: usize = 1024;

const fn linux_ioc(dir: u32, ty: u8, nr: u8, size: usize) -> libc::Ioctl {
    let raw = (dir << IOC_DIRSHIFT)
        | ((ty as u32) << IOC_TYPESHIFT)
        | ((nr as u32) << IOC_NRSHIFT)
        | (((size as u32) & ((1 << IOC_SIZEBITS) - 1)) << IOC_SIZESHIFT);
    raw as libc::Ioctl
}

const fn hidiocsfeature(len: usize) -> libc::Ioctl {
    linux_ioc(IOC_WRITE | IOC_READ, HIDRAW_IOCTL_MAGIC, 0x06, len)
}

const fn hidiocgfeature(len: usize) -> libc::Ioctl {
    linux_ioc(IOC_WRITE | IOC_READ, HIDRAW_IOCTL_MAGIC, 0x07, len)
}

fn parse_hex_u16_strict(raw: &str) -> Option<u16> {
    if raw.is_empty() || raw.len() > 8 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let val = u32::from_str_radix(raw, 16).ok()?;
    u16::try_from(val).ok()
}

fn parse_hid_id_vid_pid(uevent_text: &str) -> Option<(u16, u16)> {
    for line in uevent_text.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("HID_ID=") {
            let mut parts = val.split(':');
            let _bus = parts.next()?;
            let vid = parse_hex_u16_strict(parts.next()?)?;
            let pid = parse_hex_u16_strict(parts.next()?)?;
            return Some((vid, pid));
        }
    }
    None
}

fn parse_uevent_field(uevent_text: &str, key: &str) -> Option<String> {
    uevent_text.lines().find_map(|line| {
        let trimmed = line.trim();
        let val = trimmed.strip_prefix(key)?.strip_prefix('=')?;
        let cleaned = val.trim();
        if cleaned.is_empty() {
            None
        } else {
            Some(cleaned.to_string())
        }
    })
}

fn is_path_readable_writable(path: &Path) -> bool {
    let Ok(cpath) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `cpath` is a NUL-terminated path passed to POSIX `access(2)` checking `R_OK | W_OK`
    // against the active user's effective/real credentials and systemd-logind `uaccess` ACLs.
    unsafe { libc::access(cpath.as_ptr(), libc::R_OK | libc::W_OK) == 0 }
}

/// Scan `/sys/class/hidraw/hidraw*` (or a test root) for Razer (`VID == 0x1532`) endpoints
/// exposing a 90-byte Feature Report, deduplicated once per physical USB device.
pub fn scan_razer_hidraw_candidates_in(
    sysfs_root: &Path,
    dev_root: &Path,
) -> Vec<RazerHidrawCandidate> {
    let Ok(entries) = fs::read_dir(sysfs_root) else {
        return Vec::new();
    };

    let mut nodes: Vec<(u32, String, PathBuf)> = entries
        .flatten()
        .take(MAX_HIDRAW_DIR_SCAN)
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            let suffix = name.strip_prefix("hidraw")?;
            if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let num = suffix.parse::<u32>().ok()?;
            Some((num, name, e.path()))
        })
        .collect();
    nodes.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut seen_phys: BTreeSet<(String, String)> = BTreeSet::new();
    let mut candidates = Vec::new();

    for (_, hidraw_name, sysfs_dir) in nodes {
        let device_dir = sysfs_dir.join("device");
        let Ok(uevent_text) =
            fs_safe::read_string_bounded_strict(&device_dir.join("uevent"), MAX_SYSFS_UEVENT_BYTES, false)
        else {
            continue;
        };
        let Some((vendor_id, product_id)) = parse_hid_id_vid_pid(&uevent_text) else {
            continue;
        };
        if vendor_id != RAZER_VID {
            continue;
        }

        let Ok(desc_bytes) = fs_safe::read_bytes_bounded_strict(
            &device_dir.join("report_descriptor"),
            MAX_HID_REPORT_DESC_BYTES,
            false,
        ) else {
            continue;
        };
        if !has_razer_90b_feature_report(&desc_bytes) {
            continue;
        }

        let vid_pid = format!("{vendor_id:04x}:{product_id:04x}");
        let hid_phys = parse_uevent_field(&uevent_text, "HID_PHYS");
        let phys_group = hid_phys
            .as_deref()
            .map(|p| p.split("/input").next().unwrap_or(p).trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                fs::canonicalize(&device_dir).ok().and_then(|c| {
                    c.parent()
                        .and_then(Path::parent)
                        .map(|p| p.to_string_lossy().into_owned())
                })
            })
            .unwrap_or_else(|| vid_pid.clone());

        if !seen_phys.insert((vid_pid.clone(), phys_group.clone())) {
            continue;
        }

        let hid_name = parse_uevent_field(&uevent_text, "HID_NAME");
        let usb_product = fs::canonicalize(&device_dir).ok().and_then(|c| {
            c.parent()
                .and_then(Path::parent)
                .and_then(|usb_dev| read_trimmed_file(&usb_dev.join("product")))
        });
        let raw_name = hid_name
            .or(usb_product)
            .unwrap_or_else(|| format!("Razer Device ({vid_pid})"));
        let clean_name = sanitize_hid_device_name(&raw_name);
        let name = if clean_name.is_empty() {
            format!("Razer Device ({vid_pid})")
        } else {
            clean_name
        };

        let dev_path = dev_root.join(&hidraw_name);
        let needs_udev_permission = !is_path_readable_writable(&dev_path);

        candidates.push(RazerHidrawCandidate {
            hidraw_name,
            dev_path,
            name,
            vendor_id,
            product_id,
            vid_pid,
            phys_group,
            needs_udev_permission,
        });
    }

    candidates
}

pub(super) struct LiveHidrawFeatureTransport {
    file: File,
}

impl LiveHidrawFeatureTransport {
    pub(super) fn open_rw_nonblock(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(path)?;
        if !file.metadata()?.file_type().is_char_device() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "hidraw path is not a character device",
            ));
        }
        Ok(Self { file })
    }
}

impl RazerFeatureTransport for LiveHidrawFeatureTransport {
    fn send_feature(&mut self, buf: &[u8; RAZER_HIDRAW_BUF_LEN]) -> io::Result<()> {
        // Hard runtime guard: only ever transmit read-only Power GET commands (0x07/0x80 or 0x07/0x84).
        let cmd_class = buf[1 + 6];
        let cmd_id = buf[1 + 7];
        if cmd_class != RAZER_CLASS_POWER
            || (cmd_id != RAZER_CMD_GET_BATTERY_LEVEL && cmd_id != RAZER_CMD_GET_CHARGING_STATUS)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "blocked non-read-only Razer HID opcode",
            ));
        }
        let fd = self.file.as_raw_fd();
        let req = hidiocsfeature(buf.len());
        let mut tx = *buf;
        // SAFETY: `fd` is an open, char-device-verified `hidraw` descriptor and `tx` is a local
        // mutable 91-byte `[report_id=0, ...90B]` buffer matching `HIDIOCSFEATURE(91)` (which uses
        // `_IOC_WRITE|_IOC_READ` in `<linux/hidraw.h>`).
        let rc = unsafe { libc::ioctl(fd, req, tx.as_mut_ptr()) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn get_feature(&mut self, buf: &mut [u8; RAZER_HIDRAW_BUF_LEN]) -> io::Result<()> {
        buf[0] = 0x00;
        let fd = self.file.as_raw_fd();
        let req = hidiocgfeature(buf.len());
        // SAFETY: `fd` is an open `hidraw` descriptor and `buf` is a writable 91-byte buffer.
        let rc = unsafe { libc::ioctl(fd, req, buf.as_mut_ptr()) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// Probe Razer (`VID == 0x1532`) `hidraw` devices under `sysfs_root` / `dev_root`.
///
/// Never fails the entire snapshot on permission errors: inaccessible `/dev/hidrawN` endpoints emit
/// `needs_udev_permission: true` with `percent: None` so the UI can surface the one-click udev rule
/// remediation helper.
pub fn probe_razer_hidraw_devices_in(
    sysfs_root: &Path,
    dev_root: &Path,
) -> Vec<WirelessBatteryDevice> {
    let candidates = scan_razer_hidraw_candidates_in(sysfs_root, dev_root);
    let mut out = Vec::new();

    for cand in candidates {
        let kind = infer_razer_kind(&cand.name);
        let dev_path_str = cand.dev_path.to_string_lossy().into_owned();
        let id = format!("razer-hidraw:{}:{}", cand.vid_pid, cand.phys_group);

        if cand.needs_udev_permission {
            out.push(WirelessBatteryDevice {
                id,
                name: cand.name,
                kind,
                source: WirelessBatterySource::RazerHidraw,
                percent: None,
                charging_state: WirelessChargingState::Unknown,
                needs_udev_permission: true,
                dev_path: Some(dev_path_str),
                vid_pid: Some(cand.vid_pid),
                mac_address: None,
            });
            continue;
        }

        let mut transport = match LiveHidrawFeatureTransport::open_rw_nonblock(&cand.dev_path) {
            Ok(transport) => transport,
            Err(err) => {
                // Only flag udev remediation on real permission denials (`EACCES`/`EPERM`),
                // not on non-char devices (`InvalidInput`) or symlinks (`ELOOP`).
                let needs_udev_permission = err.kind() == io::ErrorKind::PermissionDenied;
                out.push(WirelessBatteryDevice {
                    id,
                    name: cand.name,
                    kind,
                    source: WirelessBatterySource::RazerHidraw,
                    percent: None,
                    charging_state: WirelessChargingState::Unknown,
                    needs_udev_permission,
                    dev_path: Some(dev_path_str),
                    vid_pid: Some(cand.vid_pid),
                    mac_address: None,
                });
                continue;
            }
        };

        if let Ok(Some((percent, charging_state))) = query_razer_battery_over_transport(
            &mut transport,
            RAZER_CMD_WAIT,
            RAZER_BUSY_RETRY_WAIT,
            RAZER_MAX_BUSY_RETRIES,
        ) {
            out.push(WirelessBatteryDevice {
                id,
                name: cand.name,
                kind,
                source: WirelessBatterySource::RazerHidraw,
                percent: Some(percent),
                charging_state,
                needs_udev_permission: false,
                dev_path: Some(dev_path_str),
                vid_pid: Some(cand.vid_pid),
                mac_address: None,
            });
        }
    }

    out
}

/// Probe live host Razer `hidraw` devices under `/sys/class/hidraw` and `/dev`.
pub fn probe_razer_hidraw_devices() -> Vec<WirelessBatteryDevice> {
    probe_razer_hidraw_devices_in(Path::new(SYSFS_HIDRAW_ROOT), Path::new(DEV_ROOT))
}
