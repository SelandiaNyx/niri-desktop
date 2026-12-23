//! Universal read-only Razer `hidraw` (`VID 0x1532`) 90-byte battery reader and
//! peripheral `uaccess` udev rule remediation (`/etc/udev/rules.d/65-niridesk-rgb.rules`).
//!
//! Safety invariant: strictly read-only `0x07/0x80` and `0x07/0x84` commands; never sends write/LED/DPI
//! opcodes. Missing `/dev/hidraw*` ACLs degrade cleanly to `needs_udev_permission: true`.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use crate::deep_kernel::{backup_etc_file_if_readable, read_trimmed_file, run_pkexec_sync};
use crate::system_ops::{
    SystemOpsError, ensure_command_available, validate_ini_or_conf_text,
    validate_staged_polkit_file, write_staged_polkit_file,
};
use super::types::{
    DEV_ROOT, PERIPHERAL_UDEV_RULES_PATH, RAZER_BUSY_RETRY_WAIT, RAZER_CLASS_POWER,
    RAZER_CMD_GET_BATTERY_LEVEL, RAZER_CMD_GET_CHARGING_STATUS, RAZER_CMD_WAIT,
    RAZER_HIDRAW_BUF_LEN, RAZER_MAX_BUSY_RETRIES, RAZER_REPORT_LEN, RAZER_STATUS_BUSY,
    RAZER_STATUS_OK, RAZER_TX_ID_CANDIDATES, RAZER_VID, RazerHidrawCandidate, SYSFS_HIDRAW_ROOT,
    WirelessBatteryDevice, WirelessBatterySource, WirelessChargingState, WirelessDeviceKind,
    infer_device_kind_from_text,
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


const PERIPHERAL_UDEV_PKEXEC_SCRIPT: &str = "\
set -eu; \
install -Dm0644 \"$1\" /etc/udev/rules.d/65-niridesk-rgb.rules; \
udevadm control --reload-rules; \
udevadm trigger --action=change --subsystem-match=hidraw --property-match=ID_VENDOR_ID=0cf2 || true; \
udevadm trigger --action=change --subsystem-match=hidraw --property-match=ID_VENDOR_ID=0416 || true; \
udevadm trigger --action=change --subsystem-match=hidraw --property-match=ID_VENDOR_ID=1532 || true; \
udevadm trigger --action=change --subsystem-match=usb --attr-match=idVendor=0cf2 || true; \
udevadm trigger --action=change --subsystem-match=usb --attr-match=idVendor=0416 || true; \
udevadm settle --timeout=3 || true";

const UNIVERSAL_PERIPHERAL_UDEV_RULES: &str = "\
# NiriDesk · Unprivileged active-seat access (`uaccess`) for motherboard ARGB,\n\
# Maxsun USB HID, and Razer wired/wireless mice & dongles (`niridesk-rgb` & `niridesk-sys`).\n\
# Install target: /etc/udev/rules.d/65-niridesk-rgb.rules (must sort before 73-seat-late.rules for uaccess ACL)\n\
\n\
# ENE Technology, Inc. MS-ARGB (motherboard ARGB USB HID controller)\n\
KERNEL==\"hidraw*\", SUBSYSTEM==\"hidraw\", ATTRS{idVendor}==\"0cf2\", ATTRS{idProduct}==\"7750\", MODE=\"0660\", TAG+=\"uaccess\"\n\
SUBSYSTEM==\"usb\", ENV{DEVTYPE}==\"usb_device\", ATTR{idVendor}==\"0cf2\", ATTR{idProduct}==\"7750\", MODE=\"0660\", TAG+=\"uaccess\"\n\
\n\
# Winbond Electronics Corp. / Maxsun USB_HID\n\
KERNEL==\"hidraw*\", SUBSYSTEM==\"hidraw\", ATTRS{idVendor}==\"0416\", ATTRS{idProduct}==\"5021\", MODE=\"0660\", TAG+=\"uaccess\"\n\
SUBSYSTEM==\"usb\", ENV{DEVTYPE}==\"usb_device\", ATTR{idVendor}==\"0416\", ATTR{idProduct}==\"5021\", MODE=\"0660\", TAG+=\"uaccess\"\n\
\n\
# Razer USA, Ltd. (1532:*) mouse HID interface only (bInterfaceClass 03 / SubClass 01 / Protocol 02)\n\
# Matches modalias on the single USB interface device (ATTRS across parent+grandparent never matches).\n\
# Avoids exposing Razer keyboard/macro HID interfaces (Protocol 01) or raw usbfs to unprivileged apps.\n\
KERNEL==\"hidraw*\", SUBSYSTEM==\"hidraw\", SUBSYSTEMS==\"usb\", ATTRS{modalias}==\"usb:v1532p*ic03isc01ip02*\", MODE=\"0660\", TAG+=\"uaccess\"\n";



/// Convert Razer's 0..=255 sensor byte from `0x07/0x80` to rounded `0..=100` percent.
pub const fn razer_raw_battery_to_percent(raw: u8) -> u8 {
    let pct = (raw as u16 * 100 + 127) / 255;
    if pct > 100 { 100 } else { pct as u8 }
}

/// Compute the Razer XOR CRC-8 checksum over bytes `2..88` of a 90-byte Razer Feature Report.
pub fn razer_report_crc8(report: &[u8; RAZER_REPORT_LEN]) -> u8 {
    report[2..88].iter().fold(0u8, |acc, &b| acc ^ b)
}

/// Build a **strictly read-only** 90-byte Razer Power command (`0x07/0x80` or `0x07/0x84`).
///
/// Safety invariant: bit 7 of `command_id` MUST be set (`>= 0x80`) and only read opcodes
/// `RAZER_CMD_GET_BATTERY_LEVEL` (`0x80`) or `RAZER_CMD_GET_CHARGING_STATUS` (`0x84`) are valid.
pub fn build_razer_readonly_report(tx_id: u8, command_id: u8) -> [u8; RAZER_REPORT_LEN] {
    assert!(
        command_id == RAZER_CMD_GET_BATTERY_LEVEL || command_id == RAZER_CMD_GET_CHARGING_STATUS,
        "refusing non-read-only Razer HID opcode 0x{command_id:02x}"
    );
    let mut report = [0u8; RAZER_REPORT_LEN];
    report[0] = 0x00; // status = New Command
    report[1] = tx_id;
    report[2] = 0x00; // remaining_packets hi
    report[3] = 0x00; // remaining_packets lo
    report[4] = 0x00; // protocol_type
    report[5] = 0x02; // data_size
    report[6] = RAZER_CLASS_POWER;
    report[7] = command_id;
    report[88] = razer_report_crc8(&report);
    report[89] = 0x00;
    report
}

/// Return `true` if a raw USB HID 1.11 Report Descriptor contains a 90-byte Feature Report
/// (`720` Feature bits under a single Report ID, or explicit `95 5a b1` sequence).
pub fn has_razer_90b_feature_report(desc: &[u8]) -> bool {
    if desc.windows(3).any(|w| w == [0x95, 0x5a, 0xb1]) {
        return true;
    }

    let mut report_size: u32 = 0;
    let mut report_count: u32 = 0;
    let mut report_id: u8 = 0;
    let mut stack: Vec<(u32, u32, u8)> = Vec::new();
    let mut feature_bits_by_id: BTreeMap<u8, u32> = BTreeMap::new();

    let mut i = 0usize;
    while i < desc.len() {
        let prefix = desc[i];
        i += 1;
        if prefix == 0xFE {
            if i + 2 > desc.len() {
                break;
            }
            let data_size = desc[i] as usize;
            i += 2;
            if i + data_size > desc.len() {
                break;
            }
            i += data_size;
            continue;
        }

        let data_len = match prefix & 0x03 {
            0 => 0usize,
            1 => 1usize,
            2 => 2usize,
            _ => 4usize,
        };
        if i + data_len > desc.len() {
            break;
        }
        let mut uval = 0u32;
        for (idx, &b) in desc[i..i + data_len].iter().enumerate() {
            uval |= u32::from(b) << (idx * 8);
        }
        i += data_len;

        let item_type = (prefix >> 2) & 0x03;
        let item_tag = (prefix >> 4) & 0x0F;
        match item_type {
            // Main Feature item (0xB0..=0xB3, typically 0xB1 or 0xB2)
            0 if item_tag == 0xB => {
                let bits = report_size.saturating_mul(report_count);
                let total = feature_bits_by_id.entry(report_id).or_default();
                *total = total.saturating_add(bits);
                if *total == (RAZER_REPORT_LEN as u32) * 8 {
                    return true;
                }
            }
            // Global items
            1 => match item_tag {
                0x7 => report_size = uval,
                0x8 => report_id = (uval & 0xFF) as u8,
                0x9 => report_count = uval,
                0xA => stack.push((report_size, report_count, report_id)),
                0xB => {
                    if let Some((rs, rc, rid)) = stack.pop() {
                        report_size = rs;
                        report_count = rc;
                        report_id = rid;
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    feature_bits_by_id
        .values()
        .any(|&bits| bits == (RAZER_REPORT_LEN as u32) * 8)
}

fn parse_hid_id_vid_pid(uevent_text: &str) -> Option<(u16, u16)> {
    for line in uevent_text.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("HID_ID=") {
            let mut parts = val.split(':');
            let _bus = parts.next()?;
            let vid = u32::from_str_radix(parts.next()?, 16).ok()? as u16;
            let pid = u32::from_str_radix(parts.next()?, 16).ok()? as u16;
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
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            if !name.starts_with("hidraw") {
                return None;
            }
            let num = name
                .strip_prefix("hidraw")
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(u32::MAX);
            Some((num, name, e.path()))
        })
        .collect();
    nodes.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut seen_phys: BTreeSet<(String, String)> = BTreeSet::new();
    let mut candidates = Vec::new();

    for (_, hidraw_name, sysfs_dir) in nodes {
        let device_dir = sysfs_dir.join("device");
        let Ok(uevent_text) = fs::read_to_string(device_dir.join("uevent")) else {
            continue;
        };
        let Some((vendor_id, product_id)) = parse_hid_id_vid_pid(&uevent_text) else {
            continue;
        };
        if vendor_id != RAZER_VID {
            continue;
        }

        let Ok(desc_bytes) = fs::read(device_dir.join("report_descriptor")) else {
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
                fs::canonicalize(&device_dir)
                    .ok()
                    .and_then(|c| {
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
        let usb_product = fs::canonicalize(&device_dir)
            .ok()
            .and_then(|c| {
                c.parent()
                    .and_then(Path::parent)
                    .and_then(|usb_dev| read_trimmed_file(&usb_dev.join("product")))
            });
        let name = hid_name
            .or(usb_product)
            .unwrap_or_else(|| format!("Razer Device ({vid_pid})"));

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

pub(super) trait RazerFeatureTransport {
    fn send_feature(&mut self, buf: &[u8; RAZER_HIDRAW_BUF_LEN]) -> io::Result<()>;
    fn get_feature(&mut self, buf: &mut [u8; RAZER_HIDRAW_BUF_LEN]) -> io::Result<()>;
}

struct LiveHidrawFeatureTransport {
    file: File,
}

impl LiveHidrawFeatureTransport {
    fn open_rw_nonblock(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)?;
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
        // SAFETY: `fd` is an open `hidraw` descriptor and `buf` is a 91-byte `[report_id=0, ...90B]` buffer.
        let rc = unsafe { libc::ioctl(fd, req, buf.as_ptr()) };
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

fn query_razer_single_cmd<T: RazerFeatureTransport>(
    transport: &mut T,
    tx_id: u8,
    command_id: u8,
    cmd_wait: Duration,
    busy_retry_wait: Duration,
    max_busy_retries: u8,
) -> Result<Option<[u8; RAZER_REPORT_LEN]>, io::Error> {
    let req_report = build_razer_readonly_report(tx_id, command_id);
    let mut tx_buf = [0u8; RAZER_HIDRAW_BUF_LEN];
    tx_buf[0] = 0x00;
    tx_buf[1..].copy_from_slice(&req_report);

    transport.send_feature(&tx_buf)?;
    if !cmd_wait.is_zero() {
        thread::sleep(cmd_wait);
    }

    // Initial get + up to `max_busy_retries` (4) retries while hardware reports `0x01` (Busy).
    for attempt in 0..=max_busy_retries {
        let mut rx_buf = [0u8; RAZER_HIDRAW_BUF_LEN];
        rx_buf[0] = 0x00;
        transport.get_feature(&mut rx_buf)?;
        let mut resp = [0u8; RAZER_REPORT_LEN];
        resp.copy_from_slice(&rx_buf[1..]);

        match resp[0] {
            RAZER_STATUS_OK => {
                // Verify CRC-8, argument payload length, and that the dongle actually answered
                // THIS `(tx_id, RAZER_CLASS_POWER, command_id)` request rather than returning a
                // stale buffer from the preceding command (e.g. `0x80` battery byte mistaken for
                // `0x84` charging status on 2.4GHz HyperSpeed dongles).
                if resp[88] != razer_report_crc8(&resp) || resp[5] < 2 {
                    return Ok(None);
                }
                if resp[1] != tx_id || resp[6] != RAZER_CLASS_POWER || resp[7] != command_id {
                    if attempt < max_busy_retries {
                        if !busy_retry_wait.is_zero() {
                            thread::sleep(busy_retry_wait);
                        }
                        continue;
                    }
                    return Ok(None);
                }
                return Ok(Some(resp));
            }
            RAZER_STATUS_BUSY if attempt < max_busy_retries => {
                if !busy_retry_wait.is_zero() {
                    thread::sleep(busy_retry_wait);
                }
            }
            _ => return Ok(None),
        }
    }

    Ok(None)
}

pub(super) fn query_razer_battery_over_transport<T: RazerFeatureTransport>(
    transport: &mut T,
    cmd_wait: Duration,
    busy_retry_wait: Duration,
    max_busy_retries: u8,
) -> Result<Option<(u8, WirelessChargingState)>, io::Error> {
    let mut matched: Option<(u8, u8)> = None;
    for tx_id in RAZER_TX_ID_CANDIDATES {
        if let Some(resp) = query_razer_single_cmd(
            transport,
            tx_id,
            RAZER_CMD_GET_BATTERY_LEVEL,
            cmd_wait,
            busy_retry_wait,
            max_busy_retries,
        )? {
            let pct = razer_raw_battery_to_percent(resp[9]); // arguments[1]
            matched = Some((tx_id, pct));
            break;
        }
    }

    let Some((winning_tx_id, percent)) = matched else {
        return Ok(None);
    };

    let charging_state = match query_razer_single_cmd(
        transport,
        winning_tx_id,
        RAZER_CMD_GET_CHARGING_STATUS,
        cmd_wait,
        busy_retry_wait,
        max_busy_retries,
    ) {
        Ok(Some(chg_resp)) => match chg_resp[9] {
            // OpenRazer `0x07/0x84` returns strictly `0x00` (discharging) or `0x01` (charging).
            // Reject any other byte defensively so corrupted/stale frames never show fake Charging.
            0 => WirelessChargingState::Discharging,
            1 => {
                if percent >= 100 {
                    WirelessChargingState::Full
                } else {
                    WirelessChargingState::Charging
                }
            }
            _ => WirelessChargingState::Unknown,
        },
        _ => WirelessChargingState::Unknown,
    };

    Ok(Some((percent, charging_state)))
}

pub(super) fn infer_razer_kind(name: &str) -> WirelessDeviceKind {
    let inferred = infer_device_kind_from_text(name);
    if inferred == WirelessDeviceKind::Other {
        WirelessDeviceKind::Mouse
    } else {
        inferred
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

        let Ok(mut transport) = LiveHidrawFeatureTransport::open_rw_nonblock(&cand.dev_path) else {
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


/// Return the exact universal peripheral `uaccess` udev rules matching `systemd/udev/65-niridesk-rgb.rules`
/// (ENE MS-ARGB `0cf2:7750`, Maxsun `0416:5021`, and universal Razer `1532:*`).
pub fn render_universal_peripheral_udev_rules() -> &'static str {
    UNIVERSAL_PERIPHERAL_UDEV_RULES
}

/// Return `true` when `path` exists and contains an active Razer mouse rule (`1532` + mouse interface).
pub fn probe_peripheral_udev_rule_installed_in(path: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(path) else {
        return false;
    };
    raw.lines().any(|line| {
        let trimmed = line.trim();
        !trimmed.is_empty()
            && !trimmed.starts_with('#')
            && (trimmed.contains("ATTRS{modalias}==\"usb:v1532p*ic03isc01ip02*\"")
                || trimmed.contains("ATTRS{idVendor}==\"1532\""))
    })
}

/// Return `true` when `/etc/udev/rules.d/65-niridesk-rgb.rules` exists and contains `ATTRS{idVendor}=="1532"`.
pub fn probe_peripheral_udev_rule_installed() -> bool {
    probe_peripheral_udev_rule_installed_in(Path::new(PERIPHERAL_UDEV_RULES_PATH))
}

/// Build validated `pkexec` argv for installing `/etc/udev/rules.d/65-niridesk-rgb.rules` and
/// reloading/triggering `hidraw` + `usb` udev rules.
pub fn build_peripheral_udev_polkit_args(
    staged_path: &Path,
) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        PERIPHERAL_UDEV_PKEXEC_SCRIPT.to_string(),
        "niridesk-udev-periph".to_string(),
        staged_path.to_string_lossy().into_owned(),
    ])
}

/// Install the universal peripheral `uaccess` udev rules (`65-niridesk-rgb.rules`), backing up any
/// existing file first and reloading `hidraw` + `usb` ACLs via Polkit.
pub fn install_peripheral_udev_rules_via_polkit() -> Result<(), SystemOpsError> {
    if !ensure_command_available("install") || !ensure_command_available("udevadm") {
        return Err(SystemOpsError::CommandFailed(
            "install or udevadm is unavailable".into(),
        ));
    }

    let rules_path = Path::new(PERIPHERAL_UDEV_RULES_PATH);
    let rendered = render_universal_peripheral_udev_rules();
    validate_ini_or_conf_text(rendered)?;
    backup_etc_file_if_readable(rules_path, "etc.udev_peripheral_rgb")?;

    let staged = write_staged_polkit_file(rendered.as_bytes())?;
    let args = build_peripheral_udev_polkit_args(&staged.file_path)?;
    let _ = run_pkexec_sync(&args)?;
    Ok(())
}

// ---------------------------------------------------------------------------
