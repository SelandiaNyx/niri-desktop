//! Zero-Subprocess PCIe / IOMMU & USB Hardware Device Tree, Sanitized System Diagnostic
//! Report Generator, and Unified Per-App Launch Recipes (`device_tree`).
//!
//! - **What this file owns**:
//!   1. **PCIe & IOMMU Topology Engine** (`probe_pcie_devices[_in]`): scans `/sys/bus/pci/devices/*`
//!      for vendor/device/class, bound kernel driver, link speed/width, runtime power status, and
//!      `iommu_group` symlink group IDs, resolving human vendor/device/class names via a bounded
//!      streaming parse of `/usr/share/hwdata/pci.ids` with hex fallback (zero `lspci` spawn).
//!   2. **USB Topology & Speed Inspector** (`probe_usb_tree[_in]`): scans `/sys/bus/usb/devices/*`
//!      (skipping interface nodes containing `:` while aggregating child interface bound drivers),
//!      reading VID/PID, manufacturer, product, speed (`Mbps`), and `power/control`, with bounded
//!      `/usr/share/hwdata/usb.ids` lookup fallback.
//!   3. **Sanitized Diagnostic Report Generator** (`generate_sanitized_diagnostic_report`,
//!      `sanitize_diagnostic_text`): produces a structured Markdown diagnostic summary (OS/kernel,
//!      CPU topology, GPU topology, PCIe/IOMMU summary, USB summary, audio/Wayland/session) while
//!      redacting `$USER`, `$HOME`, `/home/<user>`, serial numbers, MAC addresses, and IPv4/IPv6.
//!   4. **Unified Per-App Launch Profiles** (`AppLaunchProfile`, `load_app_launch_profiles`,
//!      `set_app_launch_profile`): persists per-app `gamemode`, `mangohud`, `force_wayland`, and
//!      strictly validated `custom_env` recipes in `$XDG_STATE_HOME/niridesk/app_launch_profiles.json`.
//! - **Explicitly does NOT touch**: Never invokes `lspci`, `lsusb`, `pkexec`, or subprocesses,
//!   never reads `/sys/.../serial` or `/etc/machine-id`, and never alters live `/sys` or `/etc`.
//! - **Fault-isolation & safety boundaries**: Bounded reads (`8 MiB` hwdata IDs, `2 MiB` profile
//!   JSON), strict `^[A-Z_][A-Z0-9_]*$` env var naming rejecting `LD_*`/`PATH`/`BASH_ENV`/newlines/NUL,
//!   and atomic `0o600` profile persistence isolated from other state files.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::audio::pulse_library_version;
use crate::hardware::{classify_gpu_kind, discover_gpus, is_device_runtime_suspended};
use crate::system_ops::{SystemOpsError, atomic_write_file, command_in_path, detect_cpu_topology};

pub const PCI_SYSFS_ROOT: &str = "/sys/bus/pci/devices";
pub const USB_SYSFS_ROOT: &str = "/sys/bus/usb/devices";
pub const PCI_IDS_PATH: &str = "/usr/share/hwdata/pci.ids";
pub const USB_IDS_PATH: &str = "/usr/share/hwdata/usb.ids";
pub const APP_LAUNCH_PROFILES_FILENAME: &str = "app_launch_profiles.json";

const MAX_HWDATA_IDS_BYTES: u64 = 8 * 1024 * 1024;
const MAX_PROFILE_JSON_BYTES: u64 = 2 * 1024 * 1024;
const MAX_CUSTOM_ENV_VALUE_BYTES: usize = 4096;
const MAX_CUSTOM_ENV_NAME_BYTES: usize = 128;

// ============================================================================
// 1. Zero-Subprocess PCIe & IOMMU Hardware Topology Engine
// ============================================================================

/// Discovered PCIe/PCI device node with link status, kernel driver, and IOMMU group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcieDeviceInfo {
    /// PCI Bus/Device/Function address (e.g. `"0000:03:00.0"`).
    pub bdf: String,
    /// Lowercase 4-hex PCI vendor ID (e.g. `"8086"`).
    pub vendor_id: String,
    /// Lowercase 4-hex PCI device ID (e.g. `"e20b"`).
    pub device_id: String,
    /// Normalized PCI class hex code (e.g. `"0x030000"`).
    pub class_code: String,
    /// Human-readable PCI class/subclass description.
    pub class_name: String,
    /// Resolved vendor name from `pci.ids` or hex fallback.
    pub vendor_name: String,
    /// Resolved device model name from `pci.ids` or hex fallback.
    pub device_name: String,
    /// Bound kernel driver symlink basename (e.g. `"xe"`, `"nvme"`, `"xhci_hcd"`).
    pub driver: Option<String>,
    /// Active PCIe link speed string (e.g. `"16.0 GT/s PCIe"`), `None` when `"Unknown"` or absent.
    pub current_link_speed: Option<String>,
    /// Active PCIe link lane width (e.g. `Some(8)`), `None` when `0` or absent.
    pub current_link_width: Option<u32>,
    /// Runtime power status (`"active"`, `"suspended"`, `"unsupported"`).
    pub runtime_status: Option<String>,
    /// Linux IOMMU group ID from `iommu_group` symlink target basename.
    pub iommu_group: Option<u32>,
}

impl PcieDeviceInfo {
    /// Format a compact link summary such as `"Gen4 x8"` or `"16.0 GT/s PCIe x8"`.
    pub fn link_summary(&self) -> Option<String> {
        let speed_gen = self.current_link_speed.as_deref().map(pci_speed_to_gen);
        match (speed_gen, self.current_link_width) {
            (Some(link_gen), Some(w)) => Some(format!("{link_gen} x{w}")),
            (Some(link_gen), None) => Some(link_gen),
            (None, Some(w)) => Some(format!("x{w}")),
            (None, None) => None,
        }
    }
}

fn pci_speed_to_gen(speed: &str) -> String {
    let trimmed = speed.trim();
    if trimmed.starts_with("2.5") {
        "Gen1".to_string()
    } else if trimmed.starts_with("5.0") {
        "Gen2".to_string()
    } else if trimmed.starts_with("8.0") {
        "Gen3".to_string()
    } else if trimmed.starts_with("16.0") {
        "Gen4".to_string()
    } else if trimmed.starts_with("32.0") {
        "Gen5".to_string()
    } else if trimmed.starts_with("64.0") {
        "Gen6".to_string()
    } else {
        trimmed.to_string()
    }
}

fn read_sysfs_trimmed(path: &Path) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let mut buf = String::new();
    file.take(1024).read_to_string(&mut buf).ok()?;
    let trimmed = buf.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn normalize_4hex_id(raw: &str) -> Option<String> {
    let clean = raw
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X");
    if clean.len() == 4 && clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(clean.to_ascii_lowercase())
    } else {
        None
    }
}

fn normalize_pci_class_hex(raw: &str) -> (String, Option<(u8, u8, u8)>) {
    let hex = raw
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X");
    if let Ok(val) = u32::from_str_radix(hex, 16) {
        let base = ((val >> 16) & 0xff) as u8;
        let sub = ((val >> 8) & 0xff) as u8;
        let prog_if = (val & 0xff) as u8;
        (format!("0x{val:06x}"), Some((base, sub, prog_if)))
    } else {
        (raw.trim().to_string(), None)
    }
}

fn read_symlink_basename(link_path: &Path) -> Option<String> {
    let target = fs::read_link(link_path).ok()?;
    target
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn pci_class_fallback_name(base: u8, sub: u8, prog_if: u8) -> &'static str {
    match (base, sub, prog_if) {
        (0x01, 0x06, _) => "SATA controller",
        (0x01, 0x08, 0x02) => "Non-Volatile memory controller (NVMe)",
        (0x01, 0x08, _) => "Non-Volatile memory controller",
        (0x01, _, _) => "Mass storage controller",
        (0x02, 0x00, _) => "Ethernet controller",
        (0x02, 0x80, _) => "Network controller",
        (0x02, _, _) => "Network controller",
        (0x03, 0x00, _) => "VGA compatible controller",
        (0x03, 0x02, _) => "3D controller",
        (0x03, _, _) => "Display controller",
        (0x04, 0x03, _) => "Audio device",
        (0x04, _, _) => "Multimedia controller",
        (0x05, 0x00, _) => "RAM memory",
        (0x05, _, _) => "Memory controller",
        (0x06, 0x00, _) => "Host bridge",
        (0x06, 0x01, _) => "ISA bridge",
        (0x06, 0x04, _) => "PCI bridge",
        (0x06, _, _) => "Bridge",
        (0x07, _, _) => "Communication controller",
        (0x08, _, _) => "System peripheral",
        (0x0c, 0x03, 0x30) => "USB xHCI controller",
        (0x0c, 0x03, 0x40) => "USB4 Host Interface",
        (0x0c, 0x03, _) => "USB controller",
        (0x0c, 0x05, _) => "SMBus",
        (0x0c, _, _) => "Serial bus controller",
        (0x0d, 0x11, _) => "Bluetooth wireless controller",
        (0x0d, _, _) => "Wireless controller",
        (0x11, _, _) => "Signal processing controller",
        (0x12, _, _) => "Processing accelerators",
        _ => "PCI device",
    }
}

#[derive(Debug, Default)]
struct PciIdsSubset {
    vendors: HashMap<String, String>,
    devices: HashMap<(String, String), String>,
    base_classes: HashMap<u8, String>,
    subclasses: HashMap<(u8, u8), String>,
}

fn split_hex_id_and_name(s: &str, expected_hex_len: usize) -> Option<(String, &str)> {
    if s.len() <= expected_hex_len {
        return None;
    }
    let (id_part, rest) = s.split_at(expected_hex_len);
    if !id_part.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let name = rest.trim();
    if name.is_empty() {
        return None;
    }
    Some((id_part.to_ascii_lowercase(), name))
}

fn parse_pci_ids_reader<R: BufRead>(
    reader: R,
    needed_vendors: &HashSet<String>,
    needed_devices: &HashSet<(String, String)>,
    needed_classes: &HashSet<(u8, u8)>,
) -> PciIdsSubset {
    let mut out = PciIdsSubset::default();
    let mut current_vendor: Option<String> = None;
    let mut current_class: Option<u8> = None;
    let mut in_classes = false;

    for line_res in reader.lines() {
        let Ok(raw_line) = line_res else {
            break;
        };
        let trimmed_end = raw_line.trim_end_matches(['\r', '\n']);
        if trimmed_end.is_empty() || trimmed_end.starts_with('#') {
            continue;
        }

        if let Some(after_c) = trimmed_end.strip_prefix("C ") {
            in_classes = true;
            current_vendor = None;
            current_class = None;
            if let Some((cls_hex, cls_name)) = split_hex_id_and_name(after_c.trim_start(), 2)
                && let Ok(base) = u8::from_str_radix(&cls_hex, 16)
            {
                current_class = Some(base);
                if needed_classes.iter().any(|(b, _)| *b == base) {
                    out.base_classes.insert(base, cls_name.to_string());
                }
            }
            continue;
        }

        if in_classes {
            if trimmed_end.starts_with("\t\t") {
                continue;
            }
            if let Some(rest) = trimmed_end.strip_prefix('\t')
                && let Some(base) = current_class
                && let Some((sub_hex, sub_name)) = split_hex_id_and_name(rest, 2)
                && let Ok(sub) = u8::from_str_radix(&sub_hex, 16)
                && needed_classes.contains(&(base, sub))
            {
                out.subclasses.insert((base, sub), sub_name.to_string());
            }
            continue;
        }

        if trimmed_end.starts_with("\t\t") {
            continue;
        }
        if let Some(rest) = trimmed_end.strip_prefix('\t') {
            if let Some(ref vid) = current_vendor
                && let Some((did, dev_name)) = split_hex_id_and_name(rest, 4)
            {
                let key = (vid.clone(), did);
                if needed_devices.contains(&key) {
                    out.devices.insert(key, dev_name.to_string());
                }
            }
            continue;
        }

        if let Some((vid, vendor_name)) = split_hex_id_and_name(trimmed_end, 4) {
            if needed_vendors.contains(&vid) {
                out.vendors.insert(vid.clone(), vendor_name.to_string());
            }
            current_vendor = Some(vid);
        }
    }

    out
}

fn load_pci_ids_subset(
    pci_ids_path: Option<&Path>,
    needed_vendors: &HashSet<String>,
    needed_devices: &HashSet<(String, String)>,
    needed_classes: &HashSet<(u8, u8)>,
) -> PciIdsSubset {
    let Some(path) = pci_ids_path else {
        return PciIdsSubset::default();
    };
    let Ok(file) = fs::File::open(path) else {
        return PciIdsSubset::default();
    };
    let reader = BufReader::new(file.take(MAX_HWDATA_IDS_BYTES));
    parse_pci_ids_reader(reader, needed_vendors, needed_devices, needed_classes)
}

struct RawPcieNode {
    bdf: String,
    vendor_id: String,
    device_id: String,
    class_code: String,
    class_parts: Option<(u8, u8, u8)>,
    driver: Option<String>,
    current_link_speed: Option<String>,
    current_link_width: Option<u32>,
    runtime_status: Option<String>,
    iommu_group: Option<u32>,
}

/// Probe all PCIe/PCI devices under `pci_root`, resolving names via `pci_ids_path` if present.
pub fn probe_pcie_devices_in(
    pci_root: &Path,
    pci_ids_path: Option<&Path>,
) -> Vec<PcieDeviceInfo> {
    let Ok(entries) = fs::read_dir(pci_root) else {
        return Vec::new();
    };

    let mut raw_nodes = Vec::new();
    let mut needed_vendors = HashSet::new();
    let mut needed_devices = HashSet::new();
    let mut needed_classes = HashSet::new();

    for entry in entries.flatten() {
        let bdf = entry.file_name().to_string_lossy().into_owned();
        let dev_dir = entry.path();
        if !dev_dir.is_dir() {
            continue;
        }
        let Some(vendor_id) =
            read_sysfs_trimmed(&dev_dir.join("vendor")).and_then(|s| normalize_4hex_id(&s))
        else {
            continue;
        };
        let Some(device_id) =
            read_sysfs_trimmed(&dev_dir.join("device")).and_then(|s| normalize_4hex_id(&s))
        else {
            continue;
        };

        let raw_class = read_sysfs_trimmed(&dev_dir.join("class")).unwrap_or_else(|| "0x000000".into());
        let (class_code, class_parts) = normalize_pci_class_hex(&raw_class);
        if let Some((base, sub, _)) = class_parts {
            needed_classes.insert((base, sub));
        }
        needed_vendors.insert(vendor_id.clone());
        needed_devices.insert((vendor_id.clone(), device_id.clone()));

        let driver = read_symlink_basename(&dev_dir.join("driver"));
        let current_link_speed = read_sysfs_trimmed(&dev_dir.join("current_link_speed"))
            .filter(|s| !s.eq_ignore_ascii_case("unknown"));
        let current_link_width = read_sysfs_trimmed(&dev_dir.join("current_link_width"))
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&w| w > 0);
        let runtime_status = read_sysfs_trimmed(&dev_dir.join("power/runtime_status"));
        let iommu_group = read_symlink_basename(&dev_dir.join("iommu_group"))
            .and_then(|s| s.parse::<u32>().ok());

        raw_nodes.push(RawPcieNode {
            bdf,
            vendor_id,
            device_id,
            class_code,
            class_parts,
            driver,
            current_link_speed,
            current_link_width,
            runtime_status,
            iommu_group,
        });
    }

    let ids = if raw_nodes.is_empty() {
        PciIdsSubset::default()
    } else {
        load_pci_ids_subset(pci_ids_path, &needed_vendors, &needed_devices, &needed_classes)
    };

    let mut out: Vec<PcieDeviceInfo> = raw_nodes
        .into_iter()
        .map(|node| {
            let vendor_name = ids
                .vendors
                .get(&node.vendor_id)
                .cloned()
                .unwrap_or_else(|| format!("Vendor {}", node.vendor_id));
            let device_name = ids
                .devices
                .get(&(node.vendor_id.clone(), node.device_id.clone()))
                .cloned()
                .unwrap_or_else(|| format!("Device {}:{}", node.vendor_id, node.device_id));
            let class_name = match node.class_parts {
                Some((base, sub, prog_if)) => ids
                    .subclasses
                    .get(&(base, sub))
                    .cloned()
                    .or_else(|| ids.base_classes.get(&base).cloned())
                    .unwrap_or_else(|| pci_class_fallback_name(base, sub, prog_if).to_string()),
                None => "PCI device".to_string(),
            };

            PcieDeviceInfo {
                bdf: node.bdf,
                vendor_id: node.vendor_id,
                device_id: node.device_id,
                class_code: node.class_code,
                class_name,
                vendor_name,
                device_name,
                driver: node.driver,
                current_link_speed: node.current_link_speed,
                current_link_width: node.current_link_width,
                runtime_status: node.runtime_status,
                iommu_group: node.iommu_group,
            }
        })
        .collect();

    out.sort_by(|a, b| a.bdf.cmp(&b.bdf));
    out
}

/// Probe live host PCIe & IOMMU hardware topology from `/sys/bus/pci/devices` + `/usr/share/hwdata/pci.ids`.
pub fn probe_pcie_devices() -> Vec<PcieDeviceInfo> {
    probe_pcie_devices_in(Path::new(PCI_SYSFS_ROOT), Some(Path::new(PCI_IDS_PATH)))
}

// ============================================================================
// 2. Zero-Subprocess USB Topology & Speed Inspector
// ============================================================================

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

    for line_res in reader.lines() {
        let Ok(raw_line) = line_res else {
            break;
        };
        let trimmed_end = raw_line.trim_end_matches(['\r', '\n']);
        if trimmed_end.is_empty() || trimmed_end.starts_with('#') {
            continue;
        }
        // `usb.ids` appends device classes / HID / audio terminal tables prefixed by these tags
        // after the vendor/device table; stop before them so hex IDs never collide with vendors.
        if [
            "C ", "AT ", "HID ", "R ", "BIAS ", "PHY ", "HUT ", "L ", "HCC ", "VT ",
        ]
        .iter()
        .any(|tag| trimmed_end.starts_with(tag))
        {
            break;
        }

        if trimmed_end.starts_with("\t\t") {
            continue;
        }
        if let Some(rest) = trimmed_end.strip_prefix('\t') {
            if let Some(ref vid) = current_vendor
                && let Some((pid, prod_name)) = split_hex_id_and_name(rest, 4)
            {
                let key = (vid.clone(), pid);
                if needed_devices.contains(&key) {
                    out.devices.insert(key, prod_name.to_string());
                }
            }
            continue;
        }

        if let Some((vid, vendor_name)) = split_hex_id_and_name(trimmed_end, 4) {
            if needed_vendors.contains(&vid) {
                out.vendors.insert(vid.clone(), vendor_name.to_string());
            }
            current_vendor = Some(vid);
        }
    }

    out
}

fn load_usb_ids_subset(
    usb_ids_path: Option<&Path>,
    needed_vendors: &HashSet<String>,
    needed_devices: &HashSet<(String, String)>,
) -> UsbIdsSubset {
    let Some(path) = usb_ids_path else {
        return UsbIdsSubset::default();
    };
    let Ok(file) = fs::File::open(path) else {
        return UsbIdsSubset::default();
    };
    let reader = BufReader::new(file.take(MAX_HWDATA_IDS_BYTES));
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
pub fn probe_usb_tree_in(
    usb_root: &Path,
    usb_ids_path: Option<&Path>,
) -> Vec<UsbDeviceNode> {
    let Ok(entries) = fs::read_dir(usb_root) else {
        return Vec::new();
    };

    let mut iface_drivers_by_dev: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut device_dirs = Vec::new();

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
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
            for child in children.flatten() {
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

// ============================================================================
// 3. One-Click Sanitized System Diagnostic Report Generator
// ============================================================================

/// Input snapshot for deterministic Markdown diagnostic report generation and testing.
#[derive(Debug, Clone)]
pub struct DiagnosticReportSnapshot {
    pub os_pretty_name: String,
    pub kernel_release: String,
    pub arch: String,
    pub session_type: String,
    pub desktop_env: String,
    pub wayland_active: bool,
    pub niri_socket_active: bool,
    pub mem_total_mib: u64,
    pub zram_active: bool,
    pub cpu_model: String,
    pub cpu_online_count: usize,
    pub cpu_p_cores: usize,
    pub cpu_e_cores: usize,
    pub cpu_ht_threads: usize,
    pub cpu_governor: Option<String>,
    pub scx_state: String,
    pub scx_ops: Option<String>,
    pub pipewire_lib_version: String,
    pub gamemoded_installed: bool,
    pub mangohud_installed: bool,
    pub gpus: Vec<DiagnosticGpuSummary>,
    pub pcie_devices: Vec<PcieDeviceInfo>,
    pub usb_devices: Vec<UsbDeviceNode>,
}

/// Compact GPU summary embedded in [`DiagnosticReportSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticGpuSummary {
    pub card_name: String,
    pub pci_bdf: String,
    pub vendor_id: String,
    pub device_id: String,
    pub driver: String,
    pub kind_label: String,
    pub model_name: String,
    pub has_connected_display: bool,
    pub runtime_suspended: bool,
}

fn is_word_boundary(text: &str, byte_idx: usize, len: usize) -> bool {
    let before_ok = if byte_idx == 0 {
        true
    } else {
        text[..byte_idx]
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_ascii_alphanumeric() && c != '_')
    };
    let after_idx = byte_idx + len;
    let after_ok = if after_idx >= text.len() {
        true
    } else {
        text[after_idx..]
            .chars()
            .next()
            .is_some_and(|c| !c.is_ascii_alphanumeric() && c != '_')
    };
    before_ok && after_ok
}

fn replace_token_exact(text: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut pos = 0_usize;
    while let Some(rel) = text[pos..].find(needle) {
        let abs = pos + rel;
        if is_word_boundary(text, abs, needle.len()) {
            out.push_str(&text[pos..abs]);
            out.push_str(replacement);
            pos = abs + needle.len();
        } else {
            out.push_str(&text[pos..abs + needle.len()]);
            pos = abs + needle.len();
        }
    }
    out.push_str(&text[pos..]);
    out
}

fn redact_home_paths(text: &str, home_dir: Option<&str>) -> String {
    let mut res = if let Some(home) = home_dir.map(str::trim).filter(|s| !s.is_empty() && *s != "/")
    {
        let trimmed_home = home.trim_end_matches('/');
        // Replace `$HOME/...` or exact `$HOME` (with boundary check after `trimmed_home`)
        let mut out = String::with_capacity(text.len());
        let mut pos = 0_usize;
        while let Some(rel) = text[pos..].find(trimmed_home) {
            let abs = pos + rel;
            let end = abs + trimmed_home.len();
            let after_ok = text[end..]
                .chars()
                .next()
                .is_none_or(|c| c == '/' || !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '.'));
            if after_ok {
                out.push_str(&text[pos..abs]);
                out.push('~');
                pos = end;
            } else {
                out.push_str(&text[pos..end]);
                pos = end;
            }
        }
        out.push_str(&text[pos..]);
        out
    } else {
        text.to_string()
    };

    // Also normalize any other `/home/<username>` path segments -> `/home/<user>`.
    let mut out = String::with_capacity(res.len());
    let mut pos = 0_usize;
    while let Some(rel) = res[pos..].find("/home/") {
        let abs = pos + rel;
        let user_start = abs + "/home/".len();
        let user_len = res[user_start..]
            .find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '.'))
            .unwrap_or(res.len() - user_start);
        let seg = &res[user_start..user_start + user_len];
        if !seg.is_empty() && seg != "<user>" {
            out.push_str(&res[pos..user_start]);
            out.push_str("<user>");
            pos = user_start + user_len;
        } else {
            out.push_str(&res[pos..user_start + user_len]);
            pos = user_start + user_len;
        }
    }
    out.push_str(&res[pos..]);
    res = out;
    res
}

fn redact_serial_patterns(text: &str) -> String {
    let mut out_lines = Vec::new();
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        let mut handled = None;
        for marker in [
            "serialnumber:",
            "serialnumber=",
            "serial_number:",
            "serial_number=",
            "serial number:",
            "serial number=",
            "serial:",
            "serial=",
            "s/n:",
            "s/n=",
            "product_serial:",
            "product_serial=",
            "board_serial:",
            "board_serial=",
        ] {
            if let Some(idx) = lower.find(marker) {
                let prefix_end = idx + marker.len();
                let after = line[prefix_end..].trim_start();
                if !after.is_empty() && !after.starts_with("<redacted") {
                    handled = Some(format!("{} <redacted-serial>", line[..prefix_end].trim_end()));
                    break;
                }
            }
        }
        out_lines.push(handled.unwrap_or_else(|| line.to_string()));
    }
    let mut joined = out_lines.join("\n");
    if text.ends_with('\n') {
        joined.push('\n');
    }
    joined
}

fn is_mac_address_at(bytes: &[u8], i: usize) -> Option<usize> {
    // Standard 17-char 6-byte MAC: `XX:XX:XX:XX:XX:XX` or `XX-XX-XX-XX-XX-XX`
    if i + 17 > bytes.len() {
        return None;
    }
    let sep = bytes[i + 2];
    if sep != b':' && sep != b'-' {
        return None;
    }
    if i > 0 && (bytes[i - 1].is_ascii_hexdigit() || bytes[i - 1] == sep) {
        return None;
    }
    for g in 0..6 {
        let base = i + g * 3;
        if !bytes[base].is_ascii_hexdigit() || !bytes[base + 1].is_ascii_hexdigit() {
            return None;
        }
        if g < 5 && bytes[base + 2] != sep {
            return None;
        }
    }
    let end = i + 17;
    if end < bytes.len() && (bytes[end].is_ascii_hexdigit() || bytes[end] == sep) {
        return None;
    }
    Some(end)
}

fn redact_mac_addresses(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0_usize;
    let mut last_copied = 0_usize;
    while i < bytes.len() {
        if let Some(end) = is_mac_address_at(bytes, i) {
            out.push_str(&text[last_copied..i]);
            out.push_str("<redacted-mac>");
            last_copied = end;
            i = end;
        } else {
            let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
            i += ch_len;
        }
    }
    out.push_str(&text[last_copied..]);
    out
}

fn parse_ipv4_at(bytes: &[u8], i: usize) -> Option<usize> {
    if !bytes[i].is_ascii_digit() {
        return None;
    }
    if i > 0
        && (bytes[i - 1].is_ascii_alphanumeric()
            || bytes[i - 1] == b'.'
            || bytes[i - 1] == b':'
            || bytes[i - 1] == b'_')
    {
        return None;
    }
    let mut cur = i;
    for oct in 0..4 {
        let start = cur;
        while cur < bytes.len() && bytes[cur].is_ascii_digit() && cur - start < 4 {
            cur += 1;
        }
        let seg = std::str::from_utf8(&bytes[start..cur]).ok()?;
        if seg.is_empty() || seg.len() > 3 || seg.parse::<u8>().is_err() {
            return None;
        }
        if oct < 3 {
            if cur >= bytes.len() || bytes[cur] != b'.' {
                return None;
            }
            cur += 1;
        }
    }
    // Optional `/prefix` CIDR suffix
    if cur + 1 < bytes.len() && bytes[cur] == b'/' && bytes[cur + 1].is_ascii_digit() {
        let p_start = cur + 1;
        let mut p_end = p_start;
        while p_end < bytes.len() && bytes[p_end].is_ascii_digit() && p_end - p_start < 3 {
            p_end += 1;
        }
        if let Ok(prefix) = std::str::from_utf8(&bytes[p_start..p_end])
            .unwrap_or("")
            .parse::<u8>()
            && prefix <= 32
        {
            cur = p_end;
        }
    }
    if cur < bytes.len()
        && (bytes[cur].is_ascii_alphanumeric() || bytes[cur] == b'.' || bytes[cur] == b':')
    {
        return None;
    }
    Some(cur)
}

fn redact_ipv4_addresses(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0_usize;
    let mut last_copied = 0_usize;
    while i < bytes.len() {
        if let Some(end) = parse_ipv4_at(bytes, i) {
            out.push_str(&text[last_copied..i]);
            out.push_str("<redacted-ipv4>");
            last_copied = end;
            i = end;
        } else {
            let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
            i += ch_len;
        }
    }
    out.push_str(&text[last_copied..]);
    out
}

fn is_valid_ipv6_token(core: &str) -> bool {
    if core.len() < 3 || !core.contains(':') {
        return false;
    }
    // Never mistake PCI BDF (`0000:03:00.0`) or time (`11:50:04`) or `vid:did` (`8086:e20b`) for IPv6.
    let colon_count = core.bytes().filter(|&b| b == b':').count();
    let has_double_colon = core.contains("::");
    if !has_double_colon && colon_count != 7 {
        return false;
    }
    if core.split("::").count() > 2 {
        return false;
    }
    let groups: Vec<&str> = core.split(':').collect();
    if groups.len() > 8 {
        return false;
    }
    groups.iter().all(|g| {
        g.is_empty() || (g.len() <= 4 && g.bytes().all(|b| b.is_ascii_hexdigit()))
    })
}

fn parse_ipv6_at(bytes: &[u8], i: usize) -> Option<usize> {
    if !(bytes[i].is_ascii_hexdigit() || bytes[i] == b':') {
        return None;
    }
    if i > 0
        && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b':' || bytes[i - 1] == b'.')
    {
        return None;
    }
    let mut cur = i;
    while cur < bytes.len() && (bytes[cur].is_ascii_hexdigit() || bytes[cur] == b':') {
        cur += 1;
    }
    let core = std::str::from_utf8(&bytes[i..cur]).ok()?;
    if !is_valid_ipv6_token(core) {
        return None;
    }
    // Optional `%zone` (e.g. `%eth0`, `%wlan0`)
    if cur < bytes.len() && bytes[cur] == b'%' {
        let z_start = cur + 1;
        let mut z_end = z_start;
        while z_end < bytes.len()
            && (bytes[z_end].is_ascii_alphanumeric() || matches!(bytes[z_end], b'-' | b'_'))
        {
            z_end += 1;
        }
        if z_end > z_start {
            cur = z_end;
        }
    }
    // Optional `/prefix` CIDR suffix
    if cur + 1 < bytes.len() && bytes[cur] == b'/' && bytes[cur + 1].is_ascii_digit() {
        let p_start = cur + 1;
        let mut p_end = p_start;
        while p_end < bytes.len() && bytes[p_end].is_ascii_digit() && p_end - p_start < 4 {
            p_end += 1;
        }
        if let Ok(prefix) = std::str::from_utf8(&bytes[p_start..p_end])
            .unwrap_or("")
            .parse::<u8>()
            && prefix <= 128
        {
            cur = p_end;
        }
    }
    if cur < bytes.len() && (bytes[cur].is_ascii_alphanumeric() || bytes[cur] == b'.') {
        return None;
    }
    Some(cur)
}

fn redact_ipv6_addresses(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0_usize;
    let mut last_copied = 0_usize;
    while i < bytes.len() {
        if let Some(end) = parse_ipv6_at(bytes, i) {
            out.push_str(&text[last_copied..i]);
            out.push_str("<redacted-ipv6>");
            last_copied = end;
            i = end;
        } else {
            let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
            i += ch_len;
        }
    }
    out.push_str(&text[last_copied..]);
    out
}

/// Sanitize a diagnostic report string by redacting `$HOME` (`~`), `$USER` (`<user>`),
/// `/home/<name>`, serial numbers, MAC addresses, IPv4 addresses, and IPv6 addresses
/// while leaving PCI BDFs (`0000:03:00.0`), USB VID:PIDs, and kernel versions intact.
pub fn sanitize_diagnostic_text(
    raw: &str,
    username: Option<&str>,
    home_dir: Option<&str>,
) -> String {
    let step1 = redact_home_paths(raw, home_dir);
    let step2 = if let Some(user) = username.map(str::trim).filter(|u| !u.is_empty()) {
        replace_token_exact(&step1, user, "<user>")
    } else {
        step1
    };
    let step3 = redact_serial_patterns(&step2);
    let step4 = redact_mac_addresses(&step3);
    let step5 = redact_ipv4_addresses(&step4);
    redact_ipv6_addresses(&step5)
}

/// Render a structured Markdown diagnostic report from `snap` and apply full redaction.
pub fn render_sanitized_diagnostic_report(
    snap: &DiagnosticReportSnapshot,
    username: Option<&str>,
    home_dir: Option<&str>,
) -> String {
    use std::fmt::Write as _;

    let mut md = String::with_capacity(4096);
    let _ = writeln!(md, "# NiriDesk Sanitized Diagnostic Report\n");
    let _ = writeln!(md, "## OS & Session");
    let _ = writeln!(md, "- **OS**: {}", snap.os_pretty_name);
    let _ = writeln!(md, "- **Kernel**: {}", snap.kernel_release);
    let _ = writeln!(md, "- **Architecture**: {}", snap.arch);
    let _ = writeln!(
        md,
        "- **Session**: {} (Desktop: {}, Wayland: {}, Niri IPC: {})",
        snap.session_type,
        snap.desktop_env,
        if snap.wayland_active { "yes" } else { "no" },
        if snap.niri_socket_active { "online" } else { "offline" }
    );
    let _ = writeln!(
        md,
        "- **Memory**: {} MiB (ZRAM: {})",
        snap.mem_total_mib,
        if snap.zram_active { "active" } else { "inactive" }
    );

    let _ = writeln!(md, "\n## CPU Topology");
    let _ = writeln!(md, "- **Model**: {}", snap.cpu_model);
    let _ = writeln!(
        md,
        "- **Topology**: {} online ({} P-Cores, {} E-Cores, {} SMT threads)",
        snap.cpu_online_count, snap.cpu_p_cores, snap.cpu_e_cores, snap.cpu_ht_threads
    );
    if let Some(ref gov) = snap.cpu_governor {
        let _ = writeln!(md, "- **Governor**: {gov}");
    }
    let _ = writeln!(
        md,
        "- **Scheduler (`sched_ext`)**: {} ({})",
        snap.scx_state,
        snap.scx_ops.as_deref().unwrap_or("EEVDF/CFS")
    );

    let _ = writeln!(md, "\n## Audio & Gaming Stack");
    let _ = writeln!(md, "- **PipeWire / libpulse**: {}", snap.pipewire_lib_version);
    let _ = writeln!(
        md,
        "- **GameMode**: {} · **MangoHud**: {}",
        if snap.gamemoded_installed {
            "installed"
        } else {
            "not installed"
        },
        if snap.mangohud_installed {
            "installed"
        } else {
            "not installed"
        }
    );

    let _ = writeln!(md, "\n## GPU Topology ({})", snap.gpus.len());
    if snap.gpus.is_empty() {
        let _ = writeln!(md, "- No DRM GPUs discovered.");
    } else {
        for gpu in &snap.gpus {
            let _ = writeln!(
                md,
                "- `{}` **{}** (`{}:{}`) · {} · driver `{}` · display: {} · power: {}",
                gpu.card_name,
                gpu.model_name,
                gpu.vendor_id,
                gpu.device_id,
                gpu.kind_label,
                gpu.driver,
                if gpu.has_connected_display {
                    "connected"
                } else {
                    "headless"
                },
                if gpu.runtime_suspended {
                    "suspended"
                } else {
                    "active"
                }
            );
        }
    }

    let iommu_groups: BTreeSet<u32> = snap
        .pcie_devices
        .iter()
        .filter_map(|d| d.iommu_group)
        .collect();
    let _ = writeln!(
        md,
        "\n## PCIe & IOMMU Topology ({} devices, {} IOMMU groups)",
        snap.pcie_devices.len(),
        iommu_groups.len()
    );
    for dev in &snap.pcie_devices {
        let drv = dev.driver.as_deref().unwrap_or("unbound");
        let link = dev.link_summary().unwrap_or_else(|| "—".to_string());
        let iommu = dev
            .iommu_group
            .map_or_else(|| "—".to_string(), |g| format!("group {g}"));
        let pwr = dev.runtime_status.as_deref().unwrap_or("—");
        let _ = writeln!(
            md,
            "- `{}` [{}] **{}** — {} (`{}:{}`) · driver `{}` · link {} · IOMMU {} · {}",
            dev.bdf,
            dev.class_name,
            dev.device_name,
            dev.vendor_name,
            dev.vendor_id,
            dev.device_id,
            drv,
            link,
            iommu,
            pwr
        );
    }

    let peripheral_count = snap.usb_devices.iter().filter(|d| !d.is_root_hub).count();
    let _ = writeln!(
        md,
        "\n## USB Topology ({} peripherals, {} total nodes)",
        peripheral_count,
        snap.usb_devices.len()
    );
    for usb in &snap.usb_devices {
        let speed = usb
            .speed_mbps
            .as_deref()
            .map_or_else(|| "—".to_string(), |s| format!("{s} Mbps"));
        let drvs = if usb.interface_drivers.is_empty() {
            "none".to_string()
        } else {
            usb.interface_drivers.join(", ")
        };
        let hub_tag = if usb.is_root_hub { " [root-hub]" } else { "" };
        let _ = writeln!(
            md,
            "- `{}` **{} · {}** (`{}:{}`){} · {} · drivers [{}] · power `{}`",
            usb.sysfs_id,
            usb.manufacturer,
            usb.product_name,
            usb.vendor_id,
            usb.product_id,
            hub_tag,
            speed,
            drvs,
            usb.power_control
        );
    }

    sanitize_diagnostic_text(&md, username, home_dir)
}

fn read_os_pretty_name_fast() -> String {
    for path in ["/etc/os-release", "/usr/lib/os-release"] {
        if let Ok(raw) = fs::read_to_string(path) {
            for line in raw.lines() {
                let t = line.trim();
                if let Some(val) = t.strip_prefix("PRETTY_NAME=") {
                    let clean = val.trim().trim_matches('"').trim_matches('\'');
                    if !clean.is_empty() {
                        return clean.to_string();
                    }
                }
            }
        }
    }
    "Arch Linux".to_string()
}

fn read_mem_total_mib_fast() -> u64 {
    let Ok(raw) = fs::read_to_string("/proc/meminfo") else {
        return 0;
    };
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:")
            && let Some(kib) = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok())
        {
            return kib / 1024;
        }
    }
    0
}

/// Probe live host state (zero subprocesses, zero serial/MAC/IP harvesting) and build a
/// sanitized Markdown diagnostic report safe for issue trackers and Arch forums.
pub fn generate_sanitized_diagnostic_report() -> String {
    let cpu_topo = detect_cpu_topology();
    let pcie_devices = probe_pcie_devices();
    let usb_devices = probe_usb_tree();
    let discovered_gpus = discover_gpus();
    let gpus = discovered_gpus
        .iter()
        .map(|g| DiagnosticGpuSummary {
            card_name: g.card_name.clone(),
            pci_bdf: g.pci_bdf.clone(),
            vendor_id: g.vendor_id.clone(),
            device_id: g.device_id.clone(),
            driver: g.driver.clone(),
            kind_label: format!("{:?}", classify_gpu_kind(g)),
            model_name: g.model_name.clone(),
            has_connected_display: g.has_connected_display,
            runtime_suspended: is_device_runtime_suspended(&g.sysfs_device_path),
        })
        .collect();

    let cpu_governor = read_sysfs_trimmed(Path::new(
        "/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor",
    ));
    let scx_state = read_sysfs_trimmed(Path::new("/sys/kernel/sched_ext/state"))
        .unwrap_or_else(|| "disabled".to_string());
    let scx_ops = read_sysfs_trimmed(Path::new("/sys/kernel/sched_ext/root/ops"));
    let zram_active = fs::read_to_string("/proc/swaps")
        .map(|s| s.contains("/dev/zram"))
        .unwrap_or(false);

    let snap = DiagnosticReportSnapshot {
        os_pretty_name: read_os_pretty_name_fast(),
        kernel_release: read_sysfs_trimmed(Path::new("/proc/sys/kernel/osrelease"))
            .unwrap_or_else(|| "unknown".into()),
        arch: env::consts::ARCH.to_string(),
        session_type: env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".into()),
        desktop_env: env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| "unknown".into()),
        wayland_active: env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()),
        niri_socket_active: env::var_os("NIRI_SOCKET").is_some_and(|v| !v.is_empty()),
        mem_total_mib: read_mem_total_mib_fast(),
        zram_active,
        cpu_model: cpu_topo.model_name,
        cpu_online_count: cpu_topo.all_online_ids.len(),
        cpu_p_cores: cpu_topo.p_core_ids.len(),
        cpu_e_cores: cpu_topo.e_core_ids.len(),
        cpu_ht_threads: cpu_topo.ht_thread_ids.len(),
        cpu_governor,
        scx_state,
        scx_ops,
        pipewire_lib_version: pulse_library_version(),
        gamemoded_installed: command_in_path("gamemoderun"),
        mangohud_installed: command_in_path("mangohud"),
        gpus,
        pcie_devices,
        usb_devices,
    };

    let username = env::var("USER")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| env::var("LOGNAME").ok().filter(|s| !s.trim().is_empty()));
    let home_dir = env::var("HOME").ok().filter(|s| !s.trim().is_empty());

    render_sanitized_diagnostic_report(&snap, username.as_deref(), home_dir.as_deref())
}

// ============================================================================
// 4. Unified Per-App Launch Profiles (`app_launch_profiles.json`)
// ============================================================================

/// Per-application launch recipe persisted in `$XDG_STATE_HOME/niridesk/app_launch_profiles.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppLaunchProfile {
    #[serde(default)]
    pub gamemode: bool,
    #[serde(default)]
    pub mangohud: bool,
    #[serde(default)]
    pub force_wayland: bool,
    #[serde(default)]
    pub custom_env: BTreeMap<String, String>,
}

impl AppLaunchProfile {
    /// Returns `true` when every launch toggle is disabled and no custom environment variables are set.
    pub fn is_default(&self) -> bool {
        !self.gamemode && !self.mangohud && !self.force_wayland && self.custom_env.is_empty()
    }
}

const FORBIDDEN_CUSTOM_ENV_VARS: &[&str] = &[
    "LD_PRELOAD",
    "LD_AUDIT",
    "LD_LIBRARY_PATH",
    "LD_CONFIG",
    "LD_PROFILE",
    "LD_DYNAMIC_WEAK",
    "LD_DEBUG",
    "LD_ORIGIN_PATH",
    "LD_ASSUME_KERNEL",
    "GCONV_PATH",
    "GETCONF_DIR",
    "HOSTALIASES",
    "LOCALDOMAIN",
    "RES_OPTIONS",
    "IFS",
    "ENV",
    "BASH_ENV",
    "CDPATH",
    "GLOBIGNORE",
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "WAYLAND_DISPLAY",
    "NIRI_SOCKET",
];

/// Validate a custom environment variable name (`^[A-Z_][A-Z0-9_]*$`), rejecting dangerous
/// dynamic-linker or shell execution hijacks (`LD_PRELOAD`, `LD_*`, `BASH_ENV`, `PATH`, etc.).
pub fn validate_env_var_name(name: &str) -> Result<(), SystemOpsError> {
    if name.is_empty() || name.len() > MAX_CUSTOM_ENV_NAME_BYTES {
        return Err(SystemOpsError::Validation(
            "environment variable name must be 1..=128 ASCII characters".into(),
        ));
    }
    let bytes = name.as_bytes();
    if !(bytes[0].is_ascii_uppercase() || bytes[0] == b'_') {
        return Err(SystemOpsError::Validation(format!(
            "environment variable '{name}' must start with A-Z or '_'"
        )));
    }
    if !bytes[1..]
        .iter()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
    {
        return Err(SystemOpsError::Validation(format!(
            "environment variable '{name}' may only contain A-Z, 0-9, and '_'"
        )));
    }
    if name.starts_with("LD_") || FORBIDDEN_CUSTOM_ENV_VARS.contains(&name) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing protected or dynamic-linker environment variable '{name}'"
        )));
    }
    Ok(())
}

/// Validate a custom environment variable value (forbids NUL, CR, LF, and excessive length).
pub fn validate_env_var_value(value: &str) -> Result<(), SystemOpsError> {
    if value.len() > MAX_CUSTOM_ENV_VALUE_BYTES {
        return Err(SystemOpsError::Validation(
            "environment variable value exceeds 4096 bytes".into(),
        ));
    }
    if value.bytes().any(|b| matches!(b, b'\0' | b'\n' | b'\r')) {
        return Err(SystemOpsError::Validation(
            "environment variable value must not contain NUL or newline characters".into(),
        ));
    }
    Ok(())
}

/// Validate every `custom_env` entry inside an [`AppLaunchProfile`].
pub fn validate_app_launch_profile(profile: &AppLaunchProfile) -> Result<(), SystemOpsError> {
    for (k, v) in &profile.custom_env {
        validate_env_var_name(k)?;
        validate_env_var_value(v)?;
    }
    Ok(())
}

fn sanitize_loaded_profile(mut profile: AppLaunchProfile) -> AppLaunchProfile {
    profile
        .custom_env
        .retain(|k, v| validate_env_var_name(k).is_ok() && validate_env_var_value(v).is_ok());
    profile
}

/// Load all per-application launch profiles from `<state_dir>/app_launch_profiles.json`.
/// Invalid `custom_env` entries or unreadable files degrade gracefully without affecting launches.
pub fn load_app_launch_profiles(state_dir: &Path) -> BTreeMap<String, AppLaunchProfile> {
    let path = state_dir.join(APP_LAUNCH_PROFILES_FILENAME);
    let Ok(file) = fs::File::open(path) else {
        return BTreeMap::new();
    };
    let mut bytes = Vec::new();
    if file
        .take(MAX_PROFILE_JSON_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() as u64 > MAX_PROFILE_JSON_BYTES
    {
        return BTreeMap::new();
    }
    let Ok(raw) = serde_json::from_slice::<BTreeMap<String, AppLaunchProfile>>(&bytes) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (desktop_id, prof) in raw {
        let clean = sanitize_loaded_profile(prof);
        if !clean.is_default() && !desktop_id.trim().is_empty() {
            out.insert(desktop_id, clean);
        }
    }
    out
}

/// Persist or remove (when `profile.is_default()`) a validated per-application launch profile
/// in `<state_dir>/app_launch_profiles.json` atomically (`0o600`).
pub fn set_app_launch_profile(
    state_dir: &Path,
    desktop_id: &str,
    profile: &AppLaunchProfile,
) -> Result<(), SystemOpsError> {
    let trimmed_id = desktop_id.trim();
    if trimmed_id.is_empty()
        || trimmed_id.len() > 256
        || trimmed_id.contains('/')
        || trimmed_id.bytes().any(|b| matches!(b, b'\0' | b'\n' | b'\r'))
    {
        return Err(SystemOpsError::Validation(
            "invalid desktop_id for app launch profile".into(),
        ));
    }
    validate_app_launch_profile(profile)?;

    let mut current = load_app_launch_profiles(state_dir);
    if profile.is_default() {
        current.remove(trimmed_id);
    } else {
        current.insert(trimmed_id.to_string(), profile.clone());
    }

    let mut bytes = serde_json::to_vec_pretty(&current)?;
    bytes.push(b'\n');
    atomic_write_file(&state_dir.join(APP_LAUNCH_PROFILES_FILENAME), &bytes, 0o600)?;
    Ok(())
}

// ============================================================================
// 5. Unit Tests (Temp Sysfs, pci.ids/usb.ids, Redaction & Launch Profiles)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(prefix: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn pcie_probe_reads_sysfs_iommu_driver_link_and_pci_ids_with_graceful_fallback() {
        let tmp = unique_temp_dir("niridesk-pcie-test");
        let pci_root = tmp.join("sys_pci");
        fs::create_dir_all(&pci_root).unwrap();

        // Device 1: Discrete GPU with link speed/width, driver symlink, iommu_group symlink
        let gpu_dir = pci_root.join("0000:01:00.0");
        fs::create_dir_all(gpu_dir.join("power")).unwrap();
        fs::write(gpu_dir.join("vendor"), "0x8086\n").unwrap();
        fs::write(gpu_dir.join("device"), "0xe20b\n").unwrap();
        fs::write(gpu_dir.join("class"), "0x030000\n").unwrap();
        fs::write(gpu_dir.join("current_link_speed"), "16.0 GT/s PCIe\n").unwrap();
        fs::write(gpu_dir.join("current_link_width"), "8\n").unwrap();
        fs::write(gpu_dir.join("power/runtime_status"), "active\n").unwrap();
        symlink("../../../bus/pci/drivers/xe", gpu_dir.join("driver")).unwrap();
        symlink("../../../kernel/iommu_groups/14", gpu_dir.join("iommu_group")).unwrap();

        // Device 2: NVMe with unknown vendor/device -> graceful hex fallback
        let nvme_dir = pci_root.join("0000:04:00.0");
        fs::create_dir_all(nvme_dir.join("power")).unwrap();
        fs::write(nvme_dir.join("vendor"), "0x144d\n").unwrap();
        fs::write(nvme_dir.join("device"), "0xa80c\n").unwrap();
        fs::write(nvme_dir.join("class"), "0x010802\n").unwrap();
        fs::write(nvme_dir.join("current_link_speed"), "Unknown\n").unwrap();
        fs::write(nvme_dir.join("current_link_width"), "0\n").unwrap();
        fs::write(nvme_dir.join("power/runtime_status"), "suspended\n").unwrap();
        symlink("../../../bus/pci/drivers/nvme", nvme_dir.join("driver")).unwrap();
        symlink("../../../kernel/iommu_groups/15", nvme_dir.join("iommu_group")).unwrap();

        let pci_ids = tmp.join("pci.ids");
        fs::write(
            &pci_ids,
            "\
# sample pci.ids
8086  Intel Corporation
\te20b  Battlemage G21 [Arc B580]
\t\t8086 1100  Arc B580 Limited Edition
C 03  Display controller
\t00  VGA compatible controller
",
        )
        .unwrap();

        let found = probe_pcie_devices_in(&pci_root, Some(&pci_ids));
        assert_eq!(found.len(), 2);

        let gpu = &found[0];
        assert_eq!(gpu.bdf, "0000:01:00.0");
        assert_eq!(gpu.vendor_id, "8086");
        assert_eq!(gpu.device_id, "e20b");
        assert_eq!(gpu.vendor_name, "Intel Corporation");
        assert_eq!(gpu.device_name, "Battlemage G21 [Arc B580]");
        assert_eq!(gpu.class_name, "VGA compatible controller");
        assert_eq!(gpu.driver.as_deref(), Some("xe"));
        assert_eq!(gpu.iommu_group, Some(14));
        assert_eq!(gpu.link_summary().as_deref(), Some("Gen4 x8"));
        assert_eq!(gpu.runtime_status.as_deref(), Some("active"));

        let nvme = &found[1];
        assert_eq!(nvme.vendor_name, "Vendor 144d");
        assert_eq!(nvme.device_name, "Device 144d:a80c");
        assert_eq!(nvme.class_name, "Non-Volatile memory controller (NVMe)");
        assert_eq!(nvme.driver.as_deref(), Some("nvme"));
        assert_eq!(nvme.iommu_group, Some(15));
        assert_eq!(nvme.link_summary(), None);

        // Missing pci.ids must fall back cleanly without failing
        let fallback_only = probe_pcie_devices_in(&pci_root, Some(&tmp.join("missing.ids")));
        assert_eq!(fallback_only[0].vendor_name, "Vendor 8086");
        assert_eq!(fallback_only[0].device_name, "Device 8086:e20b");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn usb_probe_skips_colon_interfaces_aggregates_drivers_and_uses_usb_ids_fallback() {
        let tmp = unique_temp_dir("niridesk-usb-test");
        let usb_root = tmp.join("sys_usb");
        fs::create_dir_all(&usb_root).unwrap();

        // USB peripheral 3-10.4 with child interface drivers in both sibling & nested layouts
        let dev_dir = usb_root.join("3-10.4");
        fs::create_dir_all(dev_dir.join("power")).unwrap();
        fs::write(dev_dir.join("idVendor"), "1532\n").unwrap();
        fs::write(dev_dir.join("idProduct"), "00c5\n").unwrap();
        fs::write(dev_dir.join("speed"), "1000\n").unwrap();
        fs::write(dev_dir.join("power/control"), "on\n").unwrap();
        // Nested interface dir
        let nested_iface = dev_dir.join("3-10.4:1.0");
        fs::create_dir_all(&nested_iface).unwrap();
        symlink("../../../../../bus/usb/drivers/usbhid", nested_iface.join("driver")).unwrap();
        // Top-level interface dir (must be skipped as device, driver aggregated!)
        let sibling_iface = usb_root.join("3-10.4:1.1");
        fs::create_dir_all(&sibling_iface).unwrap();
        symlink("../../../../../bus/usb/drivers/snd-usb-audio", sibling_iface.join("driver"))
            .unwrap();

        // Root hub usb1
        let hub_dir = usb_root.join("usb1");
        fs::create_dir_all(hub_dir.join("power")).unwrap();
        fs::write(hub_dir.join("idVendor"), "1d6b\n").unwrap();
        fs::write(hub_dir.join("idProduct"), "0002\n").unwrap();
        fs::write(hub_dir.join("manufacturer"), "Linux 6.18.0 xhci-hcd\n").unwrap();
        fs::write(hub_dir.join("product"), "xHCI Host Controller\n").unwrap();
        fs::write(hub_dir.join("speed"), "480\n").unwrap();
        fs::write(hub_dir.join("power/control"), "auto\n").unwrap();

        let usb_ids = tmp.join("usb.ids");
        fs::write(
            &usb_ids,
            "\
1532  Razer USA, Ltd
\t00c5  DeathAdder V3 HyperSpeed
C 03  Human Interface Device
\t01  Boot Interface Subclass
",
        )
        .unwrap();

        let nodes = probe_usb_tree_in(&usb_root, Some(&usb_ids));
        assert_eq!(nodes.len(), 2);

        let mouse = &nodes[0];
        assert_eq!(mouse.sysfs_id, "3-10.4");
        assert!(!mouse.is_root_hub);
        assert_eq!(mouse.manufacturer, "Razer USA, Ltd");
        assert_eq!(mouse.product_name, "DeathAdder V3 HyperSpeed");
        assert_eq!(mouse.speed_mbps.as_deref(), Some("1000"));
        assert_eq!(mouse.power_control, "on");
        assert_eq!(
            mouse.interface_drivers,
            vec!["snd-usb-audio".to_string(), "usbhid".to_string()]
        );

        let hub = &nodes[1];
        assert_eq!(hub.sysfs_id, "usb1");
        assert!(hub.is_root_hub);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn diagnostic_sanitizer_redacts_pii_and_network_while_preserving_pci_and_usb_ids() {
        let raw = "\
User: alice
Config: /home/alice/.config/niri/config.kdl
AltPath: /home/bob/notes.txt
Serial: SN-9988776655
SerialNumber=XYZ123456
MAC: 6C:2F:80:90:A3:7A and AA-BB-CC-DD-EE-FF
IPv4: 192.168.50.12/24 and 10.0.0.7
IPv6: fe80::1ff:fe23:4567:890a%wlan0 and 2001:db8:85a3::8a2e:370:7334/64
PCI: 0000:0a:00.0 (8086:e20b) driver xe IOMMU group 14
Kernel: 6.18.3-zen1-1-zen
USB: 3-10.4 (1532:00c5) 480 Mbps
";
        let clean = sanitize_diagnostic_text(raw, Some("alice"), Some("/home/alice"));
        assert!(!clean.contains("alice"), "username leaked: {clean}");
        assert!(!clean.contains("bob"), "other home username leaked: {clean}");
        assert!(!clean.contains("SN-9988776655"), "serial leaked: {clean}");
        assert!(!clean.contains("XYZ123456"), "serial= leaked: {clean}");
        assert!(!clean.contains("6C:2F:80:90:A3:7A"), "MAC leaked: {clean}");
        assert!(!clean.contains("AA-BB-CC-DD-EE-FF"), "hyphen MAC leaked: {clean}");
        assert!(!clean.contains("192.168.50.12"), "IPv4 leaked: {clean}");
        assert!(!clean.contains("10.0.0.7"), "IPv4 leaked: {clean}");
        assert!(!clean.contains("fe80::"), "IPv6 leaked: {clean}");
        assert!(!clean.contains("2001:db8"), "IPv6 leaked: {clean}");

        assert!(clean.contains("~/.config/niri/config.kdl"));
        assert!(clean.contains("/home/<user>/notes.txt"));
        assert!(clean.contains("<redacted-serial>"));
        assert!(clean.contains("<redacted-mac>"));
        assert!(clean.contains("<redacted-ipv4>"));
        assert!(clean.contains("<redacted-ipv6>"));
        assert!(clean.contains("0000:0a:00.0"));
        assert!(clean.contains("8086:e20b"));
        assert!(clean.contains("6.18.3-zen1-1-zen"));
        assert!(clean.contains("1532:00c5"));
    }

    #[test]
    fn app_launch_profiles_validate_env_vars_and_roundtrip_atomically() {
        let tmp = unique_temp_dir("niridesk-launch-profiles");

        assert!(validate_env_var_name("PROTON_ENABLE_WAYLAND").is_ok());
        assert!(validate_env_var_name("_GL_SYNC_TO_VBLANK").is_ok());
        assert!(validate_env_var_name("bad_lower").is_err());
        assert!(validate_env_var_name("123BAD").is_err());
        assert!(validate_env_var_name("FOO-BAR").is_err());
        assert!(validate_env_var_name("LD_PRELOAD").is_err());
        assert!(validate_env_var_name("LD_LIBRARY_PATH").is_err());
        assert!(validate_env_var_name("BASH_ENV").is_err());
        assert!(validate_env_var_name("PATH").is_err());
        assert!(validate_env_var_value("ok_val=1").is_ok());
        assert!(validate_env_var_value("bad\nline").is_err());
        assert!(validate_env_var_value("bad\0nul").is_err());

        let mut env = BTreeMap::new();
        env.insert("DXVK_HUD".to_string(), "fps".to_string());
        let profile = AppLaunchProfile {
            gamemode: true,
            mangohud: true,
            force_wayland: true,
            custom_env: env,
        };
        set_app_launch_profile(&tmp, "steam.desktop", &profile).unwrap();

        let loaded = load_app_launch_profiles(&tmp);
        assert_eq!(loaded.get("steam.desktop"), Some(&profile));

        // Resetting to default removes entry cleanly
        set_app_launch_profile(&tmp, "steam.desktop", &AppLaunchProfile::default()).unwrap();
        assert!(!load_app_launch_profiles(&tmp).contains_key("steam.desktop"));

        // Invalid hand-edited entries in JSON are stripped safely on load
        fs::write(
            tmp.join(APP_LAUNCH_PROFILES_FILENAME),
            r#"{"evil.desktop":{"gamemode":true,"custom_env":{"LD_PRELOAD":"/tmp/evil.so","GOOD_VAR":"1","BAD\nVAR":"2"}}}"#,
        )
        .unwrap();
        let sanitized = load_app_launch_profiles(&tmp);
        let evil = sanitized.get("evil.desktop").unwrap();
        assert!(evil.gamemode);
        assert_eq!(evil.custom_env.len(), 1);
        assert_eq!(evil.custom_env.get("GOOD_VAR").map(String::as_str), Some("1"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn probes_live_host_pcie_usb_and_sanitized_report_readonly() {
        let pcie = probe_pcie_devices();
        let host_has_pcie = fs::read_dir("/sys/bus/pci/devices")
            .ok()
            .is_some_and(|mut it| it.next().is_some());
        if host_has_pcie {
            assert!(!pcie.is_empty(), "expected live host PCIe devices");
        }
        let usb = probe_usb_tree();
        // Headless VMs and CI containers frequently have no USB host controllers.
        let host_has_usb = fs::read_dir("/sys/bus/usb/devices").ok().is_some_and(|it| {
            it.flatten()
                .any(|entry| entry.path().join("idVendor").is_file())
        });
        if host_has_usb {
            assert!(!usb.is_empty(), "expected live host USB nodes");
        }

        let report = generate_sanitized_diagnostic_report();
        assert!(report.contains("# NiriDesk Sanitized Diagnostic Report"));
        assert!(report.contains("## PCIe & IOMMU Topology"));
        assert!(report.contains("## USB Topology"));
        if let Ok(home) = env::var("HOME")
            && !home.trim().is_empty()
            && home != "/"
        {
            assert!(
                !report.contains(&home),
                "sanitized report leaked HOME path: {home}"
            );
        }
    }
}
