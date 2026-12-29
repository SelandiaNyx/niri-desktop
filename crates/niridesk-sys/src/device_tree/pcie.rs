//! Zero-Subprocess PCIe & IOMMU Hardware Topology Engine (`device_tree::pcie`).
//!
//! - **What this file owns**: Scanning `/sys/bus/pci/devices/*` for vendor/device/class, bound
//!   kernel driver, link speed/width, runtime power status, and `iommu_group` IDs, with bounded
//!   streaming lookup against `/usr/share/hwdata/pci.ids` and graceful hex fallbacks.
//! - **Shared helpers**: Exports `read_sysfs_trimmed`, `normalize_4hex_id`, `read_symlink_basename`,
//!   and `split_hex_id_and_name` as `pub(super)` for `device_tree::usb` and `device_tree::report`.
//! - **Explicitly does NOT touch**: Never spawns `lspci` or mutates `/sys`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::BufRead;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::sanitize_hw::{
    MAX_HW_TEXT_CHARS, MAX_SYSFS_ATTR_BYTES, MAX_SYSFS_SCAN_ENTRIES, for_each_hwdata_line,
    open_hwdata_ids_reader, sanitize_hw_text,
};
use super::{PCI_IDS_PATH, PCI_SYSFS_ROOT};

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

pub(super) fn read_sysfs_trimmed(path: &Path) -> Option<String> {
    let raw = crate::fs_safe::read_string_bounded_strict(path, MAX_SYSFS_ATTR_BYTES, false).ok()?;
    let cleaned = sanitize_hw_text(&raw, MAX_HW_TEXT_CHARS);
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

pub(super) fn normalize_4hex_id(raw: &str) -> Option<String> {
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
    if !hex.is_empty()
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
        && let Ok(val) = u32::from_str_radix(hex, 16)
    {
        let base = ((val >> 16) & 0xff) as u8;
        let sub = ((val >> 8) & 0xff) as u8;
        let prog_if = (val & 0xff) as u8;
        (format!("0x{val:06x}"), Some((base, sub, prog_if)))
    } else {
        (sanitize_hw_text(raw, 32), None)
    }
}

pub(super) fn read_symlink_basename(link_path: &Path) -> Option<String> {
    let target = fs::read_link(link_path).ok()?;
    target
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| sanitize_hw_text(s, MAX_HW_TEXT_CHARS))
        .filter(|s| !s.is_empty())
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

pub(super) fn split_hex_id_and_name(s: &str, expected_hex_len: usize) -> Option<(String, &str)> {
    if s.len() <= expected_hex_len || !s.is_char_boundary(expected_hex_len) {
        return None;
    }
    if !s.as_bytes()[..expected_hex_len]
        .iter()
        .all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let (id_part, rest) = s.split_at(expected_hex_len);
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

    for_each_hwdata_line(reader, |trimmed_end| {
        if trimmed_end.is_empty() || trimmed_end.starts_with('#') {
            return true;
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
                    let clean = sanitize_hw_text(cls_name, MAX_HW_TEXT_CHARS);
                    if !clean.is_empty() {
                        out.base_classes.insert(base, clean);
                    }
                }
            }
            return true;
        }

        if in_classes {
            if trimmed_end.starts_with("\t\t") {
                return true;
            }
            if let Some(rest) = trimmed_end.strip_prefix('\t')
                && let Some(base) = current_class
                && let Some((sub_hex, sub_name)) = split_hex_id_and_name(rest, 2)
                && let Ok(sub) = u8::from_str_radix(&sub_hex, 16)
                && needed_classes.contains(&(base, sub))
            {
                let clean = sanitize_hw_text(sub_name, MAX_HW_TEXT_CHARS);
                if !clean.is_empty() {
                    out.subclasses.insert((base, sub), clean);
                }
            }
            return true;
        }

        if trimmed_end.starts_with("\t\t") {
            return true;
        }
        if let Some(rest) = trimmed_end.strip_prefix('\t') {
            if let Some(ref vid) = current_vendor
                && let Some((did, dev_name)) = split_hex_id_and_name(rest, 4)
            {
                let key = (vid.clone(), did);
                if needed_devices.contains(&key) {
                    let clean = sanitize_hw_text(dev_name, MAX_HW_TEXT_CHARS);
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

fn load_pci_ids_subset(
    pci_ids_path: Option<&Path>,
    needed_vendors: &HashSet<String>,
    needed_devices: &HashSet<(String, String)>,
    needed_classes: &HashSet<(u8, u8)>,
) -> PciIdsSubset {
    let Some(reader) = pci_ids_path.and_then(open_hwdata_ids_reader) else {
        return PciIdsSubset::default();
    };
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

    for entry in entries.flatten().take(MAX_SYSFS_SCAN_ENTRIES) {
        let raw_bdf = entry.file_name().to_string_lossy().into_owned();
        let bdf = sanitize_hw_text(&raw_bdf, 64);
        if bdf.is_empty() || bdf != raw_bdf {
            continue;
        }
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

        let raw_class =
            read_sysfs_trimmed(&dev_dir.join("class")).unwrap_or_else(|| "0x000000".into());
        let (class_code, class_parts) = normalize_pci_class_hex(&raw_class);
        if let Some((base, sub, _)) = class_parts {
            needed_classes.insert((base, sub));
        }
        needed_vendors.insert(vendor_id.clone());
        needed_devices.insert((vendor_id.clone(), device_id.clone()));

        let driver = read_symlink_basename(&dev_dir.join("driver"));
        let runtime_status = read_sysfs_trimmed(&dev_dir.join("power/runtime_status"));
        // Reading PCI configuration space may itself wake a device. Keep
        // identity and IOMMU information even when link details are unsafe.
        let link = |name: &str| crate::fs_safe::runtime_power::may_sample(&dev_dir)
                .then(|| read_sysfs_trimmed(&dev_dir.join(name))).flatten();
        let current_link_speed = link("current_link_speed")
            .filter(|s| !s.eq_ignore_ascii_case("unknown"));
        let current_link_width = link("current_link_width")
            .and_then(|s| s.parse::<u32>().ok()).filter(|&w| w > 0);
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
