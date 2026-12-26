//! Linux kernel `/sys/class/power_supply/*` peripheral battery scanner and
//! unreported 2.4GHz wireless USB receiver detector (`/sys/bus/usb/devices/*`).
//!
//! Strictly read-only sysfs traversal; excludes hubs, Bluetooth adapters, webcams, storage,
//! and motherboard ARGB controllers.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::deep_kernel::read_trimmed_file;
use crate::hardware_control::validate_usb_hex_id;
use super::types::{
    EXCLUDED_MOTHERBOARD_VID_PIDS, KNOWN_WIRELESS_PERIPHERAL_VENDORS,
    PERIPHERAL_POWER_SUPPLY_PREFIXES, SYSFS_POWER_SUPPLY_ROOT, SYSFS_USB_DEVICES_ROOT,
    UnreportedWirelessPeripheral, WIRELESS_PRODUCT_KEYWORDS, WirelessBatteryDevice,
    WirelessBatterySource, WirelessChargingState, WirelessDeviceKind, compose_vendor_model_name,
    extract_embedded_mac, extract_vid_pid_from_uevent, infer_device_kind_from_text,
    is_bidi_format_char, is_generic_device_name, normalize_device_name,
};

const MAX_SYSFS_SCAN_ENTRIES: usize = 1024;
const MAX_USB_IFACE_SCAN_ENTRIES: usize = 256;

fn is_safe_sysfs_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && !name
            .chars()
            .any(|c| c.is_control() || is_bidi_format_char(c))
}

// ---------------------------------------------------------------------------
// Source 2: Linux Kernel `/sys/class/power_supply/*`
// ---------------------------------------------------------------------------

/// Map Linux kernel `power_supply/*/capacity_level` strings to coarse battery percentages.
pub fn parse_sysfs_capacity_level(level: &str) -> Option<u8> {
    match level.trim().to_ascii_lowercase().as_str() {
        "full" => Some(100),
        "high" => Some(75),
        "normal" => Some(50),
        "low" => Some(20),
        "critical" => Some(5),
        _ => None,
    }
}

/// Map Linux kernel `power_supply/*/status` strings to [`WirelessChargingState`].
pub fn parse_sysfs_charging_status(status: &str) -> WirelessChargingState {
    match status.trim().to_ascii_lowercase().as_str() {
        "charging" => WirelessChargingState::Charging,
        "discharging" => WirelessChargingState::Discharging,
        "full" => WirelessChargingState::Full,
        "not charging" | "not_charging" | "notcharging" => WirelessChargingState::NotCharging,
        _ => WirelessChargingState::Unknown,
    }
}

fn is_known_peripheral_power_supply_name(entry_name: &str) -> bool {
    let lower = entry_name.to_ascii_lowercase();
    PERIPHERAL_POWER_SUPPLY_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}

/// Probe peripheral batteries under a `/sys/class/power_supply` root directory.
///
/// Filters to `type == "Battery"` entries that either report `scope == "Device"` or match a
/// well-known HID/peripheral kernel power-supply prefix (`hidpp_battery_*`, `ps-controller-battery-*`,
/// `hid-*`, `nintendo_switch_*`, `wacom_battery_*`, `xbox*`, `dualshock*`, `dualsense*`,
/// `corsair*`, `steelseries*`, `logitech*`), keeping primary laptop `BAT*` supplies excluded.
pub fn probe_sysfs_peripheral_batteries_in(root: &Path) -> Vec<WirelessBatteryDevice> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };

    let mut dirs: Vec<(String, PathBuf)> = entries
        .flatten()
        .take(MAX_SYSFS_SCAN_ENTRIES)
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            if !is_safe_sysfs_name(&name) {
                return None;
            }
            Some((name, e.path()))
        })
        .collect();
    dirs.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = Vec::new();
    for (entry_name, dir) in dirs {
        let Some(supply_type) = read_trimmed_file(&dir.join("type")) else {
            continue;
        };
        if !supply_type.eq_ignore_ascii_case("Battery") {
            continue;
        }
        if read_trimmed_file(&dir.join("present")).as_deref() == Some("0") {
            continue;
        }

        let scope = read_trimmed_file(&dir.join("scope"));
        let is_device_scope = scope
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("Device"));
        if !is_device_scope && !is_known_peripheral_power_supply_name(&entry_name) {
            continue;
        }

        let percent = read_trimmed_file(&dir.join("capacity"))
            .and_then(|s| s.parse::<u16>().ok())
            .map(|v| v.min(100) as u8)
            .or_else(|| {
                read_trimmed_file(&dir.join("capacity_level"))
                    .and_then(|lvl| parse_sysfs_capacity_level(&lvl))
            });

        let charging_state = read_trimmed_file(&dir.join("status"))
            .map(|s| parse_sysfs_charging_status(&s))
            .unwrap_or(WirelessChargingState::Unknown);

        let manufacturer = read_trimmed_file(&dir.join("manufacturer")).unwrap_or_default();
        let model_name = read_trimmed_file(&dir.join("model_name")).unwrap_or_default();
        let serial_number = read_trimmed_file(&dir.join("serial_number")).unwrap_or_default();

        let uevent_text = crate::fs_safe::read_string_bounded_strict(
            &dir.join("device/uevent"),
            64 * 1024,
            false,
        )
        .unwrap_or_default();
        let vid_pid = extract_vid_pid_from_uevent(&uevent_text);
        let mac_address = extract_embedded_mac(&serial_number)
            .or_else(|| extract_embedded_mac(&entry_name))
            .or_else(|| {
                uevent_text
                    .lines()
                    .find_map(|l| l.strip_prefix("HID_UNIQ="))
                    .and_then(extract_embedded_mac)
            });

        let name = compose_vendor_model_name(&manufacturer, &model_name, &entry_name, &entry_name);
        let kind = infer_device_kind_from_text(&format!("{entry_name} {name}"));

        out.push(WirelessBatteryDevice {
            id: format!("sysfs:{entry_name}"),
            name,
            kind,
            source: WirelessBatterySource::SysfsPowerSupply,
            percent,
            charging_state,
            needs_udev_permission: false,
            dev_path: Some(dir.to_string_lossy().into_owned()),
            vid_pid,
            mac_address,
        });
    }

    out
}

/// Probe live kernel peripheral batteries under `/sys/class/power_supply`.
pub fn probe_sysfs_peripheral_batteries() -> Vec<WirelessBatteryDevice> {
    probe_sysfs_peripheral_batteries_in(Path::new(SYSFS_POWER_SUPPLY_ROOT))
}


// ---------------------------------------------------------------------------
// Source 5: Unreported 2.4GHz Wireless Peripheral Detection
// ---------------------------------------------------------------------------

fn usb_device_has_excluded_class(usb_root: &Path, sysfs_id: &str, dev_dir: &Path) -> bool {
    let dev_class = read_trimmed_file(&dev_dir.join("bDeviceClass"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    // Skip Hubs (09), Mass Storage (08), Video/Webcams (0e), Wireless/Bluetooth adapters (e0),
    // Printers (07), and Smart Cards (0b).
    if matches!(
        dev_class.as_str(),
        "09" | "08" | "0e" | "e0" | "07" | "0b"
    ) {
        return true;
    }

    let iface_prefix = format!("{sysfs_id}:");
    let mut iface_classes = Vec::new();
    // Check direct child interface directories (real sysfs puts `3-5:1.0` inside `3-5/` AND in `usb_root`).
    for parent in [dev_dir, usb_root] {
        if let Ok(children) = fs::read_dir(parent) {
            for child in children.flatten().take(MAX_USB_IFACE_SCAN_ENTRIES) {
                let Some(fname) = child.file_name().to_str().map(ToOwned::to_owned) else {
                    continue;
                };
                if !fname.starts_with(&iface_prefix) {
                    continue;
                }
                if let Some(cls) = read_trimmed_file(&child.path().join("bInterfaceClass")) {
                    iface_classes.push(cls.to_ascii_lowercase());
                }
            }
        }
        if !iface_classes.is_empty() {
            break;
        }
    }

    if iface_classes
        .iter()
        .any(|c| matches!(c.as_str(), "09" | "0e" | "e0"))
    {
        return true;
    }
    !iface_classes.is_empty() && iface_classes.iter().all(|c| c == "08")
}

/// Detect 2.4GHz wireless USB receivers and peripherals under `usb_root` whose firmware does not
/// surface battery telemetry in `reported_devices`.
///
/// Strictly skips root/external hubs, Bluetooth adapters (`class 0xe0`), webcams (`0x0e`),
/// mass storage (`0x08`), motherboard ARGB/HID (`0cf2:7750`, `0416:5021`), and devices already
/// represented in `reported_devices` by `vid_pid` or normalized name.
pub fn scan_unreported_wireless_usb_in(
    usb_root: &Path,
    reported_devices: &[WirelessBatteryDevice],
) -> Vec<UnreportedWirelessPeripheral> {
    let Ok(entries) = fs::read_dir(usb_root) else {
        return Vec::new();
    };

    let reported_vid_pids: BTreeSet<String> = reported_devices
        .iter()
        .filter_map(|d| d.vid_pid.as_deref())
        .map(|s| s.trim().to_ascii_lowercase())
        .collect();
    let reported_names: BTreeSet<String> = reported_devices
        .iter()
        .map(|d| normalize_device_name(&d.name))
        .filter(|n| !is_generic_device_name(n))
        .collect();

    let mut dirs: Vec<(String, PathBuf)> = entries
        .flatten()
        .take(MAX_SYSFS_SCAN_ENTRIES)
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            if name.starts_with("usb") || name.contains(':') || !is_safe_sysfs_name(&name) {
                return None;
            }
            Some((name, e.path()))
        })
        .collect();
    dirs.sort_by(|a, b| a.0.cmp(&b.0));

    let mut seen_out: BTreeSet<(String, String)> = BTreeSet::new();
    let mut out = Vec::new();

    for (sysfs_id, dev_dir) in dirs {
        let Some(raw_vid) = read_trimmed_file(&dev_dir.join("idVendor")) else {
            continue;
        };
        let Some(raw_pid) = read_trimmed_file(&dev_dir.join("idProduct")) else {
            continue;
        };
        let Ok(vid) = validate_usb_hex_id(&raw_vid, "idVendor") else {
            continue;
        };
        let Ok(pid) = validate_usb_hex_id(&raw_pid, "idProduct") else {
            continue;
        };
        if vid == "1d6b" {
            continue;
        }
        if EXCLUDED_MOTHERBOARD_VID_PIDS
            .iter()
            .any(|&(ev, ep)| ev == vid && ep == pid)
        {
            continue;
        }
        if usb_device_has_excluded_class(usb_root, &sysfs_id, &dev_dir) {
            continue;
        }

        let manufacturer = read_trimmed_file(&dev_dir.join("manufacturer")).unwrap_or_default();
        let product = read_trimmed_file(&dev_dir.join("product")).unwrap_or_default();
        let combined_lower = format!("{manufacturer} {product}").to_ascii_lowercase();
        if combined_lower.contains("hub")
            || combined_lower.contains("webcam")
            || combined_lower.contains("argb")
        {
            continue;
        }

        let vid_pid = format!("{vid}:{pid}");
        if reported_vid_pids.contains(&vid_pid) {
            continue;
        }

        let is_known_vendor = KNOWN_WIRELESS_PERIPHERAL_VENDORS.contains(&vid.as_str());
        let has_wireless_keyword = WIRELESS_PRODUCT_KEYWORDS
            .iter()
            .any(|kw| combined_lower.contains(kw));
        if !is_known_vendor && !has_wireless_keyword {
            continue;
        }

        let name = compose_vendor_model_name(
            &manufacturer,
            &product,
            &format!("USB Wireless ({vid_pid})"),
            &vid_pid,
        );
        let norm_name = normalize_device_name(&name);
        if !is_generic_device_name(&norm_name) && reported_names.contains(&norm_name) {
            continue;
        }
        if !seen_out.insert((vid_pid.clone(), norm_name)) {
            continue;
        }

        let mut kind = infer_device_kind_from_text(&format!("{manufacturer} {product}"));
        if kind == WirelessDeviceKind::Other {
            kind = match vid.as_str() {
                "260d" | "2dc8" => WirelessDeviceKind::Gamepad,
                "36f9" => WirelessDeviceKind::Headset,
                "1532" | "046d" => WirelessDeviceKind::Mouse,
                _ => WirelessDeviceKind::Other,
            };
        }

        let transport_hint = if combined_lower.contains("bluetooth") {
            "Bluetooth USB".to_string()
        } else {
            "2.4GHz USB".to_string()
        };

        out.push(UnreportedWirelessPeripheral {
            name,
            vid_pid,
            kind,
            transport_hint,
        });
    }

    out.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.vid_pid.cmp(&b.vid_pid))
    });
    out
}

/// Scan host `/sys/bus/usb/devices` for unreported 2.4GHz wireless peripherals.
pub fn scan_unreported_wireless_usb(
    reported_devices: &[WirelessBatteryDevice],
) -> Vec<UnreportedWirelessPeripheral> {
    scan_unreported_wireless_usb_in(Path::new(SYSFS_USB_DEVICES_ROOT), reported_devices)
}

