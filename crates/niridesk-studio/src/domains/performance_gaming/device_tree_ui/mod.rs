//! Domain 6 Submodule — PCIe / IOMMU & USB Hardware Device Tree Card (`perf-device-tree`)
//! and One-Click Sanitized Diagnostic Report Export.
//!
//! ## Submodules
//! - `rows`: pure GTK row builders for PCIe/IOMMU and USB topology sections (preserving
//!   `.nd-user-content` isolation on all raw hardware strings).
//! - `card_build`: card shell assembly, filter bar, search entry, async single-flight probing,
//!   and clipboard export using `glib::WeakRef` to eliminate strong widget cycles.
//! - `tests`: single-language copy audit and PCIe/USB filter matcher unit tests.
//!
//! - **Explicitly does NOT touch**: Never invokes `lspci`, `lsusb`, or `pkexec`, never mutates
//!   `/sys` or `/etc`, never performs blocking sysfs scans on the GTK main thread, and never
//!   exposes unredacted usernames, `$HOME` paths, serial numbers, MACs, or IP addresses.

mod card_build;
mod rows;
#[cfg(test)]
mod tests;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    PcieDeviceInfo, UsbDeviceNode, generate_sanitized_diagnostic_report, probe_pcie_devices,
    probe_usb_tree,
};

use crate::domains::score_search_match;

pub use card_build::build_device_tree_card;

/// Scope filter for `"perf-device-tree"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceTreeFilter {
    All,
    Pcie,
    IommuGrouped,
    Usb,
}

impl DeviceTreeFilter {
    pub const ALL: [Self; 4] = [Self::All, Self::Pcie, Self::IommuGrouped, Self::Usb];

    pub fn label(self, loc: UiLocale) -> &'static str {
        match self {
            Self::All => tr(loc, "全部设备", "All"),
            Self::Pcie => tr(loc, "仅 PCIe", "PCIe"),
            Self::IommuGrouped => tr(loc, "IOMMU 分组", "IOMMU Groups"),
            Self::Usb => tr(loc, "仅 USB", "USB"),
        }
    }

    pub fn includes_pcie(self) -> bool {
        matches!(self, Self::All | Self::Pcie | Self::IommuGrouped)
    }

    pub fn includes_usb(self) -> bool {
        matches!(self, Self::All | Self::Usb)
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct DeviceTreeSnapshot {
    pub(super) pcie: Vec<PcieDeviceInfo>,
    pub(super) usb: Vec<UsbDeviceNode>,
    pub(super) sanitized_report: String,
}

pub(super) fn collect_device_tree_snapshot() -> DeviceTreeSnapshot {
    DeviceTreeSnapshot {
        pcie: probe_pcie_devices(),
        usb: probe_usb_tree(),
        sanitized_report: generate_sanitized_diagnostic_report(),
    }
}

/// Pure matcher determining whether a PCIe device passes the active search query & filter pill.
pub fn pcie_matches_filter(dev: &PcieDeviceInfo, query: &str, filter: DeviceTreeFilter) -> bool {
    if !filter.includes_pcie() {
        return false;
    }
    if filter == DeviceTreeFilter::IommuGrouped && dev.iommu_group.is_none() {
        return false;
    }
    let vid_did = if dev.vendor_id.is_empty() && dev.device_id.is_empty() {
        String::new()
    } else {
        format!("{}:{}", dev.vendor_id, dev.device_id)
    };
    let drv = dev.driver.as_deref().unwrap_or("");
    let runtime_status = dev.runtime_status.as_deref().unwrap_or("");
    let iommu_str = dev
        .iommu_group
        .map_or_else(String::new, |g| format!("iommu {g} #{g}"));
    let link_str = dev.link_summary().unwrap_or_default();
    score_search_match(
        query,
        &[&dev.device_name, &dev.vendor_name, &dev.bdf, &vid_did],
        &[
            &dev.class_name,
            &dev.class_code,
            drv,
            &iommu_str,
            &link_str,
            runtime_status,
        ],
    )
    .is_some()
}

/// Pure matcher determining whether a USB device passes the active search query & filter pill.
pub fn usb_matches_filter(dev: &UsbDeviceNode, query: &str, filter: DeviceTreeFilter) -> bool {
    if !filter.includes_usb() {
        return false;
    }
    let vid_pid = if dev.vendor_id.is_empty() && dev.product_id.is_empty() {
        String::new()
    } else {
        format!("{}:{}", dev.vendor_id, dev.product_id)
    };
    let drivers_joined = dev.interface_drivers.join(" ");
    let speed_str = dev
        .speed_mbps
        .as_deref()
        .map_or_else(String::new, |s| format!("{s} mbps"));
    let root_hub_str = if dev.is_root_hub {
        "root hub 根集线器"
    } else {
        ""
    };
    score_search_match(
        query,
        &[&dev.product_name, &dev.manufacturer, &dev.sysfs_id, &vid_pid],
        &[&drivers_joined, &speed_str, &dev.power_control, root_hub_str],
    )
    .is_some()
}

pub(super) fn format_device_tree_count_badge(pcie_n: usize, usb_n: usize, loc: UiLocale) -> String {
    match loc {
        UiLocale::ZhCn => format!("{pcie_n} 项 PCIe · {usb_n} 项 USB"),
        UiLocale::EnUs => format!("{pcie_n} PCIe · {usb_n} USB"),
    }
}
