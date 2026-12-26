//! Zero-Subprocess USB Topology & Speed Inspector (`device_tree::usb`).
//!
//! - **What this file owns**: Scanning `/sys/bus/usb/devices/*` (skipping top-level interface
//!   entries containing `:` while aggregating child interface bound drivers), reading VID/PID,
//!   manufacturer, product, speed (`Mbps`), and `power/control`, with bounded `/usr/share/hwdata/usb.ids`
//!   lookup fallback.
//! - **Explicitly does NOT touch**: Never spawns `lsusb`, never reads USB serial numbers, and
//!   never modifies `/sys`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::BufRead;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::pcie::{normalize_4hex_id, read_symlink_basename, read_sysfs_trimmed, split_hex_id_and_name};
use super::sanitize_hw::{
    MAX_HW_TEXT_CHARS, MAX_SYSFS_SCAN_ENTRIES, MAX_USB_CHILD_SCAN, for_each_hwdata_line,
    open_hwdata_ids_reader, sanitize_hw_text,
};
use super::{USB_IDS_PATH, USB_SYSFS_ROOT};

/// Discovered USB device node with speed, runtime power control, and bound interface drivers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbDeviceNode {
    /// Sysfs device ID (e.g. `"3-10.4"`, `"usb1"`).
    pub sysfs_id: String,
    /// Lowercase 4-hex USB `idVendor`.
    pub vendor_id: String,
    /// Lowercase 4-hex USB `idProduct`.
    pub product_id: String,
    /// Manufacturer string from sysfs or `usb.ids` vendor fallback.
    pub manufacturer: String,
    /// Product string from sysfs or `usb.ids` product fallback.
    pub product_name: String,
    /// USB bus speed in Mbps string (e.g. `"480"`, `"5000"`, `"10000"`).
    pub speed_mbps: Option<String>,
    /// Power control attribute (`"on"`, `"auto"`, `"unknown"`).
    pub power_control: String,
    /// Sorted unique list of kernel drivers bound to child USB interfaces (e.g. `usbhid`, `btusb`).
    pub interface_drivers: Vec<String>,
    /// Whether this device is a Linux host controller root hub.
    pub is_root_hub: bool,
}

#[derive(Debug, Default)]
struct UsbIdsSubset {
    vendors: HashMap<String, String>,
    devices: HashMap<(String, String), String>,
}

fn parse_usb_ids_reader<R: BufRead>(
    reader: R,
    needed_vendors: &HashSet<String>,
    needed_devices: &HashSet<(String, String)>,
) -> UsbIdsSubset {
    let mut out = UsbIdsSubset::default();
    let mut current_vendor: Option<String> = None;

    for_each_hwdata_line(reader, |trimmed_end| {
        if trimmed_end.is_empty() || trimmed_end.starts_with('#') {
            return true;
        }
        // `usb.ids` appends device classes / HID / audio terminal tables prefixed by these tags
        // after the vendor/device table; stop before them so hex IDs never collide with vendors.
        if [
            "C ", "AT ", "HID ", "R ", "BIAS ", "PHY ", "HUT ", "L ", "HCC ", "VT ",
        ]
        .iter()
        .any(|tag| trimmed_end.starts_with(tag))
        {
            return false;
        }

        if trimmed_end.starts_with("\t\t") {
            return true;
        }
        if let Some(rest) = trimmed_end.strip_prefix('\t') {
            if let Some(ref vid) = current_vendor
                && let Some((pid, prod_name)) = split_hex_id_and_name(rest, 4)
            {
                let key = (vid.clone(), pid);
                if needed_devices.contains(&key) {
                    let clean = sanitize_hw_text(prod_name, MAX_HW_TEXT_CHARS);
                    if !clean.is_empty() {
                        out.devices.insert(key, clean);
                    }
                }
            }
            return true;
        }

        if let Some((vid, vendor_name)) = split_hex_id_and_name(trimmed_end, 4) {
            if needed_vendors.contains(&vid) {
                let clean = sanitize_hw_text(vendor_name, MAX_HW_TEXT_CHARS);
                if !clean.is_empty() {
                    out.vendors.insert(vid.clone(), clean);
                }
            }
            current_vendor = Some(vid);
        }
        true
    });

    out
}

fn load_usb_ids_subset(
    usb_ids_path: Option<&Path>,
    needed_vendors: &HashSet<String>,
    needed_devices: &HashSet<(String, String)>,
) -> UsbIdsSubset {
    let Some(reader) = usb_ids_path.and_then(open_hwdata_ids_reader) else {
        return UsbIdsSubset::default();
    };
    parse_usb_ids_reader(reader, needed_vendors, needed_devices)
}

fn is_usb_root_hub_entry(sysfs_id: &str, vid: &str, mfg: &str, product: &str) -> bool {
    if sysfs_id.starts_with("usb") || vid == "1d6b" {
        return true;
    }
    let mfg_l = mfg.to_ascii_lowercase();
    let prod_l = product.to_ascii_lowercase();
    mfg_l.contains("linux") && (prod_l.contains("root hub") || prod_l.contains("host controller"))
}

struct RawUsbNode {
    sysfs_id: String,
    vendor_id: String,
    product_id: String,
    manufacturer: Option<String>,
    product_name: Option<String>,
    speed_mbps: Option<String>,
    power_control: String,
    interface_drivers: BTreeSet<String>,
}

/// Probe USB devices under `usb_root`, skipping top-level interface entries containing `:`
/// while inspecting child interface `driver` symlinks, with optional `usb.ids` lookup fallback.
pub fn probe_usb_tree_in(usb_root: &Path, usb_ids_path: Option<&Path>) -> Vec<UsbDeviceNode> {
    let Ok(entries) = fs::read_dir(usb_root) else {
        return Vec::new();
    };

    let mut iface_drivers_by_dev: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut device_dirs = Vec::new();

    for entry in entries.flatten().take(MAX_SYSFS_SCAN_ENTRIES) {
        let raw_name = entry.file_name().to_string_lossy().into_owned();
        let name = sanitize_hw_text(&raw_name, 64);
        if name.is_empty() || name != raw_name {
            continue;
        }
        let path = entry.path();
        if let Some((parent_id, _iface)) = name.split_once(':') {
            if let Some(drv) = read_symlink_basename(&path.join("driver")) {
                iface_drivers_by_dev
                    .entry(parent_id.to_string())
                    .or_default()
                    .insert(drv);
            }
            continue;
        }
        if path.is_dir() {
            device_dirs.push((name, path));
        }
    }

    let mut raw_nodes = Vec::new();
    let mut needed_vendors = HashSet::new();
    let mut needed_devices = HashSet::new();

    for (sysfs_id, dev_dir) in device_dirs {
        let Some(vendor_id) =
            read_sysfs_trimmed(&dev_dir.join("idVendor")).and_then(|s| normalize_4hex_id(&s))
        else {
            continue;
        };
        let Some(product_id) =
            read_sysfs_trimmed(&dev_dir.join("idProduct")).and_then(|s| normalize_4hex_id(&s))
        else {
            continue;
        };

        let manufacturer = read_sysfs_trimmed(&dev_dir.join("manufacturer"));
        let product_name = read_sysfs_trimmed(&dev_dir.join("product"));
        let speed_mbps = read_sysfs_trimmed(&dev_dir.join("speed"));
        let power_control =
            read_sysfs_trimmed(&dev_dir.join("power/control")).unwrap_or_else(|| "unknown".into());

        let mut drivers = iface_drivers_by_dev.remove(&sysfs_id).unwrap_or_default();
        // Also inspect child interface directories nested directly inside `dev_dir` (e.g. `3-10.4/3-10.4:1.0`).
        let iface_prefix = format!("{sysfs_id}:");
        if let Ok(children) = fs::read_dir(&dev_dir) {
            for child in children.flatten().take(MAX_USB_CHILD_SCAN) {
                let cname = child.file_name().to_string_lossy().into_owned();
                if cname.starts_with(&iface_prefix)
                    && let Some(drv) = read_symlink_basename(&child.path().join("driver"))
                {
                    drivers.insert(drv);
                }
            }
        }

        if manufacturer.is_none() {
            needed_vendors.insert(vendor_id.clone());
        }
        if product_name.is_none() {
            needed_devices.insert((vendor_id.clone(), product_id.clone()));
        }

        raw_nodes.push(RawUsbNode {
            sysfs_id,
            vendor_id,
            product_id,
            manufacturer,
            product_name,
            speed_mbps,
            power_control,
            interface_drivers: drivers,
        });
    }

    let usb_ids = if needed_vendors.is_empty() && needed_devices.is_empty() {
        UsbIdsSubset::default()
    } else {
        load_usb_ids_subset(usb_ids_path, &needed_vendors, &needed_devices)
    };

    let mut out: Vec<UsbDeviceNode> = raw_nodes
        .into_iter()
        .map(|node| {
            let manufacturer = node
                .manufacturer
                .or_else(|| usb_ids.vendors.get(&node.vendor_id).cloned())
                .unwrap_or_else(|| format!("Vendor {}", node.vendor_id));
            let product_name = node
                .product_name
                .or_else(|| {
                    usb_ids
                        .devices
                        .get(&(node.vendor_id.clone(), node.product_id.clone()))
                        .cloned()
                })
                .unwrap_or_else(|| format!("USB {}:{}", node.vendor_id, node.product_id));
            let is_root_hub = is_usb_root_hub_entry(
                &node.sysfs_id,
                &node.vendor_id,
                &manufacturer,
                &product_name,
            );
            UsbDeviceNode {
                sysfs_id: node.sysfs_id,
                vendor_id: node.vendor_id,
                product_id: node.product_id,
                manufacturer,
                product_name,
                speed_mbps: node.speed_mbps,
                power_control: node.power_control,
                interface_drivers: node.interface_drivers.into_iter().collect(),
                is_root_hub,
            }
        })
        .collect();

    out.sort_by(|a, b| {
        a.is_root_hub
            .cmp(&b.is_root_hub)
            .then_with(|| a.sysfs_id.cmp(&b.sysfs_id))
    });
    out
}

/// Probe live host USB topology & speed tree from `/sys/bus/usb/devices` + `/usr/share/hwdata/usb.ids`.
pub fn probe_usb_tree() -> Vec<UsbDeviceNode> {
    probe_usb_tree_in(Path::new(USB_SYSFS_ROOT), Some(Path::new(USB_IDS_PATH)))
}
