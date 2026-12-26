//! Deep GPU & PCIe hardware inspector: link speed/width, VRAM & Resizable BAR (ReBAR),
//! Vulkan ICD manifests, and vendor-matched VA-API drivers.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hardware::{
    GpuDeviceInfo, discover_gpus, is_device_runtime_suspended, query_xe_vram_ioctl,
};
use super::{
    DRI_LIB_DIR, IORESOURCE_MEM, PCI_SYSFS_ROOT, REBAR_BAR_THRESHOLD_BYTES, VULKAN_ICD_DIR,
    read_trimmed_file, read_u64_file, strip_bidi_and_control,
};

// ---------------------------------------------------------------------------

/// Deep PCIe link, VRAM, Resizable BAR (ReBAR), Vulkan ICD, and VA-API driver capability snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuHardwareDepthInfo {
    pub pci_bdf: String,
    pub model_name: String,
    pub driver: String,
    pub pcie_current_speed: Option<String>,
    pub pcie_current_width: Option<u8>,
    pub pcie_max_speed: Option<String>,
    pub pcie_max_width: Option<u8>,
    pub vram_total_bytes: Option<u64>,
    pub rebar_likely_active: bool,
    pub vulkan_icds: Vec<String>,
    pub vaapi_drivers: Vec<String>,
}

fn parse_pci_link_speed(raw: Option<String>) -> Option<String> {
    let val = strip_bidi_and_control(&raw?);
    if val.eq_ignore_ascii_case("unknown") || val.is_empty() {
        None
    } else {
        Some(val)
    }
}

fn strip_single_hex_prefix(s: &str) -> &str {
    s.strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s)
}

fn is_safe_pci_bdf(bdf: &str) -> bool {
    !bdf.is_empty()
        && bdf.len() <= 32
        && !bdf.contains("..")
        && bdf
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.'))
}

fn parse_pci_link_width(raw: Option<String>) -> Option<u8> {
    let width = raw?.parse::<u8>().ok()?;
    // Integrated root-complex GPUs report width `0` or `255` (`0xff`) when not behind a PCIe link.
    if width == 0 || width == u8::MAX {
        None
    } else {
        Some(width)
    }
}

/// Detect whether PCIe Resizable BAR (ReBAR) is likely active by checking PCI memory BAR spans
/// in `/sys/bus/pci/devices/<bdf>/resource` for any memory aperture exceeding 256 MiB.
pub fn parse_pci_resource_rebar(raw: &str) -> bool {
    for line in raw.lines() {
        let mut parts = line.split_whitespace();
        let (Some(start_s), Some(end_s), Some(flags_s)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let Ok(start) = u64::from_str_radix(strip_single_hex_prefix(start_s), 16) else {
            continue;
        };
        let Ok(end) = u64::from_str_radix(strip_single_hex_prefix(end_s), 16) else {
            continue;
        };
        let Ok(flags) = u64::from_str_radix(strip_single_hex_prefix(flags_s), 16) else {
            continue;
        };
        if (flags & IORESOURCE_MEM) == 0 || end <= start {
            continue;
        }
        let size = end.saturating_sub(start).saturating_add(1);
        if size > REBAR_BAR_THRESHOLD_BYTES {
            return true;
        }
    }
    false
}

/// Byte ceiling for Vulkan ICD JSON manifests under `/usr/share/vulkan/icd.d`.
const MAX_VULKAN_ICD_JSON_BYTES: usize = 64 * 1024;
/// Byte ceiling for PCI sysfs `resource` (sysfs reports `st_size == PAGE_SIZE` = 4096).
const MAX_PCI_RESOURCE_BYTES: usize = 16 * 1024;

/// Scan a Vulkan ICD manifest directory (e.g. `/usr/share/vulkan/icd.d`) for installed ICDs.
pub fn scan_vulkan_icds_in(icd_dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(icd_dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json") && p.is_file())
        .collect();
    paths.sort();

    let mut out = BTreeSet::new();
    for path in paths {
        let Ok(raw) =
            crate::fs_safe::read_string_bounded_strict(&path, MAX_VULKAN_ICD_JSON_BYTES, false)
        else {
            continue;
        };
        if let Ok(json) = serde_json::from_str::<Value>(&raw)
            && let Some(icd_obj) = json.get("ICD")
            && let Some(lib) = icd_obj.get("library_path").and_then(Value::as_str)
        {
            let lib_name = Path::new(lib)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(lib);
            let clean_lib = strip_bidi_and_control(lib_name);
            if clean_lib.is_empty() {
                continue;
            }
            let label = match icd_obj.get("api_version").and_then(Value::as_str) {
                Some(ver) => {
                    let clean_ver = strip_bidi_and_control(ver);
                    if clean_ver.is_empty() {
                        clean_lib
                    } else {
                        format!("{clean_lib} ({clean_ver})")
                    }
                }
                _ => clean_lib,
            };
            out.insert(label);
            continue;
        }
        if let Some(stem) = path.file_name().and_then(|s| s.to_str()) {
            let clean_stem = strip_bidi_and_control(stem);
            if !clean_stem.is_empty() {
                out.insert(clean_stem);
            }
        }
    }
    out.into_iter().collect()
}

/// Scan a DRI driver directory (e.g. `/usr/lib/dri`) for installed `*_drv_video.so` VA-API drivers.
pub fn scan_vaapi_drivers_in(dri_dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dri_dir) else {
        return Vec::new();
    };
    let mut out = BTreeSet::new();
    for entry in entries.flatten() {
        let name = strip_bidi_and_control(&entry.file_name().to_string_lossy());
        if name.ends_with("_drv_video.so") {
            out.insert(name);
        }
    }
    out.into_iter().collect()
}

fn filter_vulkan_icds_for_gpu(all_icds: &[String], vendor_id: &str) -> Vec<String> {
    let vendor_matches: Vec<String> = all_icds
        .iter()
        .filter(|icd| {
            let lower = icd.to_ascii_lowercase();
            match vendor_id {
                "8086" => lower.contains("intel") || lower.contains("hasvk") || lower.contains("anv"),
                "1002" => lower.contains("radeon") || lower.contains("amd") || lower.contains("radv"),
                "10de" => {
                    lower.contains("nvidia") || lower.contains("nouveau") || lower.contains("nvk")
                }
                _ => true,
            }
        })
        .cloned()
        .collect();

    if vendor_matches.is_empty() && !matches!(vendor_id, "8086" | "1002" | "10de") {
        all_icds.to_vec()
    } else {
        vendor_matches
    }
}

fn filter_vaapi_drivers_for_gpu(
    all_drivers: &[String],
    vendor_id: &str,
    driver: &str,
) -> Vec<String> {
    all_drivers
        .iter()
        .filter(|drv| {
            let lower = drv.to_ascii_lowercase();
            match vendor_id {
                "8086" => lower.starts_with("ihd_") || lower.starts_with("i965_"),
                "1002" => lower.starts_with("radeonsi_") || lower.starts_with("r600_"),
                "10de" => lower.starts_with("nvidia_") || lower.starts_with("nouveau_"),
                _ if driver.contains("virtio") => lower.starts_with("virtio_gpu_"),
                _ => true,
            }
        })
        .cloned()
        .collect()
}

/// Testable deep GPU & PCIe hardware inspector against explicit sysfs/Vulkan/VA-API directories.
pub fn probe_gpu_hardware_depth_from(
    gpus: &[GpuDeviceInfo],
    pci_root: &Path,
    vulkan_icd_dir: &Path,
    dri_dir: &Path,
    allow_xe_ioctl: bool,
) -> Vec<GpuHardwareDepthInfo> {
    let all_vulkan = scan_vulkan_icds_in(vulkan_icd_dir);
    let all_vaapi = scan_vaapi_drivers_in(dri_dir);

    gpus.iter()
        .map(|gpu| {
            let dev_dir = if is_safe_pci_bdf(&gpu.pci_bdf) {
                let candidate_pci = pci_root.join(&gpu.pci_bdf);
                if candidate_pci.exists() {
                    candidate_pci
                } else {
                    gpu.sysfs_device_path.clone()
                }
            } else {
                gpu.sysfs_device_path.clone()
            };

            let pcie_current_speed =
                parse_pci_link_speed(read_trimmed_file(&dev_dir.join("current_link_speed")));
            let pcie_current_width =
                parse_pci_link_width(read_trimmed_file(&dev_dir.join("current_link_width")));
            let pcie_max_speed =
                parse_pci_link_speed(read_trimmed_file(&dev_dir.join("max_link_speed")));
            let pcie_max_width =
                parse_pci_link_width(read_trimmed_file(&dev_dir.join("max_link_width")));

            let rebar_likely_active = crate::fs_safe::read_string_bounded_strict(
                &dev_dir.join("resource"),
                MAX_PCI_RESOURCE_BYTES,
                false,
            )
            .map(|raw| parse_pci_resource_rebar(&raw))
            .unwrap_or_else(|_| {
                fs::metadata(dev_dir.join("resource2"))
                    .or_else(|_| fs::metadata(dev_dir.join("resource0")))
                    .is_ok_and(|m| m.len() > REBAR_BAR_THRESHOLD_BYTES)
            });

            let runtime_suspended = is_device_runtime_suspended(&gpu.sysfs_device_path);
            let vram_total_bytes = match gpu.driver.as_str() {
                "amdgpu" => read_u64_file(&dev_dir.join("mem_info_vram_total")).filter(|&b| b > 0),
                "xe" if allow_xe_ioctl && !runtime_suspended => gpu
                    .render_node
                    .as_deref()
                    .and_then(|node| query_xe_vram_ioctl(node).ok())
                    .map(|(tot, _, _)| tot)
                    .filter(|&b| b > 0),
                _ => read_u64_file(&dev_dir.join("mem_info_vram_total")).filter(|&b| b > 0),
            };

            GpuHardwareDepthInfo {
                pci_bdf: gpu.pci_bdf.clone(),
                model_name: gpu.model_name.clone(),
                driver: gpu.driver.clone(),
                pcie_current_speed,
                pcie_current_width,
                pcie_max_speed,
                pcie_max_width,
                vram_total_bytes,
                rebar_likely_active,
                vulkan_icds: filter_vulkan_icds_for_gpu(&all_vulkan, &gpu.vendor_id),
                vaapi_drivers: filter_vaapi_drivers_for_gpu(
                    &all_vaapi,
                    &gpu.vendor_id,
                    &gpu.driver,
                ),
            }
        })
        .collect()
}

/// Probe deep PCIe link, VRAM, ReBAR, Vulkan ICD, and VA-API driver capabilities across all GPUs.
pub fn probe_gpu_hardware_depth() -> Vec<GpuHardwareDepthInfo> {
    let gpus = discover_gpus();
    probe_gpu_hardware_depth_from(
        &gpus,
        Path::new(PCI_SYSFS_ROOT),
        Path::new(VULKAN_ICD_DIR),
        Path::new(DRI_LIB_DIR),
        true,
    )
}

// ---------------------------------------------------------------------------
// 4. Bootloader, Installed Kernels & Snapper Creation
// ---------------------------------------------------------------------------

